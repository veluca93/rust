use std::{fmt, iter};

use arrayvec::ArrayVec;
use rustc_abi::{
    AddressSpace, Align, BackendRepr, CanonAbi, Endian, ExternAbi, FieldsShape, HasDataLayout,
    Primitive, Reg, RegKind, RustAbiConv, RustAbiOpt, Scalar, Size, TagEncoding, TyAbiInterface,
    TyAndLayout, Variants,
};
use rustc_macros::StableHash;

pub use crate::spec::AbiMap;
use crate::spec::{Arch, HasTargetSpec, HasX86AbiOpt, RustcAbi};

mod aarch64;
mod amdgpu;
mod arm;
mod avr;
mod bpf;
mod csky;
mod hexagon;
mod loongarch;
mod m68k;
mod mips;
mod mips64;
mod msp430;
mod nvptx64;
mod powerpc;
mod powerpc64;
mod riscv;
mod s390x;
mod sparc;
mod sparc64;
mod wasm;
mod x86;
mod x86_64;
mod x86_win32;
mod x86_win64;
mod xtensa;

/// Different modes in which indirect arguments can be passed.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, StableHash)]
pub enum IndirectMode {
    /// Passed as a normal pointer, nothing special.
    Pointer,
    /// The value should be passed at a fixed stack offset in accordance to
    /// the ABI rather than passed using a pointer. This corresponds to the `byval` LLVM argument
    /// attribute. The `byval` argument will use a byte array with the same size as the Rust type
    /// (which ensures that padding is preserved and that we do not rely on LLVM's struct layout),
    /// and will use the alignment specified in `attrs.pointee_align` (if `Some`) or the type's
    /// alignment (if `None`). This means that the alignment will not always
    /// match the Rust type's alignment; see documentation of `pass_by_stack_offset` for more info.
    OnStack,
    /// `AmdgpuKernelArg` behaves similar to `OnStack` except that the pointer does not necessarily
    /// point to the stack, no extra copy is made, and the passed argument should not be modified.
    /// This corresponds to the `byref` LLVM argument attribute.
    AmdgpuKernelArg,
}

#[derive(Clone, PartialEq, Eq, Hash, Debug, StableHash)]
pub enum PassMode {
    /// Ignore the argument.
    ///
    /// The argument is a ZST.
    Ignore,
    /// Pass the argument directly.
    ///
    /// The argument has a layout abi of `Scalar` or `Vector`.
    /// Unfortunately due to past mistakes, in rare cases on wasm, it can also be `Aggregate`.
    /// This is bad since it leaks LLVM implementation details into the ABI.
    /// (Also see <https://github.com/rust-lang/rust/issues/115666>.)
    Direct(ArgAttributes),
    /// Pass a pair's elements directly in two arguments.
    ///
    /// The argument has a layout abi of `ScalarPair`.
    Pair(ArgAttributes, ArgAttributes),
    /// Pass the argument after casting it. See the `CastTarget` docs for details.
    ///
    /// `pad_i32` indicates how many `Reg::i32()` dummy arguments are emitted before the real
    /// argument.
    Cast { pad_i32_count: u8, cast: Box<CastTarget> },
    /// Pass the argument indirectly via a hidden pointer.
    ///
    /// `address_space` specifies if the pointer is in a special address space or the default one.
    ///
    /// `mode` can be a special way to pass an argument indirectly.
    Indirect { attrs: ArgAttributes, address_space: Option<AddressSpace>, mode: IndirectMode },

    /// Like `Indirect`, but for unsized parameters.
    ///
    /// The `meta_attrs` value, is for the metadata (vtable or length) of an unsized argument.
    /// (This is the only mode that supports unsized arguments.) `on_stack` is always false.
    IndirectUnsized { attrs: ArgAttributes, meta_attrs: ArgAttributes },
}

impl PassMode {
    /// Checks if these two `PassMode` are equal enough to be considered "the same for all
    /// function call ABIs". However, the `Layout` can also impact ABI decisions,
    /// so that needs to be compared as well!
    pub fn eq_abi(&self, other: &Self) -> bool {
        match (self, other) {
            (PassMode::Ignore, PassMode::Ignore) => true,
            (PassMode::Direct(a1), PassMode::Direct(a2)) => a1.eq_abi(a2),
            (PassMode::Pair(a1, b1), PassMode::Pair(a2, b2)) => a1.eq_abi(a2) && b1.eq_abi(b2),
            (
                PassMode::Cast { cast: c1, pad_i32_count: pad1 },
                PassMode::Cast { cast: c2, pad_i32_count: pad2 },
            ) => c1.eq_abi(c2) && pad1 == pad2,
            (
                PassMode::Indirect { attrs: a1, address_space: as1, mode: m1 },
                PassMode::Indirect { attrs: a2, address_space: as2, mode: m2 },
            ) => a1.eq_abi(a2) && as1 == as2 && m1 == m2,
            (
                PassMode::IndirectUnsized { attrs: a1, meta_attrs: e1 },
                PassMode::IndirectUnsized { attrs: a2, meta_attrs: e2 },
            ) => a1.eq_abi(a2) && e1.eq_abi(e2),
            _ => false,
        }
    }
}

// Hack to disable non_upper_case_globals only for the bitflags! and not for the rest
// of this module
pub use attr_impl::ArgAttribute;

#[allow(non_upper_case_globals)]
#[allow(unused)]
mod attr_impl {
    use rustc_macros::StableHash;

    // The subset of llvm::Attribute needed for arguments, packed into a bitfield.
    #[derive(Clone, Copy, Default, Hash, PartialEq, Eq, StableHash)]
    pub struct ArgAttribute(u16);
    bitflags::bitflags! {
        impl ArgAttribute: u16 {
            const CapturesNone     = 0b111;
            const CapturesAddress  = 0b110;
            const CapturesReadOnly = 0b100;
            const NoAlias  = 1 << 3;
            const NonNull  = 1 << 4;
            const ReadOnly = 1 << 5;
            const InReg    = 1 << 6;
            const NoUndef  = 1 << 7;
            const Writable = 1 << 8;
            /// It is UB for this pointer or any pointer derived from it to be used for
            /// deallocation (except for zero-sized deallocation) while the function is
            /// executing. Only valid on arguments (including return values that are passed
            /// indirectly as arguments).
            const NoFree   = 1 << 9;
        }
    }
    rustc_data_structures::external_bitflags_debug! { ArgAttribute }
}

/// Sometimes an ABI requires small integers to be extended to a full or partial register. This enum
/// defines if this extension should be zero-extension or sign-extension when necessary. When it is
/// not necessary to extend the argument, this enum is ignored.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, StableHash)]
pub enum ArgExtension {
    None,
    Zext,
    Sext,
}

/// A compact representation of LLVM attributes (at least those relevant for this module)
/// that can be manipulated without interacting with LLVM's Attribute machinery.
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, StableHash)]
pub struct ArgAttributes {
    pub regular: ArgAttribute,
    pub arg_ext: ArgExtension,
    /// If the pointer is not null, the minimum dereferenceable size of the pointee, at the time of
    /// function entry (for arguments) or function return (for return values).
    pub pointee_size: Size,
    /// The minimum alignment of the pointee, if any.
    pub pointee_align: Option<Align>,
}

impl ArgAttributes {
    pub fn new() -> Self {
        ArgAttributes {
            regular: ArgAttribute::default(),
            arg_ext: ArgExtension::None,
            pointee_size: Size::ZERO,
            pointee_align: None,
        }
    }

    pub fn ext(&mut self, ext: ArgExtension) -> &mut Self {
        assert!(
            self.arg_ext == ArgExtension::None || self.arg_ext == ext,
            "cannot set {:?} when {:?} is already set",
            ext,
            self.arg_ext
        );
        self.arg_ext = ext;
        self
    }

    pub fn set(&mut self, attr: ArgAttribute) -> &mut Self {
        self.regular |= attr;
        self
    }

    pub fn contains(&self, attr: ArgAttribute) -> bool {
        self.regular.contains(attr)
    }

    /// Checks if these two `ArgAttributes` are equal enough to be considered "the same for all
    /// function call ABIs".
    pub fn eq_abi(&self, other: &Self) -> bool {
        // There's only one regular attribute that matters for the call ABI: InReg.
        // Everything else is things like noalias, dereferenceable, nonnull, ...
        // (This also applies to pointee_size, pointee_align.)
        if self.regular.contains(ArgAttribute::InReg) != other.regular.contains(ArgAttribute::InReg)
        {
            return false;
        }
        // We also compare the sign extension mode -- this could let the callee make assumptions
        // about bits that conceptually were not even passed.
        if self.arg_ext != other.arg_ext {
            return false;
        }
        true
    }
}

impl From<ArgAttribute> for ArgAttributes {
    fn from(value: ArgAttribute) -> Self {
        Self {
            regular: value,
            arg_ext: ArgExtension::None,
            pointee_size: Size::ZERO,
            pointee_align: None,
        }
    }
}

/// An argument passed entirely registers with the
/// same kind (e.g., HFA / HVA on PPC64 and AArch64).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, StableHash)]
pub struct Uniform {
    pub unit: Reg,

