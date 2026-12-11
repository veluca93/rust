//@ add-minicore
//@ revisions: x86_64 aarch64
//@ compile-flags: -Copt-level=0 -Zrust-abi-opt=agg16
//@[x86_64] compile-flags: --target x86_64-unknown-linux-gnu
//@[x86_64] needs-llvm-components: x86
//@[aarch64] compile-flags: --target aarch64-unknown-linux-gnu
//@[aarch64] needs-llvm-components: aarch64

// Tests that under `-Zrust-abi-opt`, multi-register casts of `extern "Rust"` arguments are passed
// to LLVM as one scalar parameter per register, at definitions and at call sites, while return
// values and other ABIs keep their aggregate types.

#![feature(no_core, lang_items, rust_cold_cc)]
#![crate_type = "lib"]
#![no_std]
#![no_core]

extern crate minicore;
use minicore::*;

pub struct Three32s {
    a: u32,
    b: u32,
    c: u32,
}

// CHECK-LABEL: define{{.*}} { i64, i32 } @pass_three32s(i64 {{.*}}%0, i32 {{.*}}%1)
#[no_mangle]
#[inline(never)]
pub fn pass_three32s(x: Three32s) -> Three32s {
    // CHECK: %x = alloca [12 x i8], align 4
    // CHECK: store i64 %0, ptr %x, align 4
    // CHECK-NEXT: [[X_8:%.+]] = getelementptr inbounds i8, ptr %x, i64 8
    // CHECK-NEXT: store i32 %1, ptr [[X_8]], align 4
    x
}

// CHECK-LABEL: @call_three32s
#[no_mangle]
pub fn call_three32s(x: Three32s) -> Three32s {
    // CHECK: [[A:%.+]] = load i64, ptr %x, align 4
    // CHECK-NEXT: [[X_8:%.+]] = getelementptr inbounds i8, ptr %x, i64 8
    // CHECK-NEXT: [[B:%.+]] = load i32, ptr [[X_8]], align 4
    // CHECK-NEXT: call { i64, i32 } @pass_three32s(i64 {{.*}}[[A]], i32 {{.*}}[[B]])
    pass_three32s(x)
}

// `extern "rust-cold"` uses the same register classification, but keeps the aggregate type.
// CHECK-LABEL: define{{.*}} preserve_mostcc { i64, i32 } @cold_three32s({ i64, i32 } {{.*}}%0)
#[no_mangle]
#[inline(never)]
pub extern "rust-cold" fn cold_three32s(x: Three32s) -> Three32s {
    x
}

// x86_64-LABEL: define{{.*}} i32 @c_three32s({ i64, i32 } {{.*}}%0)
// aarch64-LABEL: define{{.*}} i32 @c_three32s([2 x i64] {{.*}}%0)
#[no_mangle]
#[inline(never)]
pub extern "C" fn c_three32s(x: Three32s) -> u32 {
    x.a
}
