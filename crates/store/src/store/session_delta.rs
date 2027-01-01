use super::row_mappers::*;
use super::sessions::collect_target_session_ids;
use super::*;

impl Store {
    /// Initialize or refresh the session's Graph Delta watermark and prompt timestamp (e.g. on `SessionStart`).
    pub fn init_session_graph_watermark(&self, session_id: &str, now_iso: &str) -> Result<()> {
        self.with_writer((session_id, now_iso), |shared, ws, (session_id, now_iso)| {
            super::commit::ensure_projection_clean(ws)?;
            shared.ensure_reads_clean()?;
            let mut st = load_session_graph_state(&ws.conn, session_id)?.unwrap_or_default();
            st.last_watermark_at = now_iso.to_string();
            st.last_prompt_at = now_iso.to_string();
            save_session_graph_state(&ws.conn, session_id, &st)
        })
    }

    /// Record memories and routers inspected by the session (`chaosfold navigate`, `chaosfold locate`, `chaosfold memory get`)
    /// so subsequent mid-session hooks can detect external revision drift and router child additions.
    pub fn record_session_graph_reads(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        read_keys: &[String],
        router_keys: &[String],
    ) -> Result<()> {
        if read_keys.is_empty() && router_keys.is_empty() {
            return Ok(());
        }
        self.with_writer(
            (session_id, cwd, read_keys, router_keys),
            |shared, ws, (session_id, cwd, read_keys, router_keys)| {
                super::commit::ensure_projection_clean(ws)?;
                shared.ensure_reads_clean()?;
                let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
                if sids.is_empty() {
                    return Ok(());
                }
                let g = shared.try_graph_with_writer_locked(ws)?;
                for sid in sids {
                    let mut st = load_session_graph_state(&ws.conn, &sid)?.unwrap_or_default();
                    for k in read_keys {
                        if let Some(node) = g.nodes_by_key.get(k) {
                            st.read_revisions
                                .insert(node.key.clone(), node.revision.clone());
                        }
                    }
                    for rk in router_keys {
                        if let Some(rnode) = g.nodes_by_key.get(rk) {
                            if MemoryGraph::is_router_node(rnode) {
                                st.visited_routers
                                    .insert(rnode.key.clone(), active_router_children(&g, rnode));
                            }
                        }
                    }
                    save_session_graph_state(&ws.conn, &sid, &st)?;
                }
                Ok(())
            },
        )
    }

    /// Record a memory written by the current session so its own writes never echo back as external Graph Deltas.
    pub fn record_session_graph_self_write(
        &self,
        session_id: Option<&str>,
        cwd: Option<&str>,
        written_key: &str,
    ) -> Result<()> {
        self.with_writer(
            (session_id, cwd, written_key),
            |shared, ws, (session_id, cwd, written_key)| {
                super::commit::ensure_projection_clean(ws)?;
                shared.ensure_reads_clean()?;
                let sids = collect_target_session_ids(&ws.conn, session_id, cwd)?;
                if sids.is_empty() {
                    return Ok(());
                }
                let g = shared.try_graph_with_writer_locked(ws)?;
                let Some(node) = g.nodes_by_key.get(written_key) else {
                    return Ok(());
                };
                for sid in sids {
                    let mut st = load_session_graph_state(&ws.conn, &sid)?.unwrap_or_default();
                    st.self_revisions
                        .insert(node.key.clone(), node.revision.clone());
                    st.read_revisions
                        .insert(node.key.clone(), node.revision.clone());
                    if st.visited_routers.contains_key(&node.key) {
                        st.visited_routers
                            .insert(node.key.clone(), active_router_children(&g, node));
                    }
                    for pnode in node
                        .reverse_load_next
                        .iter()
                        .filter_map(|pk| g.nodes_by_key.get(pk))
                    {
                        if st.visited_routers.contains_key(&pnode.key) {
                            st.visited_routers
                                .insert(pnode.key.clone(), active_router_children(&g, pnode));
                        }
                    }
                    save_session_graph_state(&ws.conn, &sid, &st)?;
                }
                Ok(())
            },
        )
    }