    /// The total size of the argument, which can be:
    /// * equal to `unit.size` (one scalar/vector),
    /// * a multiple of `unit.size` (an array of scalar/vectors),
    /// * if `unit.kind` is `Integer`, the last element can be shorter, i.e., `{ i64, i64, i32 }`
    ///   for 64-bit integers with a total size of 20 bytes. When the argument is actually passed,
    ///   this size will be rounded up to the nearest multiple of `unit.size`.
    pub total: Size,

    /// Indicate that the argument is consecutive, in the sense that either all values need to be
    /// passed in register, or all on the stack. If they are passed on the stack, there should be
    /// no additional padding between elements.
    pub is_consecutive: bool,
}

impl From<Reg> for Uniform {
    fn from(unit: Reg) -> Uniform {
        Uniform { unit, total: unit.size, is_consecutive: false }
    }
}

impl Uniform {
    pub fn align<C: HasDataLayout>(&self, cx: &C) -> Align {
        self.unit.align(cx)
    }

    /// Pass using one or more values of the given type, without requiring them to be consecutive.
    /// That is, some values may be passed in register and some on the stack.
    pub fn new(unit: Reg, total: Size) -> Self {
        Uniform { unit, total, is_consecutive: false }
    }

    /// Pass using one or more consecutive values of the given type. Either all values will be
    /// passed in registers, or all on the stack.
    pub fn consecutive(unit: Reg, total: Size) -> Self {
        Uniform { unit, total, is_consecutive: true }
    }
}

/// Describes the type used for `PassMode::Cast`.
///
/// Passing arguments in this mode works as follows: the registers in the `prefix` (the ones that
/// are `Some`) get laid out one after the other (using `repr(C)` layout rules). Then the
/// `rest.unit` register type gets repeated often enough to cover `rest.size`. This describes the
/// actual type used for the call; the Rust type of the argument is then transmuted to this ABI type
/// (and all data in the padding between the registers is dropped).
#[derive(Clone, PartialEq, Eq, Hash, StableHash)]
pub struct CastTarget {
    // Note that this is fixed to 8 elements for now as ABIs currently don't
    // need anything further beyond that, and when this code was originally
    // refactored to use `ArrayVec` it was already using 8, so that stuck
    // around.
    pub prefix: ArrayVec<Reg, 8>,
    /// The offset of `rest` from the start of the value. Currently only implemented for a `Reg`
    /// pair created by the `offset_pair` method.
    pub rest_offset: Option<Size>,
    pub rest: Uniform,
    pub attrs: ArgAttributes,
    /// If set, the value is not transmuted to the cast type; instead each
    /// `(rust_offset, abi_offset, size)` entry moves `size` bytes of integer data between
    /// `rust_offset` in the Rust value and `abi_offset` in the cast type, whose `rest` must be a
    /// uniform `i64` sequence. Bytes not covered by any entry (padding) are not passed.
    /// Used by `-Zrust-abi-opt=discr-reg`.
    pub packed_fields: Option<Box<[(Size, Size, Size)]>>,
}

// Written out so that the debug output (e.g. of `#[rustc_abi(debug)]`) is unchanged when
// `packed_fields` is unset.
impl fmt::Debug for CastTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("CastTarget");
        s.field("prefix", &self.prefix)
            .field("rest_offset", &self.rest_offset)
            .field("rest", &self.rest)
            .field("attrs", &self.attrs);
        if let Some(packed_fields) = &self.packed_fields {
            s.field("packed_fields", packed_fields);
        }
        s.finish()
    }
}

impl From<Reg> for CastTarget {
    fn from(unit: Reg) -> CastTarget {
        CastTarget::from(Uniform::from(unit))
    }
}

impl From<Uniform> for CastTarget {
    fn from(uniform: Uniform) -> CastTarget {
        Self::prefixed(Default::default(), uniform)
    }
}

impl CastTarget {
    pub fn prefixed(prefix: ArrayVec<Reg, 8>, rest: Uniform) -> Self {
        Self { prefix, rest_offset: None, rest, attrs: ArgAttributes::new(), packed_fields: None }
    }

    pub fn offset_pair(a: Reg, offset_from_start: Size, b: Reg) -> Self {
        let mut prefix = ArrayVec::new();
        prefix.push(a);
        Self {
            prefix,
            rest_offset: Some(offset_from_start),
            rest: b.into(),
            attrs: ArgAttributes::new(),
            packed_fields: None,
        }
    }

    pub fn with_packed_fields(mut self, packed_fields: ArrayVec<(Size, Size, Size), 8>) -> Self {
        self.packed_fields = Some(packed_fields.into_iter().collect());
        self
    }

    pub fn with_attrs(mut self, attrs: ArgAttributes) -> Self {
        self.attrs = attrs;
        self
    }

    pub fn pair(a: Reg, b: Reg) -> CastTarget {
        let mut prefix = ArrayVec::new();
        prefix.push(a);
        Self::prefixed(prefix, Uniform::from(b))
    }

    /// When you only access the range containing valid data, you can use this unaligned size;
    /// otherwise, use the safer `size` method.
    pub fn unaligned_size<C: HasDataLayout>(&self, _cx: &C) -> Size {
        // Prefix arguments are passed in specific designated registers
        let prefix_size = if let Some(offset_from_start) = self.rest_offset {
            offset_from_start
        } else {
            self.prefix.iter().map(|reg| reg.size).fold(Size::ZERO, |acc, size| acc + size)
        };
        // Remaining arguments are passed in chunks of the unit size
        let rest_size =
            self.rest.unit.size * self.rest.total.bytes().div_ceil(self.rest.unit.size.bytes());

        prefix_size + rest_size
    }

    pub fn size<C: HasDataLayout>(&self, cx: &C) -> Size {
        self.unaligned_size(cx).align_to(self.align(cx))
    }

    pub fn align<C: HasDataLayout>(&self, cx: &C) -> Align {
        self.prefix
            .iter()
            .map(|reg| reg.align(cx))
            .fold(cx.data_layout().aggregate_align.max(self.rest.align(cx)), |acc, align| {
                acc.max(align)
            })
    }

    /// Checks if these two `CastTarget` are equal enough to be considered "the same for all
    /// function call ABIs".
    pub fn eq_abi(&self, other: &Self) -> bool {
        let CastTarget {
            prefix: prefix_l,
            rest_offset: rest_offset_l,
            rest: rest_l,
            attrs: attrs_l,
            packed_fields: packed_l,
        } = self;
        let CastTarget {
            prefix: prefix_r,
            rest_offset: rest_offset_r,
            rest: rest_r,
            attrs: attrs_r,
            packed_fields: packed_r,
        } = other;
        prefix_l == prefix_r
            && rest_offset_l == rest_offset_r
            && rest_l == rest_r
            && attrs_l.eq_abi(attrs_r)
            && packed_l == packed_r
    }
}

/// Information about how to pass an argument to,
/// or return a value from, a function, under some ABI.
#[derive(Clone, PartialEq, Eq, Hash, StableHash)]
pub struct ArgAbi<'a, Ty> {
    pub layout: TyAndLayout<'a, Ty>,
    pub mode: PassMode,
}

// Needs to be a custom impl because of the bounds on the `TyAndLayout` debug impl.
impl<'a, Ty: fmt::Display> fmt::Debug for ArgAbi<'a, Ty> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ArgAbi { layout, mode } = self;
        f.debug_struct("ArgAbi").field("layout", layout).field("mode", mode).finish()
    }
}

impl<'a, Ty> ArgAbi<'a, Ty> {
    /// This defines the "default ABI" for that type, that is then later adjusted in `fn_abi_adjust_for_abi`.
    pub fn new(
        layout: TyAndLayout<'a, Ty>,
        scalar_attrs: impl Fn(Scalar, Size) -> ArgAttributes,
    ) -> Self {
        let mode = match layout.backend_repr {
            _ if layout.is_zst() => PassMode::Ignore,
            BackendRepr::Scalar(scalar) => PassMode::Direct(scalar_attrs(scalar, Size::ZERO)),
            BackendRepr::ScalarPair { a, b, b_offset } => {
                PassMode::Pair(scalar_attrs(a, Size::ZERO), scalar_attrs(b, b_offset))
            }
            BackendRepr::SimdVector { .. } => PassMode::Direct(ArgAttributes::new()),
            BackendRepr::Memory { .. } => Self::indirect_pass_mode(&layout),
            BackendRepr::SimdScalableVector { .. } => PassMode::Direct(ArgAttributes::new()),
        };
        ArgAbi { layout, mode }
    }

    fn indirect_pass_mode(layout: &TyAndLayout<'a, Ty>) -> PassMode {
        let mut attrs = ArgAttributes::new();

        // For non-immediate arguments the callee gets its own copy of
        // the value on the stack, so there are no aliases. The function
        // can capture the address of the argument, but not the provenance.
        attrs
            .set(ArgAttribute::NoAlias)
            .set(ArgAttribute::CapturesAddress)
            .set(ArgAttribute::NonNull)
            .set(ArgAttribute::NoUndef)
            .set(ArgAttribute::NoFree);
        attrs.pointee_size = layout.size;
        attrs.pointee_align = Some(layout.align.abi);

        if layout.is_unsized() {
            PassMode::IndirectUnsized { attrs, meta_attrs: ArgAttributes::new() }
        } else {
            PassMode::Indirect { attrs, address_space: None, mode: IndirectMode::Pointer }
        }
    }

