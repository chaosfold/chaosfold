use crate::compression::tcp_gzip_middleware;
use crate::daily_handlers;
use crate::handlers;
use crate::security::tcp_security_middleware;
use crate::state::AppState;
use crate::ui;
use axum::middleware;
use axum::routing::{delete, get, post};
use axum::Router;

pub fn build_router(state: AppState, enforce_tcp_security: bool) -> Router {
    let router = Router::new()
        .route("/healthz", get(handlers::healthz))
        .route(
            "/auth/exchange",
            get(handlers::auth_exchange).post(handlers::auth_exchange_post),
        )
        .route("/api/v1/auth/pair", post(handlers::create_auth_pair_code))
        .route("/api/v1/status", get(handlers::status))
        .route("/api/v1/spaces", get(handlers::list_spaces))
        .route("/api/v1/namespaces", get(handlers::list_spaces))
        .route("/api/v1/scopes", get(handlers::list_scopes))
        .route("/api/v1/scopes/merge", post(handlers::merge_scope))
        .route("/api/v1/history/{entity_id}", get(handlers::entity_history))
        .route("/api/v1/doctor", post(handlers::run_doctor))
        .route("/api/v1/vault/export", post(handlers::vault_export))
        .route("/api/v1/vault/import", post(handlers::vault_import))
        .route("/api/v1/sync/status", get(handlers::sync_status))
        .route("/api/v1/sync/now", post(handlers::sync_now))
        .route("/api/v1/sync/compact", post(handlers::sync_compact))
        .route("/api/v1/cache/status", get(handlers::cache_status))
        .route("/api/v1/cache/pin", post(handlers::cache_pin))
        .route("/api/v1/cache/prune", post(handlers::cache_prune))
        .route("/api/v1/data-plane/status", get(handlers::data_plane_status))
        .route("/api/v1/data-plane/sync", post(handlers::data_plane_sync))
        .route("/api/v1/activity", get(handlers::list_activity))
        .route("/api/v1/daily", get(daily_handlers::list_daily))
        .route(
            "/api/v1/daily/{date}",
            get(daily_handlers::get_daily).put(daily_handlers::upsert_daily_note),
        )
        .route("/api/v1/events", get(handlers::sse_events))
        .route("/api/v1/sessions", get(handlers::list_sessions))
        .route("/api/v1/sessions/register", post(handlers::register_session))
        .route("/api/v1/sessions/ack", post(handlers::ack_session))
        .route("/api/v1/sessions/{id}", delete(handlers::delete_session))
        .route("/api/v1/graph/overview", get(handlers::graph_overview))
        .route("/api/v1/memories/navigate", post(handlers::memory_navigate))
        .route("/api/v1/memories/locate", post(handlers::memory_locate))
        .route("/api/v1/memories/feedback", post(handlers::memory_feedback))
        .route("/api/v1/memories/orphans", get(handlers::list_memory_orphans))
        .route("/api/v1/memories/rebalance", post(handlers::memory_rebalance))
        .route("/api/v1/traces", get(handlers::list_traces))
        .route(
            "/api/v1/reflections",
            get(handlers::list_reflections).post(handlers::create_reflection),
        )
        .route("/api/v1/reflections/scan", post(handlers::scan_reflections))
        .route("/api/v1/reflections/manage", post(handlers::reflection_manage))
        .route("/api/v1/reflections/{id}/apply", post(handlers::apply_reflection))
        .route("/api/v1/reflections/{id}/reject", post(handlers::reject_reflection))
        .route(
            "/api/v1/memories/{id_or_key}",
            get(handlers::memory_get).put(handlers::memory_upsert),
        )
        .route(
            "/api/v1/learnings",
            get(handlers::list_learnings).post(handlers::create_learning),
        )
        .route("/api/v1/learnings/{id}", get(handlers::get_learning))
        .route(
            "/api/v1/learnings/archive-batch",
            post(handlers::archive_learnings_batch),
        )
        .route(
            "/api/v1/learnings/{id}/status",
            post(handlers::update_learning_status),
        )
        .route("/api/v1/workstreams", get(handlers::list_workstreams))
        .route(
            "/api/v1/workstreams/manage",
            post(handlers::workstream_manage),
        )
        .route(
            "/api/v1/workstreams/{id_or_slug}",
            get(handlers::get_workstream_detail),
        )
        .route(
            "/api/v1/workstreams/{id_or_slug}/dag",
            get(handlers::get_workstream_dag),
        )
        .route(
            "/api/v1/workstreams/{id_or_slug}/refs",
            get(handlers::list_workstream_refs),
        )
        .route(
            "/api/v1/workstreams/{id_or_slug}/refs/{ref_id}",
            get(handlers::get_workstream_ref),
        )
        .route("/api/v1/todos", get(handlers::list_todos))
        .route("/api/v1/todos/manage", post(handlers::todo_manage))
        .route(
            "/api/v1/todos/images",
            post(handlers::upload_todo_image)
                .layer(axum::extract::DefaultBodyLimit::max(16 * 1024 * 1024)),
        )
        .route(
            "/api/v1/todos/images/{blob_file}",
            get(handlers::get_todo_image),
        )
        .route(
            "/api/v1/timeline",
            get(handlers::list_timeline).post(handlers::create_timeline),
        )
        .route("/api/v1/assets", get(handlers::list_assets))
        .route("/api/v1/assets/tree", get(handlers::asset_tree))
        .route("/api/v1/assets/classify", post(handlers::asset_classify))
        .route("/api/v1/assets/candidates", get(handlers::list_asset_candidates))
        .route(
            "/api/v1/assets/candidates/dismiss",
            post(handlers::dismiss_asset_candidate),
        )
        .route("/api/v1/assets/register", post(handlers::asset_register))
        .route("/api/v1/assets/manage", post(handlers::asset_manage))
        .route("/api/v1/skills/manage", post(crate::skill_handlers::skill_manage))
        .route("/api/v1/data/manage", post(crate::data_handlers::data_manage))
        .route("/api/v1/views/manage", post(crate::view_handlers::view_manage))
        .route("/api/v1/views/run", get(crate::view_handlers::run_view_query))
        .route("/api/v1/views/{id}/run", get(crate::view_handlers::run_view_by_id))
        .route("/api/v1/assets/{id}/content", get(handlers::asset_content))
        .route("/api/v1/assets/{id}/objects", get(handlers::asset_objects))
        .route("/api/v1/tables", get(handlers::list_tables))
        .route("/api/v1/query/catalog", get(handlers::query_catalog))
        .route("/api/v1/query", post(handlers::query_or_recipe))
        .route("/api/v1/evals", get(handlers::list_evals))
        .route("/api/v1/evals/manage", post(handlers::eval_manage))
        .route("/api/v1/evals/{case_id}", get(handlers::get_eval_case))
        .route("/api/v1/transcripts", get(handlers::list_transcripts))
        .route("/api/v1/transcripts/ingest", post(handlers::ingest_transcript))
        .route(
            "/api/v1/transcripts/sync-local",
            post(daily_handlers::sync_local_transcripts),
        )
        .route("/api/v1/transcripts/search", post(handlers::search_transcripts))
        .route(
            "/api/v1/transcripts/{session_id}",
            get(handlers::get_transcript_session).delete(handlers::purge_transcript),
        )
        .route("/api/v1/dream/status", get(handlers::get_dream_status))
        .route("/api/v1/dream/manage", post(handlers::dream_manage))
        .route("/api/v1/hooks", post(handlers::handle_hook))
        .fallback(get(ui::serve_ui));

    let router = if enforce_tcp_security {
        router
            .with_state(state.clone())
            .layer(middleware::from_fn(tcp_gzip_middleware))
            .layer(middleware::from_fn_with_state(
                state,
                tcp_security_middleware,
            ))
    } else {
        router
            .route("/api/v1/admin/export", post(handlers::admin_export))
            .with_state(state)
    };
    router
}