    /// Evaluate zero-noise mid-session Graph Delta triggers (Revision Drift, Visited Router Child Addition,
    /// and >=1h Long-Gap Resume) and atomically advance session watermarks so each delta fires at most once.
    pub fn take_session_graph_delta_nudge(
        &self,
        session_id: &str,
        scope_filter: &ScopeFilter,
        now_utc: chrono::DateTime<chrono::Utc>,
    ) -> Result<Option<String>> {
        let now_iso = now_utc.to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        self.with_writer(
            (session_id, scope_filter, now_utc, now_iso),
            |shared, ws, (session_id, scope_filter, now_utc, now_iso)| {
                super::commit::ensure_projection_clean(ws)?;
                shared.ensure_reads_clean()?;
                let Some(mut st) = load_session_graph_state(&ws.conn, session_id)? else {
                    let init = SessionGraphState {
                        last_watermark_at: now_iso.clone(),
                        last_prompt_at: now_iso,
                        ..Default::default()
                    };
                    save_session_graph_state(&ws.conn, session_id, &init)?;
                    return Ok(None);
                };

                let g = shared.try_graph_with_writer_locked(ws)?;
                let mut mentioned_keys: BTreeSet<String> = BTreeSet::new();
                let mut lines: Vec<String> = Vec::new();

                if let Some(line) =
                    collect_revision_drift_delta(&g, &mut st, scope_filter, &mut mentioned_keys)
                {
                    lines.push(line);
                }
                lines.extend(collect_router_children_delta(
                    &g,
                    &mut st,
                    scope_filter,
                    &mut mentioned_keys,
                ));
                if let Some(line) = collect_idle_resume_delta(
                    &g,
                    &mut st,
                    scope_filter,
                    now_utc,
                    &now_iso,
                    &mentioned_keys,
                ) {
                    lines.push(line);
                }

                st.last_prompt_at = now_iso.clone();
                if !lines.is_empty() {
                    st.last_watermark_at = now_iso;
                }
                save_session_graph_state(&ws.conn, session_id, &st)?;

                if lines.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(format!("[{} Graph Delta]\n{}", APP_NAME, lines.join("\n"))))
                }
            },
        )
    }
}

fn collect_revision_drift_delta(
    g: &MemoryGraph,
    st: &mut SessionGraphState,
    scope_filter: &ScopeFilter,
    mentioned_keys: &mut BTreeSet<String>,
) -> Option<String> {
    let mut drifted_nodes: Vec<&GraphNodeSummary> = Vec::new();
    let mut rev_updates: Vec<(String, String)> = Vec::new();
    for (k, seen_rev, node) in st
        .read_revisions
        .iter()
        .filter_map(|(k, seen_rev)| g.nodes_by_key.get(k).map(|node| (k, seen_rev, node)))
    {
        if scope_filter.matches(&node.scope_id)
            && node.revision != *seen_rev
            && st.self_revisions.get(k) != Some(&node.revision)
        {
            drifted_nodes.push(node);
            rev_updates.push((node.key.clone(), node.revision.clone()));
        }
    }
    for (k, new_rev) in rev_updates {
        st.read_revisions.insert(k, new_rev);
    }
    if drifted_nodes.is_empty() {
        return None;
    }
    drifted_nodes.sort_by(|a, b| {
        let inv_a = !a.superseded_by.is_empty() || a.status != "active";
        let inv_b = !b.superseded_by.is_empty() || b.status != "active";
        inv_b
            .cmp(&inv_a)
            .then_with(|| b.activation_score.total_cmp(&a.activation_score))
            .then_with(|| a.key.cmp(&b.key))
    });
    let mut briefs = Vec::with_capacity(drifted_nodes.len());
    for n in &drifted_nodes {
        mentioned_keys.insert(n.key.clone());
        briefs.push(format_delta_node_brief(n));
    }
    Some(format!(
        "- Updated externally since read ({}): {} — run `chaosfold memory get <key>` to refresh.",
        briefs.len(),
        format_capped_delta_list(&briefs, MAX_DELTA_ITEMS_PER_SECTION)
    ))
}