    /// Pass this argument indirectly, by passing a (thin or wide) pointer to the argument instead.
    /// This is valid for both sized and unsized arguments.
    #[track_caller]
    pub fn make_indirect(&mut self) {
        match self.mode {
            PassMode::Direct(_) | PassMode::Pair(_, _) => {
                self.mode = Self::indirect_pass_mode(&self.layout);
            }
            PassMode::Indirect { attrs: _, address_space: _, mode: IndirectMode::Pointer }
            | PassMode::IndirectUnsized { attrs: _, meta_attrs: _ } => {
                // already indirect
            }
            _ => panic!("Tried to make {:?} indirect", self.mode),
        }
    }

    /// Pass this argument indirectly, by passing a (thin or wide) pointer to the argument instead.
    /// This is valid for both sized and unsized arguments.
    #[track_caller]
    pub fn make_indirect_addrspace(&mut self, addrspace: AddressSpace) {
        self.make_indirect();
        match self.mode {
            PassMode::Indirect { ref mut address_space, .. } => {
                *address_space = Some(addrspace);
            }
            _ => unreachable!(),
        }
    }

    /// Same as `make_indirect`, but for arguments that are ignored. Only needed for ABIs that pass
    /// ZSTs indirectly.
    #[track_caller]
    pub fn make_indirect_from_ignore(&mut self) {
        match self.mode {
            PassMode::Ignore => {
                self.mode = Self::indirect_pass_mode(&self.layout);
            }
            PassMode::Indirect { attrs: _, address_space: _, mode: IndirectMode::Pointer }
            | PassMode::IndirectUnsized { attrs: _, meta_attrs: _ } => {
                // already indirect
            }
            _ => panic!("Tried to make {:?} indirect (expected `PassMode::Ignore`)", self.mode),
        }
    }

    /// Pass this argument indirectly, by placing it at a fixed stack offset.
    /// This corresponds to the `byval` LLVM argument attribute.
    /// This is only valid for sized arguments.
    ///
    /// `byval_align` specifies the alignment of the `byval` stack slot, which does not need to
    /// correspond to the type's alignment. This will be `Some` if the target's ABI specifies that
    /// stack slots used for arguments passed by-value have specific alignment requirements which
    /// differ from the alignment used in other situations.
    ///
    /// If `None`, the type's alignment is used.
    ///
    /// If the resulting alignment differs from the type's alignment,
    /// the argument will be copied to an alloca with sufficient alignment,
    /// either in the caller (if the type's alignment is lower than the byval alignment)
    /// or in the callee (if the type's alignment is higher than the byval alignment),
    /// to ensure that Rust code never sees an underaligned pointer.
    pub fn pass_by_stack_offset(&mut self, byval_align: Option<Align>) {
        assert!(!self.layout.is_unsized(), "used byval ABI for unsized layout");
        self.make_indirect();
        match self.mode {
            PassMode::Indirect { ref mut attrs, address_space: _, ref mut mode } => {
                *mode = IndirectMode::OnStack;

                // Some platforms, like 32-bit x86, change the alignment of the type when passing
                // `byval`. Account for that.
                if let Some(byval_align) = byval_align {
                    // On all targets with byval align this is currently true, so let's assert it.
                    debug_assert!(byval_align >= Align::from_bytes(4).unwrap());
                    attrs.pointee_align = Some(byval_align);
                }
            }
            _ => unreachable!(),
        }
    }

    /// Pass this argument indirectly.
    /// This corresponds to the `byref` LLVM argument attribute.
    ///
    /// `address_space` specifies the address space of the passed pointer.
    pub fn pass_amdgpu_kernel_arg(&mut self, addrspace: Option<AddressSpace>) {
        assert!(!self.layout.is_unsized(), "used amdgpu kernel arg ABI for unsized layout");
        self.make_indirect();
        match self.mode {
            PassMode::Indirect { attrs: _, ref mut address_space, ref mut mode } => {
                *mode = IndirectMode::AmdgpuKernelArg;
                *address_space = addrspace;
            }
            _ => unreachable!(),
        }
    }

    pub fn extend_integer_width_to(&mut self, bits: u64) {
        // Only integers have signedness
        if let BackendRepr::Scalar(scalar) = self.layout.backend_repr
            && let Primitive::Int(i, signed) = scalar.primitive()
            // bools are i1 but their primitive is i8. Unlike other types,
            // bools can be extended to their primitive size.
            && (i.size().bits() < bits || self.layout.backend_repr.is_bool())
            && let PassMode::Direct(ref mut attrs) = self.mode
        {
            if signed {
                attrs.ext(ArgExtension::Sext)
            } else {
                attrs.ext(ArgExtension::Zext)
            };
        }
    }

    pub fn cast_to<T: Into<CastTarget>>(&mut self, target: T) {
        self.mode = PassMode::Cast { cast: Box::new(target.into()), pad_i32_count: 0 };
    }

    pub fn cast_to_with_attrs<T: Into<CastTarget>>(&mut self, target: T, attrs: ArgAttributes) {
        self.mode =
            PassMode::Cast { cast: Box::new(target.into().with_attrs(attrs)), pad_i32_count: 0 };
    }

    /// Cast to `target`, forwarding `NoUndef` only when the layout provably has no uninit
    /// bytes *and* the cast exactly covers the layout (`target.size(cx) == self.layout.size`).
    /// A wider cast (e.g. `Uniform::new` rounding a 3-byte aggregate up to an `i32`) covers
    /// undef padding bytes that must not be marked `noundef`; a narrower cast does not occur,
    /// since a `PassMode::Cast` target always covers the whole value.
    pub fn cast_to_maybe_noundef<T, C>(&mut self, target: T, cx: &C)
    where
        T: Into<CastTarget>,
        Ty: TyAbiInterface<'a, C> + Copy,
        C: HasDataLayout,
    {
        let target = target.into();
        let attr = if layout_is_noundef(self.layout, cx) && target.size(cx) == self.layout.size {
            ArgAttribute::NoUndef
        } else {
            ArgAttribute::default()
        };
        self.cast_to_with_attrs(target, attr.into());
    }

    pub fn cast_to_and_pad_i32<T: Into<CastTarget>>(&mut self, target: T, pad_i32_count: u8) {
        self.mode = PassMode::Cast { cast: Box::new(target.into()), pad_i32_count };
    }

    pub fn is_indirect(&self) -> bool {
        matches!(self.mode, PassMode::Indirect { .. } | PassMode::IndirectUnsized { .. })
    }

    pub fn is_sized_indirect(&self) -> bool {
        matches!(self.mode, PassMode::Indirect { attrs: _, address_space: _, mode: _ })
    }

    pub fn is_unsized_indirect(&self) -> bool {
        matches!(self.mode, PassMode::IndirectUnsized { attrs: _, meta_attrs: _ })
    }

    pub fn is_ignore(&self) -> bool {
        matches!(self.mode, PassMode::Ignore)
    }

    /// Checks if these two `ArgAbi` are equal enough to be considered "the same for all
    /// function call ABIs".
    pub fn eq_abi(&self, other: &Self) -> bool
    where
        Ty: PartialEq,
    {
        // Ideally we'd just compare the `mode`, but that is not enough -- for some modes LLVM will look
        // at the type.
        self.layout.eq_abi(&other.layout) && self.mode.eq_abi(&other.mode) && {
            // `fn_arg_sanity_check` accepts `PassMode::Direct` for some aggregates.
            // That elevates any type difference to an ABI difference since we just use the
            // full Rust type as the LLVM argument/return type.
            if matches!(self.mode, PassMode::Direct(..))
                && matches!(self.layout.backend_repr, BackendRepr::Memory { .. })
            {
                // For aggregates in `Direct` mode to be compatible, the types need to be equal.
                self.layout.ty == other.layout.ty
            } else {
                true
            }
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, StableHash)]
pub enum RiscvInterruptKind {
    Machine,
    Supervisor,
}

impl RiscvInterruptKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Supervisor => "supervisor",
        }
    }
}

/// Metadata describing how the arguments to a native function
/// should be passed in order to respect the native ABI.
///
/// The signature represented by this type may not match the MIR function signature.
/// Certain attributes, like `#[track_caller]` can introduce additional arguments, which are present in [`FnAbi`], but not in `FnSig`.
/// The std::offload module also adds an addition dyn_ptr argument to the GpuKernel ABI.
/// While this difference is rarely relevant, it should still be kept in mind.
///
/// I will do my best to describe this structure, but these
/// comments are reverse-engineered and may be inaccurate. -NDM
#[derive(Clone, PartialEq, Eq, Hash, StableHash)]
pub struct FnAbi<'a, Ty> {
    /// The type, layout, and information about how each argument is passed.
    pub args: Box<[ArgAbi<'a, Ty>]>,

    /// The layout, type, and the way a value is returned from this function.
    pub ret: ArgAbi<'a, Ty>,

    /// Marks this function as variadic (accepting a variable number of arguments).
    pub c_variadic: bool,

    /// The count of non-variadic arguments.
    ///
    /// Should only be different from args.len() when c_variadic is true.
    /// This can be used to know whether an argument is variadic or not.
    pub fixed_count: u32,
    /// The calling convention of this function.
    pub conv: CanonAbi,
    /// Indicates if an unwind may happen across a call to this function.
    pub can_unwind: bool,
}

