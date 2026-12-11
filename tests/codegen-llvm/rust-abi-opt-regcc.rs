// ignore-tidy-file-linelength
//@ add-minicore
//@ revisions: lean regcall elastic wide
//@ compile-flags: -Copt-level=0 --target x86_64-unknown-linux-gnu
//@ needs-llvm-components: x86
//@[lean] compile-flags: -Zrust-abi-opt=lean,hva
//@[regcall] compile-flags: -Zrust-abi-opt=lean,hva,regcall
//@[elastic] compile-flags: -Zrust-abi-opt=lean,hva,elastic
//@[wide] compile-flags: -Zrust-abi-opt=lean,hva,elastic,regs32,ret64

// Tests the calling conventions and register budgets selected by `-Zrust-abi-opt=regcall` and
// `-Zrust-abi-opt=elastic`, and the `regs32`, `ret64` and `hva` options.

#![feature(no_core, lang_items, repr_simd)]
#![crate_type = "lib"]
#![no_std]
#![no_core]

extern crate minicore;
use minicore::*;

pub struct Three64s {
    a: u64,
    b: u64,
    c: u64,
}

pub struct Four64s {
    a: u64,
    b: u64,
    c: u64,
    d: u64,
}

pub struct Five64s {
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
}

#[repr(simd)]
pub struct I64x2([i64; 2]);
impl Copy for I64x2 {}

// lean-LABEL: define{{.*}} i64 @ten(
// regcall-LABEL: define{{.*}} x86_regcallcc {{.*}}i64 @ten(
// elastic-LABEL: define{{.*}} cc128 {{.*}}i64 @ten(
// wide-LABEL: define{{.*}} cc128 {{.*}}i64 @ten(
#[no_mangle]
#[inline(never)]
pub fn ten(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64, i: u64, j: u64) -> u64 {
    j
}

// CHECK-LABEL: @calls_ten(
// lean: call {{.*}}i64 @ten(
// regcall: call x86_regcallcc {{.*}}i64 @ten(
// elastic: call cc128 {{.*}}i64 @ten(
// wide: call cc128 {{.*}}i64 @ten(
#[no_mangle]
pub fn calls_ten(x: u64) -> u64 {
    ten(x, 1, 2, 3, 4, 5, 6, 7, 8, 9)
}

// `extern "C"` functions keep the C convention.
// CHECK-LABEL: define{{.*}} i64 @c_fn(
// CHECK-NOT: cc128
// CHECK-NOT: x86_regcallcc
#[no_mangle]
pub extern "C" fn c_fn(x: u64) -> u64 {
    x
}

// With 6 argument registers, the third 24-byte aggregate is passed by reference; with more, all
// three are passed in registers.
// lean-LABEL: define{{.*}} i64 @many_args(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2, i64 {{.*}}%3, i64 {{.*}}%4, i64 {{.*}}%5, ptr {{.*}}%c)
// regcall-LABEL: define{{.*}} i64 @many_args(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2, i64 {{.*}}%3, i64 {{.*}}%4, i64 {{.*}}%5, i64 {{.*}}%6, i64 {{.*}}%7, i64 {{.*}}%8)
// elastic-LABEL: define{{.*}} i64 @many_args(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2, i64 {{.*}}%3, i64 {{.*}}%4, i64 {{.*}}%5, i64 {{.*}}%6, i64 {{.*}}%7, i64 {{.*}}%8)
// wide-LABEL: define{{.*}} i64 @many_args(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2, i64 {{.*}}%3, i64 {{.*}}%4, i64 {{.*}}%5, i64 {{.*}}%6, i64 {{.*}}%7, i64 {{.*}}%8)
#[no_mangle]
#[inline(never)]
pub fn many_args(a: Three64s, b: Three64s, c: Three64s) -> u64 {
    c.c
}

// `regs32`: 32-byte aggregates in four registers.
// lean-LABEL: define{{.*}} void @pass_four64s(ptr {{.*}}sret([32 x i8]){{.*}}, ptr {{.*}}%x)
// wide-LABEL: define{{.*}} [4 x i64] @pass_four64s(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2, i64 {{.*}}%3)
#[no_mangle]
#[inline(never)]
pub fn pass_four64s(x: Four64s) -> Four64s {
    x
}

// `ret64`: 40-byte aggregates are returned in five registers (but still passed by reference).
// lean-LABEL: define{{.*}} void @pass_five64s(ptr {{.*}}sret([40 x i8]){{.*}}, ptr {{.*}}%x)
// elastic-LABEL: define{{.*}} void @pass_five64s(ptr {{.*}}sret([40 x i8]){{.*}}, ptr {{.*}}%x)
// wide-LABEL: define{{.*}} [5 x i64] @pass_five64s(ptr {{.*}}%x)
#[no_mangle]
#[inline(never)]
pub fn pass_five64s(x: Five64s) -> Five64s {
    x
}

// `hva`: aggregates of 128-bit vectors use one vector register per element.
// CHECK-LABEL: define{{.*}} [4 x <2 x i64>] @spread4(<2 x i64> {{.*}}%v)
#[no_mangle]
#[inline(never)]
pub fn spread4(v: I64x2) -> [I64x2; 4] {
    [v, v, v, v]
}

// The C convention has 8 vector argument registers, so after `c` and `a` the second aggregate no
// longer fits and is passed by reference.
// lean-LABEL: define{{.*}} <2 x i64> @mix9(<2 x i64> {{.*}}%c, <2 x i64> {{.*}}%0, <2 x i64> {{.*}}%1, <2 x i64> {{.*}}%2, <2 x i64> {{.*}}%3, ptr {{.*}}%b)
// elastic-LABEL: define{{.*}} <2 x i64> @mix9(<2 x i64> {{.*}}%c, <2 x i64> {{.*}}%0, <2 x i64> {{.*}}%1, <2 x i64> {{.*}}%2, <2 x i64> {{.*}}%3, <2 x i64> {{.*}}%4, <2 x i64> {{.*}}%5, <2 x i64> {{.*}}%6, <2 x i64> {{.*}}%7)
#[no_mangle]
#[inline(never)]
pub fn mix9(c: I64x2, a: [I64x2; 4], b: [I64x2; 4]) -> I64x2 {
    c
}

// The C convention can return at most four vectors.
// lean-LABEL: define{{.*}} void @spread5(ptr {{.*}}sret([80 x i8]){{.*}}, <2 x i64> {{.*}}%v)
// elastic-LABEL: define{{.*}} [5 x <2 x i64>] @spread5(<2 x i64> {{.*}}%v)
#[no_mangle]
#[inline(never)]
pub fn spread5(v: I64x2) -> [I64x2; 5] {
    [v, v, v, v, v]
}