fn collect_router_children_delta(
    g: &MemoryGraph,
    st: &mut SessionGraphState,
    scope_filter: &ScopeFilter,
    mentioned_keys: &mut BTreeSet<String>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (rk, seen_children, rnode) in st.visited_routers.iter_mut().filter_map(|(rk, sc)| {
        g.nodes_by_key
            .get(rk)
            .filter(|rn| rn.status == "active" && scope_filter.matches(&rn.scope_id))
            .map(|rn| (rk, sc, rn))
    }) {
        let cur_children: Vec<String> = active_router_children(g, rnode)
            .into_iter()
            .filter(|ck| {
                g.nodes_by_key
                    .get(ck)
                    .is_some_and(|cn| scope_filter.matches(&cn.scope_id))
            })
            .collect();
        let mut added_nodes: Vec<&GraphNodeSummary> = cur_children
            .iter()
            .filter(|ck| !seen_children.contains(*ck) && !mentioned_keys.contains(*ck))
            .filter_map(|ck| g.nodes_by_key.get(ck).map(Arc::as_ref))
            .filter(|cn| st.self_revisions.get(&cn.key) != Some(&cn.revision))
            .collect();
        *seen_children = cur_children;
        if !added_nodes.is_empty() {
            added_nodes.sort_by(|a, b| {
                b.activation_score
                    .total_cmp(&a.activation_score)
                    .then_with(|| b.last_updated_at.cmp(&a.last_updated_at))
            });
            let mut briefs = Vec::with_capacity(added_nodes.len());
            for cn in added_nodes {
                mentioned_keys.insert(cn.key.clone());
                briefs.push(format_delta_node_brief(cn));
            }
            lines.push(format!(
                "- New under router `{}` (+{}): {} — run `chaosfold memory get <key>` if relevant.",
                rk,
                briefs.len(),
                format_capped_delta_list(&briefs, MAX_DELTA_ITEMS_PER_SECTION)
            ));
        }
    }
    lines
}

fn collect_idle_resume_delta(
    g: &MemoryGraph,
    st: &mut SessionGraphState,
    scope_filter: &ScopeFilter,
    now_utc: chrono::DateTime<chrono::Utc>,
    now_iso: &str,
    mentioned_keys: &BTreeSet<String>,
) -> Option<String> {
    let ref_ts = if st.last_prompt_at.is_empty() {
        &st.last_watermark_at
    } else {
        &st.last_prompt_at
    };
    let idle_long = chrono::DateTime::parse_from_rfc3339(ref_ts)
        .map(|dt| (now_utc - dt.with_timezone(&chrono::Utc)).num_seconds() >= LONG_GAP_RESUME_SECS)
        .unwrap_or(false);
    if !idle_long || st.last_watermark_at.is_empty() {
        return None;
    }
    let mut idle_nodes: Vec<&GraphNodeSummary> = g
        .nodes_by_key
        .values()
        .map(Arc::as_ref)
        .filter(|n| {
            n.status == "active"
                && scope_filter.matches(&n.scope_id)
                && n.last_updated_at > st.last_watermark_at
                && st.self_revisions.get(&n.key) != Some(&n.revision)
                && !mentioned_keys.contains(&n.key)
        })
        .collect();
    st.last_watermark_at = now_iso.to_string();
    if idle_nodes.is_empty() {
        return None;
    }
    idle_nodes.sort_by(|a, b| {
        b.last_updated_at
            .cmp(&a.last_updated_at)
            .then_with(|| b.activation_score.total_cmp(&a.activation_score))
            .then_with(|| a.key.cmp(&b.key))
    });
    let briefs: Vec<String> = idle_nodes.iter().map(|n| format_delta_node_brief(n)).collect();
    Some(format!(
        "- Added/updated while session idle (+{}): {} — run `chaosfold memory get <key>` if relevant.",
        briefs.len(),
        format_capped_delta_list(&briefs, MAX_DELTA_ITEMS_PER_SECTION)
    ))
}

pub const LONG_GAP_RESUME_SECS: i64 = 3600;
const MAX_DELTA_ITEMS_PER_SECTION: usize = 5;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct SessionGraphState {
    read_revisions: BTreeMap<String, String>,
    visited_routers: BTreeMap<String, Vec<String>>,
    self_revisions: BTreeMap<String, String>,
    last_watermark_at: String,
    last_prompt_at: String,
}

fn map_session_graph_state_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<SessionGraphState> {
    let read_raw: String = r.get(0)?;
    let routers_raw: String = r.get(1)?;
    let self_raw: String = r.get(2)?;
    Ok(SessionGraphState {
        read_revisions: serde_json::from_str(&read_raw).unwrap_or_default(),
        visited_routers: serde_json::from_str(&routers_raw).unwrap_or_default(),
        self_revisions: serde_json::from_str(&self_raw).unwrap_or_default(),
        last_watermark_at: r.get(3)?,
        last_prompt_at: r.get(4)?,
    })
}

fn load_session_graph_state(
    conn: &Connection,
    session_id: &str,
) -> Result<Option<SessionGraphState>> {
    conn.query_row(
        "SELECT read_revisions_json, visited_routers_json, self_revisions_json,
                last_watermark_at, last_prompt_at
         FROM session_graph_state WHERE session_id = ?1",
        [session_id],
        map_session_graph_state_row,
    )
    .optional()
    .map_err(Into::into)
}

