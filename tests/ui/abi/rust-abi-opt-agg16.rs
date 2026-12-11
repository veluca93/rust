//@ run-pass
//@ compile-flags: -Zrust-abi-opt=agg16
//@ revisions: opt0 opt3
//@[opt0] compile-flags: -Copt-level=0
//@[opt3] compile-flags: -Copt-level=3

// Checks that values passed and returned under `-Zrust-abi-opt=agg16` arrive intact through
// direct calls, `fn` pointers, and `dyn Trait` calls. Only local functions are called with the
// affected types, so this doesn't depend on how the standard library was built.

#[derive(Clone, Copy, PartialEq)]
struct Three32s {
    a: u32,
    b: u32,
    c: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum WideOrNarrow {
    Wide(u64),
    Narrow(u32),
}

#[derive(Clone, Copy, PartialEq)]
struct FloatsAndInt {
    x: f32,
    y: f32,
    z: u64,
}

#[inline(never)]
fn rotate(
    v: Three32s,
    w: WideOrNarrow,
    f: FloatsAndInt,
) -> (Three32s, WideOrNarrow, FloatsAndInt) {
    let w = match w {
        WideOrNarrow::Wide(x) => WideOrNarrow::Narrow(x as u32 + 1),
        WideOrNarrow::Narrow(x) => WideOrNarrow::Wide(x as u64 + 1),
    };
    (Three32s { a: v.c, b: v.a, c: v.b }, w, FloatsAndInt { x: f.y, y: f.x, z: f.z + 1 })
}

#[inline(never)]
fn first(v: Three32s) -> Three32s {
    Three32s { a: v.c, b: v.a, c: v.b }
}

#[inline(never)]
fn widen(w: WideOrNarrow) -> WideOrNarrow {
    match w {
        WideOrNarrow::Wide(x) => WideOrNarrow::Narrow(x as u32 + 1),
        WideOrNarrow::Narrow(x) => WideOrNarrow::Wide(x as u64 + 1),
    }
}

trait Transform {
    fn apply(&self, v: Three32s, f: FloatsAndInt) -> FloatsAndInt;
}

struct Adder(u64);

impl Transform for Adder {
    #[inline(never)]
    fn apply(&self, v: Three32s, f: FloatsAndInt) -> FloatsAndInt {
        FloatsAndInt { x: f.x * 2.0, y: f.y * 2.0, z: f.z + self.0 + (v.a + v.b + v.c) as u64 }
    }
}

fn check(cond: bool) {
    if !cond {
        std::process::abort();
    }
}

fn main() {
    let v = Three32s { a: 1, b: 2, c: 3 };
    let f = FloatsAndInt { x: 1.5, y: -2.5, z: 40 };

    let (v2, w2, f2) = rotate(v, WideOrNarrow::Wide(0x1_0000_0007), f);
    check(v2 == Three32s { a: 3, b: 1, c: 2 });
    check(w2 == WideOrNarrow::Narrow(8));
    check(f2 == FloatsAndInt { x: -2.5, y: 1.5, z: 41 });

    let fp: fn(Three32s) -> Three32s = std::hint::black_box(first);
    check(fp(v) == Three32s { a: 3, b: 1, c: 2 });
    let wp: fn(WideOrNarrow) -> WideOrNarrow = std::hint::black_box(widen);
    check(wp(WideOrNarrow::Narrow(u32::MAX)) == WideOrNarrow::Wide(u32::MAX as u64 + 1));

    let t: &dyn Transform = std::hint::black_box(&Adder(100));
    check(t.apply(v, f) == FloatsAndInt { x: 3.0, y: -5.0, z: 146 });
}
