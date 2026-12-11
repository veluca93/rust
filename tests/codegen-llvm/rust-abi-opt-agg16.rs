//@ add-minicore
//@ revisions: x86_64 aarch64
//@ compile-flags: -Copt-level=0 -Zrust-abi-opt=agg16
//@[x86_64] compile-flags: --target x86_64-unknown-linux-gnu
//@[x86_64] needs-llvm-components: x86
//@[aarch64] compile-flags: --target aarch64-unknown-linux-gnu
//@[aarch64] needs-llvm-components: aarch64

// Tests that `-Zrust-abi-opt=agg16` passes and returns 9..=16 byte aggregates of the
// `extern "Rust"` ABI in registers, and leaves other aggregates and other ABIs alone.

#![feature(no_core, lang_items)]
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

pub enum WideOrNarrow {
    Wide(u64),
    Narrow(u32),
}

pub struct Bytes16 {
    b: [u8; 16],
}

pub struct Three64s {
    a: u64,
    b: u64,
    c: u64,
}

// The cast type covers exactly the 12 bytes of the value, and the arguments and the return value
// are moved without scratch allocas.
// CHECK-LABEL: define{{.*}} { i64, i32 } @pass_three32s({ i64, i32 } %0)
#[no_mangle]
#[inline(never)]
pub fn pass_three32s(x: Three32s) -> Three32s {
    // CHECK: %_0 = alloca [12 x i8], align 4
    // CHECK-NEXT: %x = alloca [12 x i8], align 4
    // CHECK-NOT: alloca
    // CHECK: [[A:%.+]] = extractvalue { i64, i32 } %0, 0
    // CHECK-NEXT: store i64 [[A]], ptr %x, align 4
    // CHECK-NEXT: [[B:%.+]] = extractvalue { i64, i32 } %0, 1
    // CHECK-NEXT: [[X_8:%.+]] = getelementptr inbounds i8, ptr %x, i64 8
    // CHECK-NEXT: store i32 [[B]], ptr [[X_8]], align 4
    // CHECK: [[C:%.+]] = load i64, ptr %_0, align 4
    // CHECK-NEXT: [[RET0:%.+]] = insertvalue { i64, i32 } poison, i64 [[C]], 0
    // CHECK-NEXT: [[RET_8:%.+]] = getelementptr inbounds i8, ptr %_0, i64 8
    // CHECK-NEXT: [[D:%.+]] = load i32, ptr [[RET_8]], align 4
    // CHECK-NEXT: [[RET1:%.+]] = insertvalue { i64, i32 } [[RET0]], i32 [[D]], 1
    // CHECK-NEXT: ret { i64, i32 } [[RET1]]
    x
}

// CHECK-LABEL: define{{.*}} [2 x i64] @pass_enum([2 x i64] %0)
#[no_mangle]
#[inline(never)]
pub fn pass_enum(x: WideOrNarrow) -> WideOrNarrow {
    x
}

// x86_64 classifies each eightbyte; aarch64 uses a homogeneous float aggregate.
// x86_64-LABEL: define{{.*}} { double, float } @pass_f32x3({ double, float } %0)
// aarch64-LABEL: define{{.*}} [3 x float] @pass_f32x3([3 x float] %0)
#[no_mangle]
#[inline(never)]
pub fn pass_f32x3(x: [f32; 3]) -> [f32; 3] {
    x
}

// Aggregates with alignment below 4 stay in memory.
// CHECK-LABEL: define{{.*}} void @pass_bytes16(ptr {{.*}}sret([16 x i8]) align 1 {{.*}}%_0, ptr {{.*}}align 1 {{.*}}%x)
#[no_mangle]
#[inline(never)]
pub fn pass_bytes16(x: Bytes16) -> Bytes16 {
    x
}

// Aggregates larger than 16 bytes stay in memory.
// CHECK-LABEL: define{{.*}} void @pass_three64s(ptr {{.*}}sret([24 x i8]) align 8 {{.*}}%_0, ptr {{.*}}align 8 {{.*}}%x)
#[no_mangle]
#[inline(never)]
pub fn pass_three64s(x: Three64s) -> Three64s {
    x
}

// Other ABIs are unaffected.
// x86_64-LABEL: define{{.*}} i32 @c_three32s({ i64, i32 } %0)
// aarch64-LABEL: define{{.*}} i32 @c_three32s([2 x i64] %0)
#[no_mangle]
#[inline(never)]
pub extern "C" fn c_three32s(x: Three32s) -> u32 {
    x.a
}

// CHECK-LABEL: define{{.*}} { i64, i32 } @call_three32s({ i64, i32 } %0)
#[no_mangle]
pub fn call_three32s(x: Three32s) -> Three32s {
    // CHECK: [[RET:%.+]] = call { i64, i32 } @pass_three32s({ i64, i32 } {{%.+}})
    pass_three32s(x)
}
