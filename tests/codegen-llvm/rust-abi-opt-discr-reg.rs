//@ add-minicore
//@ revisions: x86_64 aarch64
//@ compile-flags: -Copt-level=0 -Zrust-abi-opt=regs24,discr-reg
//@[x86_64] compile-flags: --target x86_64-unknown-linux-gnu
//@[x86_64] needs-llvm-components: x86
//@[aarch64] compile-flags: --target aarch64-unknown-linux-gnu
//@[aarch64] needs-llvm-components: aarch64

// Tests that `-Zrust-abi-opt=discr-reg` passes 32-byte direct-tagged enums in three registers by
// leaving out the bytes that are padding in every variant.

#![feature(no_core, lang_items)]
#![crate_type = "lib"]
#![no_std]
#![no_core]

extern crate minicore;
use minicore::*;

// 32 bytes, align 16: the tag at offset 0 (only its low byte is ever nonzero), and either a u128
// in 16..32 or a u32 in 16..20. Bytes 8..16 hold no data in any variant.
pub enum WideResult {
    Ok(u128),
    Err(u32),
}

// 32 bytes, align 8: the tag in 0..4, u64s in 8..24 and a u32 in 24..28. Bytes 4..8 and 28..32
// are never used, so the tag and the u32 share a register.
#[repr(u32)]
pub enum Halves {
    A(u64, u64, u32),
    B(u64),
}

// CHECK-LABEL: define{{.*}} [3 x i64] @pass_wide_result([3 x i64] {{.*}}%0)
#[no_mangle]
#[inline(never)]
pub fn pass_wide_result(x: WideResult) -> WideResult {
    // The first word is zero-extended over bytes 8..16, which may be the high half of the tag.
    // CHECK: %x = alloca [32 x i8], align 16
    // CHECK: [[W0:%.+]] = extractvalue [3 x i64] %0, 0
    // CHECK-NEXT: [[TAG:%.+]] = zext i64 [[W0]] to i128
    // CHECK-NEXT: store i128 [[TAG]], ptr %x, align 16
    // CHECK-NEXT: [[W1:%.+]] = extractvalue [3 x i64] %0, 1
    // CHECK-NEXT: [[X_16:%.+]] = getelementptr inbounds i8, ptr %x, i64 16
    // CHECK-NEXT: store i64 [[W1]], ptr [[X_16]], align 16
    // CHECK-NEXT: [[W2:%.+]] = extractvalue [3 x i64] %0, 2
    // CHECK-NEXT: [[X_24:%.+]] = getelementptr inbounds i8, ptr %x, i64 24
    // CHECK-NEXT: store i64 [[W2]], ptr [[X_24]], align 8
    x
}

// CHECK-LABEL: define{{.*}} [3 x i64] @pass_halves([3 x i64] {{.*}}%0)
#[no_mangle]
#[inline(never)]
pub fn pass_halves(x: Halves) -> Halves {
    // The tag's word is written back zero-extended so that the whole tag reads back correctly.
    // CHECK: [[W0:%.+]] = extractvalue [3 x i64] %0, 0
    // CHECK-NEXT: [[TAG32:%.+]] = trunc i64 [[W0]] to i32
    // CHECK-NEXT: [[TAG64:%.+]] = zext i32 [[TAG32]] to i64
    // CHECK-NEXT: store i64 [[TAG64]], ptr %x, align 8
    // CHECK-NEXT: [[HI:%.+]] = lshr i64 [[W0]], 32
    // CHECK-NEXT: [[C:%.+]] = trunc i64 [[HI]] to i32
    // CHECK-NEXT: [[X_24:%.+]] = getelementptr inbounds i8, ptr %x, i64 24
    // CHECK-NEXT: store i32 [[C]], ptr [[X_24]], align 8

    // CHECK: [[LO:%.+]] = load i32, ptr %_0, align 8
    // CHECK-NEXT: [[LO64:%.+]] = zext i32 [[LO]] to i64
    // CHECK-NEXT: [[RET_24:%.+]] = getelementptr inbounds i8, ptr %_0, i64 24
    // CHECK-NEXT: [[C2:%.+]] = load i32, ptr [[RET_24]], align 8
    // CHECK-NEXT: [[C64:%.+]] = zext i32 [[C2]] to i64
    // CHECK-NEXT: [[C_HI:%.+]] = shl i64 [[C64]], 32
    // CHECK-NEXT: [[RET_W0:%.+]] = or disjoint i64 [[LO64]], [[C_HI]]
    // CHECK-NEXT: insertvalue [3 x i64] poison, i64 [[RET_W0]], 0
    x
}
