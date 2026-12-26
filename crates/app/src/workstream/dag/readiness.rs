//! Leaf workstream DAG readiness derivation and normalized loading (breaks old dag <-> queries cycle).

use kernel_core::models::{is_closed_workstream_status, Workstream};
use kernel_core::scope::ScopeFilter;
use kernel_store::Store;
use std::collections::HashMap;

pub fn derive_readiness(
    ws: &Workstream,
    by_id: &HashMap<&str, &Workstream>,
) -> (&'static str, Vec<String>, bool) {
    let waiting_on: Vec<String> = ws
        .depends_on
        .iter()
        .filter(|dep_id| {
            !by_id
                .get(dep_id.as_str())
                .is_some_and(|dep| is_closed_workstream_status(&dep.status))
        })
        .cloned()
        .collect();
    if is_closed_workstream_status(&ws.status) {
        return ("done", Vec::new(), false);
    }
    if ws.status == "planned" {
        let ready = waiting_on.is_empty() && ws.blockers.is_empty();
        return (if ready { "ready" } else { "waiting" }, waiting_on, false);
    }
    let incomplete = !waiting_on.is_empty();
    ("running", waiting_on, incomplete)
}

pub(super) fn load_normalized_workstreams(store: &Store) -> Vec<Workstream> {
    let mut all_ws = store
        .list_workstreams(None, &ScopeFilter::All)
        .unwrap_or_default();
    let aliases = store.list_workstream_id_aliases().unwrap_or_default();
    kernel_store::workstream_dag::normalize_workstreams_dag_projection_with_aliases(
        &mut all_ws,
        &aliases,
    );
    all_ws
}
