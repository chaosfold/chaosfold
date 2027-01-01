//! Todo DTOs and domain-specific outcome types (`Step A2`).

use kernel_core::models::{Todo, TodoAttachment};
use serde::Deserialize;

#[derive(Clone, Default, Deserialize)]
pub struct TodoManageBody {
    pub action: String, // list | get | create | update | delete
    pub id: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<i32>,
    pub workstream_id: Option<String>,
    #[serde(default)]
    pub clear_workstream: bool,
    pub source: Option<String>,
    pub blocker_reason: Option<String>,
    pub due_at: Option<String>,
    pub tags: Option<Vec<String>>,
    pub attachments: Option<Vec<TodoAttachment>>,
    pub scope: Option<String>,
    pub expected_revision: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TodoWriteResult {
    pub id: String,
    pub workstream_id: Option<String>,
    pub reopened_workstream_id: Option<String>,
    pub todo: Option<Todo>,
    pub committed_attachments: Vec<TodoAttachment>,
}

#[derive(Debug, Clone)]
pub struct TodoDeleteResult {
    pub id: String,
    pub workstream_id: Option<String>,
    pub deleted: bool,
}