// Needs to be a custom impl because of the bounds on the `TyAndLayout` debug impl.
impl<'a, Ty: fmt::Display> fmt::Debug for FnAbi<'a, Ty> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let FnAbi { args, ret, c_variadic, fixed_count, conv, can_unwind } = self;
        f.debug_struct("FnAbi")
            .field("args", args)
            .field("ret", ret)
            .field("c_variadic", c_variadic)
            .field("fixed_count", fixed_count)
            .field("conv", conv)
            .field("can_unwind", can_unwind)
            .finish()
    }
}

impl<'a, Ty> FnAbi<'a, Ty> {
    pub fn adjust_for_foreign_abi<C>(&mut self, cx: &C, abi: ExternAbi)
    where
        Ty: TyAbiInterface<'a, C> + Copy,
        C: HasDataLayout + HasTargetSpec + HasX86AbiOpt,
    {
        if abi == ExternAbi::X86Interrupt {
            if let Some(arg) = self.args.first_mut() {
                arg.pass_by_stack_offset(None);
            }
            return;
        }

        let spec = cx.target_spec();
        match &spec.arch {
            Arch::X86 => {
                let flavor = match abi {
                    ExternAbi::Fastcall { .. } | ExternAbi::Vectorcall { .. } => {
                        x86::Flavor::FastcallOrVectorcall
                    }
                    ExternAbi::C { .. } | ExternAbi::Cdecl { .. } | ExternAbi::Stdcall { .. } => {
                        x86::Flavor::General { regparam: cx.x86_abi_opt().regparm }
                    }
                    _ => x86::Flavor::General { regparam: None },
                };
                let reg_struct_return = cx.x86_abi_opt().reg_struct_return;
                let opts = x86::X86Options { flavor, reg_struct_return };
                if spec.is_like_msvc {
                    x86_win32::compute_abi_info(cx, self, opts);
                } else {
                    x86::compute_abi_info(cx, self, opts);
                }
            }
            Arch::X86_64 => match abi {
                ExternAbi::SysV64 { .. } => x86_64::compute_abi_info(cx, self),
                ExternAbi::Win64 { .. } | ExternAbi::Vectorcall { .. } => {
                    x86_win64::compute_abi_info(cx, self)
                }
                _ => {
                    if cx.target_spec().is_like_windows {
                        x86_win64::compute_abi_info(cx, self)
                    } else {
                        x86_64::compute_abi_info(cx, self)
                    }
                }
            },
            Arch::AArch64 | Arch::Arm64EC => {
                let kind = if cx.target_spec().is_like_darwin {
                    aarch64::AbiKind::DarwinPCS
                } else if cx.target_spec().is_like_windows {
                    aarch64::AbiKind::Win64
                } else {
                    aarch64::AbiKind::AAPCS
                };
                aarch64::compute_abi_info(cx, self, kind)
            }
            Arch::AmdGpu => amdgpu::compute_abi_info(cx, self),
            Arch::Arm => arm::compute_abi_info(cx, self),
            Arch::Avr => avr::compute_abi_info(cx, self),
            Arch::LoongArch32 | Arch::LoongArch64 => loongarch::compute_abi_info(cx, self),
            Arch::M68k => m68k::compute_abi_info(cx, self),
            Arch::CSky => csky::compute_abi_info(cx, self),
            Arch::Mips | Arch::Mips32r6 => mips::compute_abi_info(cx, self),
            Arch::Mips64 | Arch::Mips64r6 => mips64::compute_abi_info(cx, self),
            Arch::PowerPC => powerpc::compute_abi_info(cx, self),
            Arch::PowerPC64 => powerpc64::compute_abi_info(cx, self),
            Arch::S390x => s390x::compute_abi_info(cx, self),
            Arch::Msp430 => msp430::compute_abi_info(cx, self),
            Arch::Sparc => sparc::compute_abi_info(cx, self),
            Arch::Sparc64 => sparc64::compute_abi_info(cx, self),
            Arch::Nvptx64 => {
                if abi == ExternAbi::PtxKernel || abi == ExternAbi::GpuKernel {
                    nvptx64::compute_ptx_kernel_abi_info(cx, self)
                } else {
                    nvptx64::compute_abi_info(cx, self)
                }
            }
            Arch::Hexagon => hexagon::compute_abi_info(cx, self),
            Arch::Xtensa => xtensa::compute_abi_info(cx, self),
            Arch::RiscV32 | Arch::RiscV64 => riscv::compute_abi_info(cx, self),
            Arch::Wasm32 | Arch::Wasm64 => wasm::compute_abi_info(cx, self),
            Arch::Bpf => bpf::compute_abi_info(cx, self),
            arch @ (Arch::SpirV | Arch::Other(_)) => {
                panic!("no lowering implemented for {arch}")
            }
        }
    }

    /// `callee_simd_bits` is the widest SIMD vector the callee's own target features support
    /// (128 if the callee is not known, e.g. for calls through function pointers). It must be
    /// the same for the definition of a function and all calls to it.
    pub fn adjust_for_rust_abi<C>(&mut self, cx: &C, callee_simd_bits: u64)
    where
        Ty: TyAbiInterface<'a, C> + Copy,
        C: HasDataLayout + HasTargetSpec,
    {
        let spec = cx.target_spec();
        match &spec.arch {
            Arch::X86 => x86::compute_rust_abi_info(cx, self),
            Arch::RiscV32 | Arch::RiscV64 => riscv::compute_rust_abi_info(cx, self),
            Arch::LoongArch32 | Arch::LoongArch64 => loongarch::compute_rust_abi_info(cx, self),
            Arch::AArch64 => aarch64::compute_rust_abi_info(cx, self),
            Arch::Bpf => bpf::compute_rust_abi_info(self),
            _ => {}
        };

        // `-Zrust-abi-opt` is only implemented for the x86_64 and aarch64 hard-float conventions.
        let opt = cx.rust_abi_opt();
        let abi_opt = opt.any_enabled()
            && matches!(spec.arch, Arch::X86_64 | Arch::AArch64)
            && spec.rustc_abi != Some(RustcAbi::Softfloat)
            && matches!(self.conv, CanonAbi::Rust | CanonAbi::RustCold);
        let max_simd_bits = max_direct_simd_bits(spec, opt).min(callee_simd_bits.max(128));

        // Decides whether we can pass the given SIMD argument via `PassMode::Direct`.
        // May only return `true` if the target will always pass those arguments the same way,
        // no matter what the user does with `-Ctarget-feature`! In other words, whatever
        // target features are required to pass a SIMD value in registers must be listed in
        // the `abi_required_features` for the current target and ABI.
        let can_pass_simd_directly = |arg: &ArgAbi<'_, Ty>| match &spec.arch {
            // On x86, if we have SSE2 (which we have by default for x86_64), we can always pass up
            // to 128-bit-sized vectors.
            Arch::X86 if spec.rustc_abi == Some(RustcAbi::X86Sse2) => arg.layout.size.bits() <= 128,
            Arch::X86_64 if spec.rustc_abi != Some(RustcAbi::Softfloat) => {
                // x86-64 non-softfloat targets all require SSE2 so we can use SSE registers.
                // `-Zrust-abi-opt=wide-simd` also passes wider vectors directly when the callee
                // enables the features for them (see `callee_simd_bits`).
                let max_bits = if abi_opt { max_simd_bits } else { 128 };
                arg.layout.size.bits() <= max_bits
            }
            Arch::AArch64 if spec.rustc_abi != Some(RustcAbi::Softfloat) => {
                // aarch64 non-softfloat targets all require Neon
                arg.layout.size.bits() <= 128
            }
            _ => false,
        };

        let ptr_size = Primitive::Pointer(AddressSpace::ZERO).size(cx);
        let max_agg_size = if abi_opt {
            Size::from_bytes(opt.max_aggregate_bytes()).max(ptr_size)
        } else {
            ptr_size
        };
        let max_ret_agg_size = if abi_opt {
            Size::from_bytes(opt.max_ret_aggregate_bytes()).max(ptr_size)
        } else {
            ptr_size
        };
        let budget = RegBudget::new(spec, opt);
        // Under `-Zrust-abi-opt`, an aggregate argument is only passed in registers if all of its
        // registers are still available, so that it is never split between registers and the
        // stack. The return value is visited first because on x86_64 an indirect return consumes
        // an integer argument register for the return area pointer.
        let mut regs = ArgRegs::new(&budget);

