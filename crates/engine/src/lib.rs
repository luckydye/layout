//! Constraint layout engine. No rendering, windowing or GPU dependency.
//!
//! `document` (what elements are) -> `lower` (where they belong, as `constraint`s)
//! -> `problem` (linear rows) -> `plan` (parallel schedule) -> `cpu` or the GPU crate.

pub mod constraint;
pub mod cpu;
pub mod document;
pub mod estimate;
pub mod lower;
pub mod order;
pub mod parts;
pub mod plan;
pub mod problem;
pub mod render_graph;
pub mod scenes;
pub mod shared;
pub mod variables;
