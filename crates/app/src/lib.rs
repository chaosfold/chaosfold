//! HTTP-free application service layer (`L1-application`, `Wave 2D` / `Step A2`).
//!
//! Coordinates domain use cases over `kernel-core`, `kernel-store`, and `kernel-data`
//! without importing any HTTP transport (`axum`), remote object client (`opendal`),
//! SQLite driver (`rusqlite`), or encryption primitives.

pub mod common;
pub mod dataset;
pub mod eval;
pub mod knowledge;
pub mod recipe;
pub mod todo;
pub mod workstream;