        for (arg_idx, arg) in iter::once((None, &mut self.ret))
            .chain(self.args.iter_mut().enumerate().map(|(idx, arg)| (Some(idx), arg)))
        {
            // If the logic above already picked a specific type to cast the argument to, leave that
            // in place.
            if matches!(arg.mode, PassMode::Ignore | PassMode::Cast { .. }) {
                continue;
            }

            // Always extend `bool` in the Rust ABI
            let extend_bool = |attrs: &mut ArgAttributes, scalar: Scalar| {
                if scalar.is_bool() {
                    attrs.ext(ArgExtension::Zext);
                }
            };

            if let PassMode::Direct(attrs) = &mut arg.mode
                && let BackendRepr::Scalar(scalar) = arg.layout.backend_repr
            {
                extend_bool(attrs, scalar);
            } else if let PassMode::Pair(a_attrs, b_attrs) = &mut arg.mode
                && let BackendRepr::ScalarPair { a, b, b_offset: _ } = arg.layout.backend_repr
            {
                extend_bool(a_attrs, a);
                extend_bool(b_attrs, b);
            }

            if abi_opt && arg_idx.is_some() {
                match arg.layout.backend_repr {
                    BackendRepr::Scalar(scalar) => regs.take_scalar(cx, scalar),
                    BackendRepr::ScalarPair { a, b, .. } => {
                        regs.take_scalar(cx, a);
                        regs.take_scalar(cx, b);
                    }
                    _ => {}
                }
            }

            if arg_idx.is_none()
                && arg.layout.size > ptr_size * 2
                && !matches!(
                    arg.layout.backend_repr,
                    BackendRepr::SimdVector { .. } | BackendRepr::SimdScalableVector { .. }
                )
                && !(abi_opt
                    && fits_rust_abi_opt_return_regs(
                        cx,
                        arg.layout,
                        opt,
                        &budget,
                        max_ret_agg_size,
                        max_simd_bits,
                    ))
            {
                // Return values larger than 2 registers using a return area
                // pointer. LLVM and Cranelift disagree about how to return
                // values that don't fit in the registers designated for return
                // values. LLVM will force the entire return value to be passed
                // by return area pointer, while Cranelift will look at each IR level
                // return value independently and decide to pass it in a
                // register or not, which would result in the return value
                // being passed partially in registers and partially through a
                // return area pointer. For large IR-level values such as `i128`,
                // cranelift will even split up the value into smaller chunks.
                //
                // While Cranelift may need to be fixed as the LLVM behavior is
                // generally more correct with respect to the surface language,
                // forcing this behavior in rustc itself makes it easier for
                // other backends to conform to the Rust ABI and for the C ABI
                // rustc already handles this behavior anyway.
                //
                // In addition LLVM's decision to pass the return value in
                // registers or using a return area pointer depends on how
                // exactly the return type is lowered to an LLVM IR type. For
                // example `Option<u128>` can be lowered as `{ i128, i128 }`
                // in which case the x86_64 backend would use a return area
                // pointer, or it could be passed as `{ i32, i128 }` in which
                // case the x86_64 backend would pass it in registers by taking
                // advantage of an LLVM ABI extension that allows using 3
                // registers for the x86_64 sysv call conv rather than the
                // officially specified 2 registers.
                //
                // FIXME: Technically we should look at the amount of available
                // return registers rather than guessing that there are 2
                // registers for return values. In practice only a couple of
                // architectures have less than 2 return registers. None of
                // which supported by Cranelift.
                //
                // NOTE: This adjustment is only necessary for the Rust ABI as
                // for other ABI's the calling convention implementations in
                // rustc_target already ensure any return value which doesn't
                // fit in the available amount of return registers is passed in
                // the right way for the current target.
                //
                // The adjustment is not necessary nor desired for types with a vector
                // representation; those are handled below.
                arg.make_indirect();
                if abi_opt {
                    regs.take_indirect(&spec.arch, true, false);
                }
                continue;
            }

            match arg.layout.backend_repr {
                BackendRepr::Memory { .. } => {
                    // Compute `Aggregate` ABI.

                    let is_indirect_not_on_stack = matches!(
                        arg.mode,
                        PassMode::Indirect { mode: IndirectMode::Pointer, .. }
                            | PassMode::IndirectUnsized { .. }
                    );
                    assert!(is_indirect_not_on_stack);

                    let size = arg.layout.size;
                    if arg.layout.is_sized() && size <= ptr_size {
                        if abi_opt && arg_idx.is_some() {
                            regs.int = regs.int.saturating_sub(1);
                        }
                        // We want to pass small aggregates as immediates, but using
                        // an LLVM aggregate type for this leads to bad optimizations,
                        // so we pick an appropriately sized integer type instead.
                        arg.cast_to_maybe_noundef(Reg { kind: RegKind::Integer, size }, cx);
                    } else if abi_opt && arg.layout.is_sized() {
                        let is_ret = arg_idx.is_none();
                        let classified = classify_rust_abi_aggregate(
                            cx,
                            arg.layout,
                            opt,
                            &budget,
                            is_ret,
                            regs.int,
                            if is_ret { max_ret_agg_size } else { max_agg_size },
                            max_simd_bits,
                        );
                        match classified {
                            Some((cast, needed_int, needed_fp))
                                if is_ret || (needed_int <= regs.int && needed_fp <= regs.fp) =>
                            {
                                if !is_ret {
                                    regs.int -= needed_int;
                                    regs.fp -= needed_fp;
                                }
                                arg.cast_to_maybe_noundef(cast, cx);
                            }
                            // Passed by reference, or returned through a return area pointer.
                            _ => regs.take_indirect(&spec.arch, is_ret, false),
                        }
                    } else if self.conv == CanonAbi::RustTail && arg_idx.is_some() {
                        assert!(arg.layout.is_sized(), "extern \"tail\" arguments must be sized");
                        arg.pass_by_stack_offset(None);
                    } else if abi_opt {
                        regs.take_indirect(&spec.arch, arg_idx.is_none(), arg.layout.is_unsized());
                    }
                }

                BackendRepr::SimdVector { .. } => {
                    // This is a fun case! The gist of what this is doing is
                    // that we want callers and callees to always agree on the
                    // ABI of how they pass SIMD arguments. If we were to *not*
                    // make these arguments indirect then they'd be immediates
                    // in LLVM, which means that they'd used whatever the
                    // appropriate ABI is for the callee and the caller. That
                    // means, for example, if the caller doesn't have AVX
                    // enabled but the callee does, then passing an AVX argument
                    // across this boundary would cause corrupt data to show up.
                    //
                    // This problem is fixed by passing most SIMD arguments through memory between
                    // callers and callees which should get them all to agree on ABI regardless of
                    // target feature sets, except for those that rely on target features that we
                    // know to be always available. Some more information about this issue can be
                    // found in #44367 and the comment on `can_pass_simd_directly`.
                    if spec.simd_types_indirect && !can_pass_simd_directly(arg) {
                        arg.make_indirect();
                        if abi_opt && arg_idx.is_some() {
                            regs.int = regs.int.saturating_sub(1);
                        }
                    } else if abi_opt && arg_idx.is_some() {
                        regs.fp = regs.fp.saturating_sub(1);
                    }
                }

                _ => {}
            }
        }
    }
}

/// Returns whether a return value larger than two registers may still be returned in registers
/// under `-Zrust-abi-opt`. `BackendRepr::Memory` values are classified later.
fn fits_rust_abi_opt_return_regs<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
    opt: RustAbiOpt,
    budget: &RegBudget,
    max_ret_agg_size: Size,
    max_simd_bits: u64,
) -> bool
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout + HasTargetSpec,
{
    match layout.backend_repr {
        BackendRepr::Memory { .. } => {
            layout.size <= max_ret_agg_size
                || (opt.discr_reg && try_pack_enum_discr_reg(cx, layout).is_some())
                || (opt.hva && vector_aggregate_len(cx, layout, max_simd_bits).is_some())
        }
        BackendRepr::ScalarPair { a, b, .. } => {
            let regs = |s: Scalar| match s.primitive() {
                Primitive::Float(_) => (0, 1),
                Primitive::Int(..) | Primitive::Pointer(_) => {
                    (s.size(cx).bytes().div_ceil(8) as usize, 0)
                }
            };
            let (int_a, fp_a) = regs(a);
            let (int_b, fp_b) = regs(b);
            let (needed_int, needed_fp) = (int_a + int_b, fp_a + fp_b);
            let min_regs = if opt.discr_reg { 3 } else { 2 };
            let max_regs = (opt.max_ret_aggregate_bytes() / 8).max(min_regs) as usize;
            needed_int + needed_fp <= max_regs
                && needed_int <= budget.ret_int
                && needed_fp <= budget.ret_fp
        }
        _ => false,
    }
}

/// The widest SIMD vector, in bits, that the Rust ABI passes in a single vector register.
fn max_direct_simd_bits(spec: &crate::spec::Target, opt: RustAbiOpt) -> u64 {
    if opt.wide_simd && effective_rust_abi_conv(spec, opt) == RustAbiConv::Elastic {
        512
    } else {
        128
    }
}

