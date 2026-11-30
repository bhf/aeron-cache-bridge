//! Aeron Cache Bridge — library crate wiring the modules together.
//!
//! See `docs/DESIGN.md` for the architecture. The binary entry point is in `main.rs`.

pub mod api;
pub mod bridge;
pub mod config;
pub mod endpoint;
pub mod telemetry;
