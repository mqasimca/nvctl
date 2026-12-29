//! Regenerate from nvctl-cuda with the command in README.md.
#![no_std]
#![feature(abi_ptx, stdarch_nvptx, core_intrinsics)]
#![allow(internal_features)]

mod layout;
use core::arch::nvptx::{_block_dim_x, _block_idx_x, _thread_idx_x};
use layout::{ITERATIONS, PLANES};

unsafe fn index() -> usize {
    (_block_idx_x() * _block_dim_x() + _thread_idx_x()) as usize
}

// Eight independent chains per thread let the scheduler overlap FP32 FMAs.
// Adjacent lanes access adjacent values in each of the eight planes.
#[no_mangle]
pub unsafe extern "ptx-kernel" fn compute(data: *mut f32) {
    let stride = (_block_dim_x() * core::arch::nvptx::_grid_dim_x()) as usize;
    let slot = data.add(index());
    let mut x = [0.0f32; PLANES];
    for i in 0..PLANES {
        x[i] = *slot.add(i * stride);
    }
    // For inputs in [-1.999, 1.999], x² - 1.999 stays in that interval.
    // Different seeds keep the lanes active without overflow or saturation.
    for _ in 0..ITERATIONS {
        for v in &mut x {
            *v = core::intrinsics::fma(*v, *v, -1.999);
        }
    }
    for i in 0..PLANES {
        *slot.add(i * stride) = x[i];
    }
}

#[no_mangle]
pub unsafe extern "ptx-kernel" fn memory(data: *mut u32) {
    let slot = data.add(index());
    *slot ^= 0xa5a5a5a5;
}
