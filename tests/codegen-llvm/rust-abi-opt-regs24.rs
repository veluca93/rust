// ignore-tidy-file-linelength
//@ add-minicore
//@ revisions: x86_64 aarch64
//@ compile-flags: -Copt-level=0 -Zrust-abi-opt=regs24
//@[x86_64] compile-flags: --target x86_64-unknown-linux-gnu
//@[x86_64] needs-llvm-components: x86
//@[aarch64] compile-flags: --target aarch64-unknown-linux-gnu
//@[aarch64] needs-llvm-components: aarch64

// Tests that `-Zrust-abi-opt=regs24` passes and returns `extern "Rust"` aggregates of up to 24
// bytes in three registers, as long as enough argument registers remain.

#![feature(no_core, lang_items)]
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

pub struct TwoF64OneU64 {
    x: f64,
    y: f64,
    z: u64,
}

pub struct ThreeF64 {
    x: f64,
    y: f64,
    z: f64,
}

pub struct Four64s {
    a: u64,
    b: u64,
    c: u64,
    d: u64,
}

// CHECK-LABEL: define{{.*}} [3 x i64] @pass_three64s(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2)
#[no_mangle]
#[inline(never)]
pub fn pass_three64s(x: Three64s) -> Three64s {
    x
}

// x86_64-LABEL: define{{.*}} { double, double, i64 } @pass_mixed(double {{.*}}%0, double {{.*}}%1, i64 {{.*}}%2)
// aarch64-LABEL: define{{.*}} [3 x i64] @pass_mixed(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2)
#[no_mangle]
#[inline(never)]
pub fn pass_mixed(x: TwoF64OneU64) -> TwoF64OneU64 {
    x
}

// x86_64 has only two SSE return registers, so the third eightbyte is returned in a GPR.
// x86_64-LABEL: define{{.*}} { double, double, i64 } @pass_three_f64(double {{.*}}%0, double {{.*}}%1, double {{.*}}%2)
// aarch64-LABEL: define{{.*}} [3 x double] @pass_three_f64([3 x double] {{.*}}%0)
#[no_mangle]
#[inline(never)]
pub fn pass_three_f64(x: ThreeF64) -> ThreeF64 {
    x
}

// Aggregates larger than 24 bytes stay in memory.
// CHECK-LABEL: define{{.*}} void @pass_four64s(ptr {{.*}}sret([32 x i8]) align 8 {{.*}}%_0, ptr {{.*}}align 8 {{.*}}%x)
#[no_mangle]
#[inline(never)]
pub fn pass_four64s(x: Four64s) -> Four64s {
    x
}

// Once the integer argument registers run out (6 on x86_64, 8 on aarch64), aggregates are passed
// by reference rather than split between registers and the stack.
// CHECK-LABEL: define{{.*}} i64 @many_args(i64 {{.*}}%0, i64 {{.*}}%1, i64 {{.*}}%2, i64 {{.*}}%3, i64 {{.*}}%4, i64 {{.*}}%5, ptr {{.*}}align 8 {{.*}}%c)
#[no_mangle]
#[inline(never)]
pub fn many_args(a: Three64s, b: Three64s, c: Three64s) -> u64 {
    c.c
}

// `ScalarPair`s that need three return registers are returned directly.
// CHECK-LABEL: define{{.*}} { i64, i128 } @ret_u64_u128(i64 {{.*}}%a, i128 {{.*}}%b)
#[no_mangle]
#[inline(never)]
pub fn ret_u64_u128(a: u64, b: u128) -> (u64, u128) {
    (a, b)
}
