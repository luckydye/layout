//! WebGPU implementation of the layout solver and the renderer.
//! Resolved geometry lives in one storage buffer that all three share.

pub mod arena;
pub mod solver;
pub mod renderer;
