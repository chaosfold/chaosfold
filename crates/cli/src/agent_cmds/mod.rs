mod daemon_client;
mod compact;
mod daily;
mod learning_reflect;
mod memory;
mod todo_timeline;
mod ws;

#[cfg(test)]
mod tests;

pub(crate) use daemon_client::{
    encode_uri_path_segment, print_stderr_line, print_stdout_line, try_print_stdout_line,
};
pub use daemon_client::{
    call_daemon_json, merge_json_reader, open_cli_store, parse_todo_priority, read_text_arg,
    resolve_cli_session_id, resolve_cli_session_id_with, resolve_cli_space, uds_client_for_space,
    write_line_safe, DaemonCallHeaders,
};
pub use compact::{compact_locate_value, compact_navigate_value, compact_ws_status_value};
pub use daily::{run_daily_action, DailyAction};
pub use learning_reflect::{
    run_learning_action, run_reflect_action, LearningAction, ReflectAction,
};
pub use memory::{run_memory_action, MemoryAction, MemoryUpsertArgs};
pub use todo_timeline::{
    run_session_action, run_timeline_action, run_todo_action, SessionAction, TimelineAction,
    TodoAction,
};
pub use ws::{run_ws_action, WsAction, WsCreateArgs, WsUpdateArgs};
