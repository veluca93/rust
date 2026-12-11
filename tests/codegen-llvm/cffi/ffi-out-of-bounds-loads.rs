//@ add-minicore
//@ revisions: linux apple
//@ compile-flags: -Copt-level=0 -Cno-prepopulate-passes -Zlint-llvm-ir

//@[linux] compile-flags: --target x86_64-unknown-linux-gnu
//@[linux] needs-llvm-components: x86
//@[apple] compile-flags: --target x86_64-apple-darwin
//@[apple] needs-llvm-components: x86

// Regression test for #29988

#![feature(no_core, lang_items)]
#![crate_type = "lib"]
#![no_std]
#![no_core]

extern crate minicore;
use minicore::*;

#[repr(C)]
struct S {
    f1: i32,
    f2: i32,
    f3: i32,
}

extern "C" {
    fn foo(s: S);
}

// CHECK-LABEL: @test
#[no_mangle]
pub fn test() {
    let s = S { f1: 1, f2: 2, f3: 3 };
    unsafe {
        // CHECK: [[ALLOCA:%.+]] = alloca [16 x i8], align 8
        // CHECK: [[LOAD0:%.+]] = load i64, ptr [[ALLOCA]], align 8
        // CHECK: [[STRUCT0:%.+]] = insertvalue { i64, i32 } poison, i64 [[LOAD0]], 0
        // CHECK: [[GEP:%.+]] = getelementptr inbounds i8, ptr [[ALLOCA]], i64 8
        // CHECK: [[LOAD1:%.+]] = load i32, ptr [[GEP]], align 8
        // CHECK: [[STRUCT1:%.+]] = insertvalue { i64, i32 } [[STRUCT0]], i32 [[LOAD1]], 1
        // CHECK: call void @foo({ i64, i32 } [[STRUCT1]])
        foo(s);
    }
}