/// For `-Zrust-abi-opt=hva`: if `layout` consists only of SIMD vectors of a single size of at
/// most `max_vector_bits` (possibly nested in arrays, structs and tuples) with no padding,
/// returns how many there are (up to 8) and their size in bytes.
fn vector_aggregate_len<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
    max_vector_bits: u64,
) -> Option<(usize, u64)>
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    const MAX_VECTORS: u64 = 8;
    let bytes = layout.size.bytes();
    // The size of the vectors is that of the first one found.
    fn first_vector<'a, Ty, C>(cx: &C, layout: TyAndLayout<'a, Ty>) -> Option<u64>
    where
        Ty: TyAbiInterface<'a, C> + Copy,
        C: HasDataLayout,
    {
        match (layout.backend_repr, &layout.fields) {
            (BackendRepr::SimdVector { .. }, _) => Some(layout.size.bytes()),
            (_, FieldsShape::Array { count, .. }) if *count > 0 => {
                first_vector(cx, layout.field(cx, 0))
            }
            (_, FieldsShape::Arbitrary { .. }) => {
                (0..layout.fields.count()).find_map(|i| first_vector(cx, layout.field(cx, i)))
            }
            _ => None,
        }
    }
    if !layout.is_sized()
        || bytes == 0
        || !bytes.is_multiple_of(16)
        || bytes > 64 * MAX_VECTORS
        || !matches!(layout.variants, Variants::Single { .. })
    {
        return None;
    }
    let vec_bytes = first_vector(cx, layout)?;
    if !(vec_bytes == 16 || vec_bytes == 32 || vec_bytes == 64)
        || vec_bytes * 8 > max_vector_bits
        || !bytes.is_multiple_of(vec_bytes)
        || bytes / vec_bytes > MAX_VECTORS
        || layout.align.abi.bytes() < vec_bytes.min(16)
    {
        return None;
    }
    // Every byte of the value must be covered by exactly one vector field at an offset that is a
    // multiple of its size.
    fn visit<'a, Ty, C>(
        cx: &C,
        layout: TyAndLayout<'a, Ty>,
        off: Size,
        vec_bytes: u64,
        covered: &mut [bool; MAX_VECTORS as usize],
    ) -> bool
    where
        Ty: TyAbiInterface<'a, C> + Copy,
        C: HasDataLayout,
    {
        if layout.is_zst() {
            return true;
        }
        if !matches!(layout.variants, Variants::Single { .. }) {
            return false;
        }
        match layout.backend_repr {
            BackendRepr::SimdVector { .. } => {
                if layout.size.bytes() != vec_bytes || !off.bytes().is_multiple_of(vec_bytes) {
                    return false;
                }
                let idx = (off.bytes() / vec_bytes) as usize;
                if idx >= covered.len() || covered[idx] {
                    return false;
                }
                covered[idx] = true;
                true
            }
            BackendRepr::Memory { .. } | BackendRepr::ScalarPair { .. } => match layout.fields {
                FieldsShape::Array { stride, count } => {
                    let elem = layout.field(cx, 0);
                    (0..count).all(|i| visit(cx, elem, off + stride * i, vec_bytes, covered))
                }
                FieldsShape::Arbitrary { .. } => (0..layout.fields.count()).all(|i| {
                    visit(
                        cx,
                        layout.field(cx, i),
                        off + layout.fields.offset(i),
                        vec_bytes,
                        covered,
                    )
                }),
                FieldsShape::Primitive | FieldsShape::Union(_) => false,
            },
            _ => false,
        }
    }
    let mut covered = [false; MAX_VECTORS as usize];
    let n = (bytes / vec_bytes) as usize;
    (visit(cx, layout, Size::ZERO, vec_bytes, &mut covered) && covered[..n].iter().all(|&c| c))
        .then_some((n, vec_bytes))
}

/// Argument registers still available while assigning `-Zrust-abi-opt` argument passing modes.
struct ArgRegs {
    int: usize,
    fp: usize,
}

/// Returns the backend calling convention that `-Zrust-abi-opt` selects for `extern "Rust"`
/// functions on this target. `regcall` and `elastic` only take effect on x86_64 SysV targets.
pub fn effective_rust_abi_conv(spec: &crate::spec::Target, opt: RustAbiOpt) -> RustAbiConv {
    let sysv64 = spec.arch == Arch::X86_64
        && spec.os == crate::spec::Os::Linux
        && spec.rustc_abi != Some(RustcAbi::Softfloat);
    if sysv64 { opt.conv } else { RustAbiConv::Default }
}

/// The registers available to `-Zrust-abi-opt` for passing (`arg_*`) and returning (`ret_*`)
/// values. `ret_vec` is the number of 128-bit vectors that can be returned in registers, which
/// differs from `ret_fp` for the x86_64 C convention.
struct RegBudget {
    arg_int: usize,
    arg_fp: usize,
    ret_int: usize,
    ret_fp: usize,
    ret_vec: usize,
}

impl RegBudget {
    fn new(spec: &crate::spec::Target, opt: RustAbiOpt) -> Self {
        let (arg_int, arg_fp, ret_int, ret_fp, ret_vec) = match spec.arch {
            Arch::X86_64 => match effective_rust_abi_conv(spec, opt) {
                // `%rdi..%r9`, `%xmm0..%xmm7`; returns in `%rax, %rdx, %rcx`, scalars in
                // `%xmm0, %xmm1` and vectors in `%xmm0..%xmm3`.
                RustAbiConv::Default => (6, 8, 3, 2, 4),
                RustAbiConv::RegCall => (11, 16, 11, 16, 16),
                RustAbiConv::Elastic => (10, 16, 13, 16, 16),
            },
            // `x0..x7` and `v0..v7` for both arguments and return values.
            Arch::AArch64 => (8, 8, 8, 8, 8),
            _ => (0, 8, 2, 2, 2),
        };
        RegBudget { arg_int, arg_fp, ret_int, ret_fp, ret_vec }
    }
}

impl ArgRegs {
    fn new(budget: &RegBudget) -> Self {
        ArgRegs { int: budget.arg_int, fp: budget.arg_fp }
    }

    fn take_scalar<C: HasDataLayout>(&mut self, cx: &C, scalar: Scalar) {
        match scalar.primitive() {
            Primitive::Float(_) => self.fp = self.fp.saturating_sub(1),
            Primitive::Int(..) | Primitive::Pointer(_) => {
                let regs = scalar.size(cx).bytes().div_ceil(8) as usize;
                self.int = self.int.saturating_sub(regs);
            }
        }
    }

    /// Accounts for an argument passed by reference, or for an indirect return value.
    fn take_indirect(&mut self, arch: &Arch, is_ret: bool, is_unsized: bool) {
        let regs = match (is_ret, arch) {
            // The return area pointer is passed in `%rdi` on x86_64 and in `x8` (which is not an
            // argument register) on aarch64.
            (true, Arch::X86_64) => 1,
            (true, _) => 0,
            (false, _) if is_unsized => 2,
            (false, _) => 1,
        };
        self.int = self.int.saturating_sub(regs);
    }
}

