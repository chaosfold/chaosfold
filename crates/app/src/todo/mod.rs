//! Todo application domain (`L1-application`, `Step A2`).

pub mod dto;
pub mod mutation;

pub use dto::{TodoDeleteResult, TodoManageBody, TodoWriteResult};
pub use mutation::{delete_todo, upsert_todo};