fn save_session_graph_state(
    conn: &Connection,
    session_id: &str,
    st: &SessionGraphState,
) -> Result<()> {
    let read_json = serde_json::to_string(&st.read_revisions)?;
    let routers_json = serde_json::to_string(&st.visited_routers)?;
    let self_json = serde_json::to_string(&st.self_revisions)?;
    conn.execute(
        "INSERT OR REPLACE INTO session_graph_state(
            session_id, read_revisions_json, visited_routers_json,
            self_revisions_json, last_watermark_at, last_prompt_at
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            session_id,
            read_json,
            routers_json,
            self_json,
            st.last_watermark_at,
            st.last_prompt_at
        ],
    )?;
    Ok(())
}

fn active_router_children(g: &MemoryGraph, rnode: &GraphNodeSummary) -> Vec<String> {
    rnode
        .load_next
        .iter()
        .filter(|ck| g.nodes_by_key.get(*ck).is_some_and(|cn| cn.status == "active"))
        .cloned()
        .collect()
}

fn format_delta_node_brief(node: &GraphNodeSummary) -> String {
    if !node.superseded_by.is_empty() {
        format!("`{}` (superseded -> `{}`)", node.key, node.superseded_by[0])
    } else if node.status != "active" {
        format!("`{}` ({})", node.key, node.status)
    } else {
        format!("`{}` ({})", node.key, truncate_preview(&node.title, 48))
    }
}

fn format_capped_delta_list(items: &[String], max_items: usize) -> String {
    let shown: Vec<&str> = items.iter().take(max_items).map(String::as_str).collect();
    if items.len() > max_items {
        format!("{} (+{} more)", shown.join(", "), items.len() - max_items)
    } else {
        shown.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::Ordering;

    #[test]
    fn session_delta_methods_do_not_deadlock_when_graph_is_dirty() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .commit_ops(
                ActorRef::default(),
                Some("personal"),
                vec![OpPayload::MemoryUpsert {
                    id: "mem_sd_dirty".into(),
                    key: "demo.session-delta-dirty".into(),
                    name: "session-delta-dirty".into(),
                    title: "Session Delta Dirty".into(),
                    layer: "detailed".into(),
                    status: "active".into(),
                    is_init: true,
                    freshness_profile: "conceptual".into(),
                    description: "Verifies writer-locked graph refresh never self-deadlocks".into(),
                    body: "Body".into(),
                    base_op_id: String::new(),
                    causality: None,
                    pattern_key: String::new(),
                    component: String::new(),
                    kind: "knowledge".into(),
                    stage: String::new(),
                    actionability: "reference".into(),
                    recurrence_count: 1,
                    last_updated_at: "2026-02-12T10:00:00Z".into(),
                    last_confirmed_at: None,
                    verification_status: "verified".into(),
                    provenance: serde_json::json!({}),
                }],
            )
            .unwrap();

        let sid = "sess_dirty_deadlock";
        store
            .init_session_graph_watermark(sid, "2026-02-12T08:00:00Z")
            .unwrap();

        // 1. record_session_graph_reads with graph_dirty == true must self-heal without deadlocking
        store.shared().graph.store(Arc::new(MemoryGraph::default()));
        store.shared().graph_dirty.store(true, Ordering::Release);
        store
            .record_session_graph_reads(
                Some(sid),
                None,
                &["demo.session-delta-dirty".to_string()],
                &[],
            )
            .unwrap();
        assert!(!store.shared().graph_dirty.load(Ordering::Acquire));

        // 2. record_session_graph_self_write with graph_dirty == true must self-heal without deadlocking
        store.shared().graph.store(Arc::new(MemoryGraph::default()));
        store.shared().graph_dirty.store(true, Ordering::Release);
        store
            .record_session_graph_self_write(Some(sid), None, "demo.session-delta-dirty")
            .unwrap();
        assert!(!store.shared().graph_dirty.load(Ordering::Acquire));

        // 3. take_session_graph_delta_nudge with graph_dirty == true must self-heal without deadlocking
        store.shared().graph.store(Arc::new(MemoryGraph::default()));
        store.shared().graph_dirty.store(true, Ordering::Release);
        let now = chrono::DateTime::parse_from_rfc3339("2026-02-12T10:30:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let nudge = store
            .take_session_graph_delta_nudge(sid, &ScopeFilter::All, now)
            .unwrap();
        assert!(nudge.is_none());
        assert!(!store.shared().graph_dirty.load(Ordering::Acquire));
    }
}