/// Chooses how a `BackendRepr::Memory` aggregate larger than a pointer is passed (or, if `is_ret`,
/// returned) in registers under `-Zrust-abi-opt`, returning the cast type and the number of
/// integer and floating-point registers it needs, or `None` if it should stay indirect.
///
/// This depends only on `layout` and the target, so every caller and callee of a function agree.
fn classify_rust_abi_aggregate<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
    opt: RustAbiOpt,
    budget: &RegBudget,
    is_ret: bool,
    avail_int_regs: usize,
    max_agg_size: Size,
    max_simd_bits: u64,
) -> Option<(CastTarget, usize, usize)>
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout + HasTargetSpec,
{
    let size = layout.size;
    let bytes = size.bytes();
    // Aggregates of 128-bit vectors use one vector register per element, independently of the
    // size limits for other aggregates.
    if opt.hva
        && matches!(cx.target_spec().arch, Arch::X86_64 | Arch::AArch64)
        && let Some((n, vec_bytes)) = vector_aggregate_len(cx, layout, max_simd_bits)
    {
        if is_ret && n > budget.ret_vec {
            return None;
        }
        let hint_vector_elem = Primitive::Int(rustc_abi::Integer::I64, false);
        let unit =
            Reg { kind: RegKind::Vector { hint_vector_elem }, size: Size::from_bytes(vec_bytes) };
        let cast = CastTarget::from(Uniform::new(unit, size));
        return Some((cast, 0, n));
    }
    let max_bytes = if opt.discr_reg { max_agg_size.bytes().max(32) } else { max_agg_size.bytes() };
    // Byte buffers with low alignment are left in memory: loading them into registers needs
    // unaligned or partial loads that cost more than passing a pointer.
    if bytes <= 8 || bytes > max_bytes || layout.align.abi.bytes() < 4 {
        return None;
    }
    // Values that straddle a register boundary would have to be reassembled from two registers,
    // which defeats SROA and causes store-to-load forwarding stalls.
    let mut variant_budget = 8;
    if has_unaligned_or_straddling_sublayout(cx, layout, Size::ZERO, &mut variant_budget) {
        return None;
    }
    let n = bytes.div_ceil(8) as usize;

    // Only drop an enum's padding when it would otherwise not be passed in registers, so values
    // that already fit aren't repacked with shifts and masks.
    let would_spill = size > max_agg_size || (!is_ret && n > avail_int_regs);
    if opt.discr_reg
        && would_spill
        && let Some((packed_size, packed_fields)) = try_pack_enum_discr_reg(cx, layout)
    {
        let cast = CastTarget::from(Uniform::new(Reg::i64(), packed_size))
            .with_packed_fields(packed_fields);
        return Some((cast, packed_size.bytes().div_ceil(8) as usize, 0));
    }
    if size > max_agg_size {
        return None;
    }

    // An integer cast covering `size`. A trailing half-word is passed as `i32` so that the cast
    // type does not extend past the end of the value.
    let int_cast_target = |size: Size| -> CastTarget {
        let b = size.bytes();
        if b > 8 && b % 8 == 4 {
            let mut prefix = ArrayVec::<Reg, 8>::new();
            for _ in 0..(b / 8) {
                prefix.push(Reg::i64());
            }
            CastTarget::prefixed(prefix, Uniform::from(Reg::i32()))
        } else {
            CastTarget::from(Uniform::new(Reg::i64(), size))
        }
    };

    match cx.target_spec().arch {
        Arch::AArch64 => {
            if let Ok(ha) = layout.homogeneous_aggregate(cx)
                && let Some(unit) = ha.unit()
                && unit.kind == RegKind::Float
            {
                let count = (bytes / unit.size.bytes()) as usize;
                if count <= 4 {
                    return Some((CastTarget::from(Uniform::consecutive(unit, size)), 0, count));
                }
            }
            Some((int_cast_target(size), n, 0))
        }
        Arch::X86_64 => {
            let mut classes = [None; 8];
            let mut variant_budget = 8;
            classify_eightbytes(cx, layout, opt, &mut classes, Size::ZERO, &mut variant_budget)
                .ok()?;

            let (max_ret_int, max_ret_sse) = (budget.ret_int, budget.ret_fp);
            let mut needed_int = 0usize;
            let mut needed_sse = 0usize;
            for class in &mut classes[..n] {
                let mut c = class.unwrap_or(EightbyteClass::Int);
                if is_ret && c == EightbyteClass::Sse && needed_sse >= max_ret_sse {
                    c = EightbyteClass::Int;
                }
                *class = Some(c);
                match c {
                    EightbyteClass::Int => needed_int += 1,
                    EightbyteClass::Sse => needed_sse += 1,
                }
            }
            if is_ret && (needed_int > max_ret_int || needed_sse > max_ret_sse) {
                return None;
            }
            if needed_sse == 0 {
                return Some((int_cast_target(size), needed_int, 0));
            }
            let mut prefix = ArrayVec::<Reg, 8>::new();
            for (k, class) in classes[..n].iter().enumerate() {
                let rem = if k + 1 == n { bytes - (k as u64) * 8 } else { 8 };
                prefix.push(match (class.unwrap_or(EightbyteClass::Int), rem) {
                    (EightbyteClass::Sse, 4) => Reg::f32(),
                    (EightbyteClass::Sse, _) => Reg::f64(),
                    (EightbyteClass::Int, 4) => Reg::i32(),
                    (EightbyteClass::Int, _) => Reg::i64(),
                });
            }
            Some((
                CastTarget::prefixed(prefix, Uniform::new(Reg::i64(), Size::ZERO)),
                needed_int,
                needed_sse,
            ))
        }
        _ => None,
    }
}

/// For `-Zrust-abi-opt=discr-reg`: finds a shorter encoding of a 24- or 32-byte direct-tagged
/// integer-only enum that leaves out its padding, returning the packed size and the
/// `(rust_offset, abi_offset, size)` entries for `CastTarget::packed_fields`.
///
/// This applies when an 8-byte word is padding in every variant (e.g. bytes 8..16 of
/// `Result<u128, u32>`, 32 -> 24 bytes), or when two words each only use one 4-byte half (e.g.
/// the tag and a trailing `u32`), which are then passed together in one word.
fn try_pack_enum_discr_reg<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
) -> Option<(Size, ArrayVec<(Size, Size, Size), 8>)>
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    let total_bytes = layout.size.bytes();
    if !matches!(total_bytes, 24 | 32) || layout.align.abi.bytes() < 4 {
        return None;
    }
    let Variants::Multiple { tag_encoding: TagEncoding::Direct, ref variants, .. } =
        layout.variants
    else {
        return None;
    };
    if variants.len() > 4 {
        return None;
    }

    let mut active = [false; 32];
    let mut has_float = false;
    let mut variant_budget = 8;
    let is_le = cx.data_layout().endian == Endian::Little;
    mark_active_bytes(
        cx,
        layout,
        Size::ZERO,
        true,
        is_le,
        &mut variant_budget,
        &mut active,
        &mut has_float,
    );
    if has_float {
        return None;
    }

    // The used part of each 8-byte word, as `(rust_offset, size)`.
    let num_words = (total_bytes / 8) as usize;
    let mut chunks = ArrayVec::<(Size, Size), 4>::new();
    for w in 0..num_words {
        let base = w * 8;
        let word = &active[base..base + 8];
        if word == [false; 8] {
            continue;
        }
        if word[4..8] == [false; 4] {
            chunks.push((Size::from_bytes(base as u64), Size::from_bytes(4)));
        } else if word[0..4] == [false; 4] {
            chunks.push((Size::from_bytes((base + 4) as u64), Size::from_bytes(4)));
        } else if layout.align.abi.bytes() >= 8 {
            chunks.push((Size::from_bytes(base as u64), Size::from_bytes(8)));
        } else {
            return None;
        }
    }
    if chunks.is_empty() {
        return None;
    }

    let count_4b = chunks.iter().filter(|&&(_, sz)| sz.bytes() == 4).count();
    let count_8b = chunks.len() - count_4b;
    let packed_words = count_8b + count_4b.div_ceil(2);
    if packed_words >= num_words || packed_words > 3 {
        return None;
    }

    // A chunk that starts a word of an 8-byte aligned value is moved as the whole word.
    let widen = |rust_off: Size, sz: Size| {
        if rust_off.bytes() % 8 == 0 && layout.align.abi.bytes() >= 8 {
            Size::from_bytes(8)
        } else {
            sz
        }
    };
    let mut packed = ArrayVec::<(Size, Size, Size), 8>::new();
    let mut cursor = Size::ZERO;
    if count_4b >= 2 {
        // Pair the first two 4-byte chunks in ABI word 0, then give each remaining chunk a word.
        let mut halves = chunks.iter().filter(|&&(_, sz)| sz.bytes() == 4);
        let &(first, _) = halves.next().unwrap();
        let &(second, _) = halves.next().unwrap();
        packed.push((first, Size::ZERO, Size::from_bytes(4)));
        packed.push((second, Size::from_bytes(4), Size::from_bytes(4)));
        cursor = Size::from_bytes(8);
        for &(rust_off, sz) in &chunks {
            if rust_off != first && rust_off != second {
                packed.push((rust_off, cursor, widen(rust_off, sz)));
                cursor += Size::from_bytes(8);
            }
        }
    } else {
        // At least one whole word is padding; pass each remaining word in its own register.
        for &(rust_off, sz) in &chunks {
            packed.push((rust_off, cursor, widen(rust_off, sz)));
            cursor += Size::from_bytes(8);
        }
    }
    Some((cursor, packed))
}

/// Marks the bytes of `layout`, placed at offset `off`, that hold data in any variant. On
/// little-endian targets only the low bytes of the root enum's tag that can be nonzero are
/// marked. Sets `has_float` for floats, vectors, or too many variants, which aren't packed.
fn mark_active_bytes<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
    off: Size,
    is_root: bool,
    is_le: bool,
    variant_budget: &mut usize,
    active: &mut [bool; 32],
    has_float: &mut bool,
) where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    if *has_float || layout.is_zst() || layout.is_uninhabited() {
        return;
    }
    let mark = |active: &mut [bool; 32], start: u64, len: u64| {
        let (start, end) = (start as usize, (start + len) as usize);
        for b in &mut active[start.min(32)..end.min(32)] {
            *b = true;
        }
    };
    match layout.backend_repr {
        BackendRepr::Scalar(scalar) => {
            if matches!(scalar.primitive(), Primitive::Float(_)) {
                *has_float = true;
            }
            mark(active, off.bytes(), layout.size.bytes());
        }
        BackendRepr::SimdVector { .. } | BackendRepr::SimdScalableVector { .. } => {
            *has_float = true;
        }
        BackendRepr::ScalarPair { .. } | BackendRepr::Memory { .. } => {
            if let FieldsShape::Union(_) = layout.fields {
                mark(active, off.bytes(), layout.size.bytes());
                return;
            }
            if let FieldsShape::Array { stride, count } = layout.fields {
                if count > 0 {
                    let elem = layout.field(cx, 0);
                    for i in 0..count {
                        let elem_off = off + stride * i;
                        mark_active_bytes(
                            cx,
                            elem,
                            elem_off,
                            false,
                            is_le,
                            variant_budget,
                            active,
                            has_float,
                        );
                    }
                }
                return;
            }
            for i in 0..layout.fields.count() {
                let field_off = off + layout.fields.offset(i);
                let field = layout.field(cx, i);
                // The tag of the root enum: only its low bytes that can be nonzero carry data.
                // `store_cast` zero-extends it when writing it back.
                if is_root
                    && is_le
                    && i == 0
                    && field_off == Size::ZERO
                    && let BackendRepr::Scalar(scalar) = field.backend_repr
                    && let Primitive::Int(..) = scalar.primitive()
                {
                    let max = scalar.valid_range(cx).end;
                    let used = match max {
                        0..=0xff => 1,
                        0x100..=0xffff => 2,
                        0x1_0000..=0xffff_ffff => 4,
                        _ => field.size.bytes(),
                    };
                    mark(active, 0, used.min(field.size.bytes()));
                    continue;
                }
                mark_active_bytes(
                    cx,
                    field,
                    field_off,
                    false,
                    is_le,
                    variant_budget,
                    active,
                    has_float,
                );
            }
            if let Variants::Multiple { ref variants, .. } = layout.variants {
                if variants.len() > *variant_budget {
                    *has_float = true;
                    return;
                }
                *variant_budget -= variants.len();
                for variant_idx in variants.indices() {
                    let variant = layout.for_variant(cx, variant_idx);
                    mark_active_bytes(
                        cx,
                        variant,
                        off,
                        false,
                        is_le,
                        variant_budget,
                        active,
                        has_float,
                    );
                }
            }
        }
    }
}

