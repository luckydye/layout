//! WebGPU implementation of the layout solver, the renderer and hit testing.
//! Resolved geometry lives in one storage buffer that all three share.

pub mod arena;
pub mod solver;
pub mod renderer;
