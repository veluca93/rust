//@ run-pass
//@ revisions: discr_only all_opt0 all_opt3 lean
//@[discr_only] compile-flags: -Zrust-abi-opt=discr-reg -Copt-level=0
//@[all_opt0] compile-flags: -Zrust-abi-opt=regs24,discr-reg -Copt-level=0
//@[all_opt3] compile-flags: -Zrust-abi-opt=regs24,discr-reg -Copt-level=3
//@[lean] compile-flags: -Zrust-abi-opt=lean -Copt-level=3

// Checks that enums passed without their padding under `-Zrust-abi-opt=discr-reg` arrive intact,
// including their tags, through direct and `fn` pointer calls. Only local functions are called
// with the affected types, so this doesn't depend on how the standard library was built.

#[derive(Clone, Copy, PartialEq)]
enum WideResult {
    Ok(u128),
    Err(u32),
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u32)]
enum Halves {
    A(u64, u64, u32),
    B(u64),
}

#[derive(Clone, Copy, PartialEq)]
#[repr(u64)]
enum WideTag {
    A(u64, u32),
    B = 0x1_0000_0000,
    C(u64, u64, u64),
}

#[inline(never)]
fn flip(x: WideResult) -> WideResult {
    match x {
        WideResult::Ok(v) => WideResult::Err(v as u32 ^ 0x5555),
        WideResult::Err(e) => WideResult::Ok((e as u128) << 100 | 3),
    }
}

#[inline(never)]
fn swap(x: Halves) -> Halves {
    match x {
        Halves::A(a, b, c) => Halves::A(b, a, c.wrapping_add(1)),
        Halves::B(b) => Halves::B(!b),
    }
}

#[inline(never)]
fn next(x: WideTag) -> WideTag {
    match x {
        WideTag::A(a, b) => WideTag::C(a, b as u64, a + b as u64),
        WideTag::B => WideTag::A(1, 2),
        WideTag::C(..) => WideTag::B,
    }
}

#[inline(never)]
fn many(a: WideResult, b: WideResult, c: Halves) -> u128 {
    let x = match a {
        WideResult::Ok(v) => v,
        WideResult::Err(e) => e as u128,
    };
    let y = match b {
        WideResult::Ok(v) => v,
        WideResult::Err(e) => e as u128,
    };
    let z = match c {
        Halves::A(a, b, c) => (a + b + c as u64) as u128,
        Halves::B(b) => b as u128,
    };
    x + y + z
}

fn check(cond: bool) {
    if !cond {
        std::process::abort();
    }
}

fn main() {
    check(flip(WideResult::Ok(u128::MAX)) == WideResult::Err(u32::MAX ^ 0x5555));
    check(flip(WideResult::Err(7)) == WideResult::Ok(7u128 << 100 | 3));
    let fp: fn(WideResult) -> WideResult = std::hint::black_box(flip);
    check(fp(WideResult::Err(1)) == WideResult::Ok(1u128 << 100 | 3));

    check(swap(Halves::A(1, 2, u32::MAX)) == Halves::A(2, 1, 0));
    check(swap(Halves::B(0)) == Halves::B(u64::MAX));
    let sp: fn(Halves) -> Halves = std::hint::black_box(swap);
    check(sp(Halves::A(10, 20, 30)) == Halves::A(20, 10, 31));

    check(next(WideTag::A(5, 6)) == WideTag::C(5, 6, 11));
    check(next(WideTag::B) == WideTag::A(1, 2));
    check(next(WideTag::C(1, 2, 3)) == WideTag::B);

    check(many(WideResult::Ok(1 << 64), WideResult::Err(2), Halves::A(3, 4, 5)) == (1 << 64) + 14);
}