/// Returns whether `layout`, placed at offset `off`, contains a misaligned value, or a scalar,
/// array, or union that is split across an 8-byte register boundary. Multi-variant layouts visit
/// every variant, up to a total of `variant_budget` variants.
fn has_unaligned_or_straddling_sublayout<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
    off: Size,
    variant_budget: &mut usize,
) -> bool
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    if layout.is_zst() {
        return false;
    }
    if !off.is_aligned(layout.align.abi) {
        return true;
    }
    let sz = layout.size.bytes();
    let ob = off.bytes();
    if matches!(
        layout.backend_repr,
        BackendRepr::Scalar(_)
            | BackendRepr::SimdVector { .. }
            | BackendRepr::SimdScalableVector { .. }
    ) || matches!(layout.fields, FieldsShape::Array { .. } | FieldsShape::Union(_))
    {
        if sz > 8 && ob % 8 != 0 {
            return true;
        }
        if sz > 1 && sz <= 8 && (ob / 8) != ((ob + sz - 1) / 8) {
            return true;
        }
        if let FieldsShape::Array { count, .. } = layout.fields {
            let elem = layout.field(cx, 0);
            return count > 0
                && has_unaligned_or_straddling_sublayout(cx, elem, off, variant_budget);
        }
        if !matches!(layout.fields, FieldsShape::Union(_)) {
            return false;
        }
    }
    if let FieldsShape::Arbitrary { .. } = layout.fields {
        for i in 0..layout.fields.count() {
            let field = layout.field(cx, i);
            let field_off = off + layout.fields.offset(i);
            if has_unaligned_or_straddling_sublayout(cx, field, field_off, variant_budget) {
                return true;
            }
        }
    }
    if let Variants::Multiple { variants, .. } = &layout.variants {
        if variants.len() > *variant_budget {
            return true;
        }
        *variant_budget -= variants.len();
        for variant_idx in variants.indices() {
            let variant = layout.for_variant(cx, variant_idx);
            if has_unaligned_or_straddling_sublayout(cx, variant, off, variant_budget) {
                return true;
            }
        }
    }
    false
}

/// The register class of an eightbyte of an aggregate, as in the SysV x86_64 classification.
/// `Int` is ordered first so that merging two classes with `min` prefers it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum EightbyteClass {
    Int,
    Sse,
}

/// Merges the register classes of the scalars in `layout`, placed at offset `off`, into
/// `classes`. Fails for misaligned values, scalable vectors, values past 64 bytes, or more than
/// `variant_budget` variants in total.
fn classify_eightbytes<'a, Ty, C>(
    cx: &C,
    layout: TyAndLayout<'a, Ty>,
    opt: RustAbiOpt,
    classes: &mut [Option<EightbyteClass>; 8],
    off: Size,
    variant_budget: &mut usize,
) -> Result<(), ()>
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    if !off.is_aligned(layout.align.abi) {
        return if layout.is_zst() { Ok(()) } else { Err(()) };
    }
    let class = match layout.backend_repr {
        BackendRepr::Scalar(scalar) => match scalar.primitive() {
            Primitive::Int(..) | Primitive::Pointer(_) => EightbyteClass::Int,
            Primitive::Float(_) => EightbyteClass::Sse,
        },
        BackendRepr::SimdVector { .. } => {
            // With `hva`, aggregates of vectors use vector registers, and anything else
            // containing a vector stays in memory rather than being split into integer registers.
            if layout.size.bytes() > 8 && opt.hva {
                return Err(());
            } else if layout.size.bytes() > 8 {
                EightbyteClass::Int
            } else {
                EightbyteClass::Sse
            }
        }
        BackendRepr::SimdScalableVector { .. } => return Err(()),
        BackendRepr::ScalarPair { .. } | BackendRepr::Memory { .. } => {
            for i in 0..layout.fields.count() {
                let field_off = off + layout.fields.offset(i);
                classify_eightbytes(
                    cx,
                    layout.field(cx, i),
                    opt,
                    classes,
                    field_off,
                    variant_budget,
                )?;
            }
            if let Variants::Multiple { variants, .. } = &layout.variants {
                if variants.len() > *variant_budget {
                    return Err(());
                }
                *variant_budget -= variants.len();
                for variant_idx in variants.indices() {
                    let variant = layout.for_variant(cx, variant_idx);
                    classify_eightbytes(cx, variant, opt, classes, off, variant_budget)?;
                }
            }
            return Ok(());
        }
    };
    if layout.size == Size::ZERO {
        return Ok(());
    }
    let first = (off.bytes() / 8) as usize;
    let last = ((off.bytes() + layout.size.bytes() - 1) / 8) as usize;
    if last >= classes.len() {
        return Err(());
    }
    for slot in &mut classes[first..=last] {
        *slot = Some(slot.map_or(class, |old| old.min(class)));
    }
    Ok(())
}

/// Determines whether `layout` contains no uninit bytes (no padding, no unions),
/// using only the computed layout.
///
/// Conservative: returns `false` for anything it cannot prove fully initialized,
/// including multi-variant enums and SIMD vectors.
// FIXME: extend to multi-variant enums (per-variant padding analysis needed).
fn layout_is_noundef<'a, Ty, C>(layout: TyAndLayout<'a, Ty>, cx: &C) -> bool
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    match layout.backend_repr {
        BackendRepr::Scalar(scalar) => !scalar.is_uninit_valid(),
        BackendRepr::ScalarPair { a: s1, b: s2, b_offset: _ } => {
            !s1.is_uninit_valid()
                && !s2.is_uninit_valid()
                // Ensure there is no padding.
                && s1.size(cx) + s2.size(cx) == layout.size
        }
        BackendRepr::Memory { .. } => match layout.fields {
            FieldsShape::Primitive | FieldsShape::Union(_) => false,
            // Array elements are at stride offsets with no inter-element gaps.
            FieldsShape::Array { stride: _, count } => {
                count == 0 || layout_is_noundef(layout.field(cx, 0), cx)
            }
            FieldsShape::Arbitrary { .. } => {
                // With `Variants::Multiple`, `layout.fields` only covers shared
                // bytes (niche/discriminant); per-variant data is absent, so
                // full coverage cannot be proven.
                matches!(layout.variants, Variants::Single { .. }) && fields_are_noundef(layout, cx)
            }
        },
        BackendRepr::SimdVector { .. } | BackendRepr::SimdScalableVector { .. } => false,
    }
}

/// Returns `true` if the fields of `layout` contiguously cover bytes `0..layout.size`
/// with no padding gaps and each field is recursively `layout_is_noundef`.
fn fields_are_noundef<'a, Ty, C>(layout: TyAndLayout<'a, Ty>, cx: &C) -> bool
where
    Ty: TyAbiInterface<'a, C> + Copy,
    C: HasDataLayout,
{
    let mut cursor = Size::ZERO;
    for i in layout.fields.index_by_increasing_offset() {
        let field = layout.field(cx, i);
        if field.size == Size::ZERO {
            continue;
        }
        if layout.fields.offset(i) != cursor {
            return false;
        }
        if !layout_is_noundef(field, cx) {
            return false;
        }
        cursor += field.size;
    }
    cursor == layout.size
}

// Some types are used a lot. Make sure they don't unintentionally get bigger.
#[cfg(target_pointer_width = "64")]
mod size_asserts {
    use rustc_data_structures::static_assert_size;

    use super::*;
    // tidy-alphabetical-start
    static_assert_size!(ArgAbi<'_, usize>, 56);
    static_assert_size!(FnAbi<'_, usize>, 80);
    // tidy-alphabetical-end
}
