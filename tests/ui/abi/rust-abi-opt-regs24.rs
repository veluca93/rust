//@ run-pass
//@ compile-flags: -Zrust-abi-opt=regs24
//@ revisions: opt0 opt3
//@[opt0] compile-flags: -Copt-level=0
//@[opt3] compile-flags: -Copt-level=3

// Checks that values passed and returned under `-Zrust-abi-opt=regs24` arrive intact, including
// when the argument registers run out partway through a call and when a 24-byte float aggregate
// is returned partly in a GPR. Only local functions are called with the affected types, so this
// doesn't depend on how the standard library was built.

#[derive(Clone, Copy, PartialEq)]
struct Three64s {
    a: u64,
    b: u64,
    c: u64,
}

#[derive(Clone, Copy, PartialEq)]
struct ThreeF64 {
    x: f64,
    y: f64,
    z: f64,
}

#[derive(Clone, Copy, PartialEq)]
struct Mixed {
    x: f64,
    n: u32,
    m: u32,
    y: f64,
}

#[inline(never)]
fn rotate(v: Three64s) -> Three64s {
    Three64s { a: v.c, b: v.a, c: v.b }
}

#[inline(never)]
fn scale(v: ThreeF64, k: f64) -> ThreeF64 {
    ThreeF64 { x: v.x * k, y: v.y * k, z: v.z * k }
}

#[inline(never)]
fn mix(v: Mixed) -> Mixed {
    Mixed { x: v.y, n: v.m, m: v.n, y: v.x }
}

#[inline(never)]
fn many(a: Three64s, b: Three64s, c: Three64s, d: Mixed, e: u64) -> (u64, u128) {
    let sum = a.a + a.b + a.c + b.a + b.b + b.c + c.a + c.b + c.c + d.n as u64 + d.m as u64 + e;
    (sum, (d.x + d.y) as u128)
}

#[inline(never)]
fn wide_pair(a: u64, b: u128) -> (u64, u128) {
    (b as u64, a as u128 | (b << 64))
}

fn check(cond: bool) {
    if !cond {
        std::process::abort();
    }
}

fn main() {
    let v = Three64s { a: 1, b: 2, c: 3 };
    check(rotate(v) == Three64s { a: 3, b: 1, c: 2 });
    let rp: fn(Three64s) -> Three64s = std::hint::black_box(rotate);
    check(rp(v) == Three64s { a: 3, b: 1, c: 2 });

    let f = ThreeF64 { x: 1.0, y: -2.0, z: 0.5 };
    check(scale(f, 4.0) == ThreeF64 { x: 4.0, y: -8.0, z: 2.0 });

    let m = Mixed { x: 1.25, n: 7, m: 9, y: -3.5 };
    check(mix(m) == Mixed { x: -3.5, n: 9, m: 7, y: 1.25 });

    let w = Three64s { a: 10, b: 20, c: 30 };
    let (sum, fsum) = many(v, w, Three64s { a: 100, b: 200, c: 300 }, m, 1000);
    check(sum == 6 + 60 + 600 + 16 + 1000);
    check(fsum == 0);

    let (lo, hi) = wide_pair(5, (7u128 << 64) | 11);
    check(lo == 11);
    check(hi == (11u128 << 64) | 5);
}
