mod cursor;
mod daily_notes;
mod discover;
mod ssh_probe;
mod transcript_sync;

pub use cursor::is_cursor_remote_ssh_hook_session;
pub use daily_notes::{get_daily, list_daily, upsert_daily_note, UpsertDailyNoteBody};
pub use discover::{
    resolve_antigravity_brain_dir, resolve_claude_projects_dir, resolve_codex_sessions_dir,
    resolve_cursor_projects_dir, resolve_cursor_user_dir,
};
pub use transcript_sync::{
    run_sync_local_transcripts, run_sync_local_transcripts_with_ssh_bin,
    spawn_bg_transcript_ingest, sync_local_transcripts, SyncLocalTranscriptsBody,
};
