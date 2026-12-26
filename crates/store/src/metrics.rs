use crate::graph::MemoryGraph;
use anyhow::Result;
use arc_swap::ArcSwap;
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

pub(crate) fn ensure_store_dirs(dirs: &[&Path]) -> Result<()> {
    for d in dirs {
        fs::create_dir_all(d)?;
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct StoreMetrics {
    graph_rebuilds: AtomicU64,
    activation_patches: AtomicU64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StoreMetricsSnapshot {
    pub graph_rebuilds: u64,
    pub activation_patches: u64,
}

impl StoreMetrics {
    pub fn record_graph_rebuild(&self) {
        self.graph_rebuilds.fetch_add(1, Ordering::Relaxed);
    }

    pub fn record_activation_patch(&self) {
        self.activation_patches.fetch_add(1, Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> StoreMetricsSnapshot {
        StoreMetricsSnapshot {
            graph_rebuilds: self.graph_rebuilds.load(Ordering::Relaxed),
            activation_patches: self.activation_patches.load(Ordering::Relaxed),
        }
    }
}

pub(crate) fn refresh_graph_after_batch(
    conn: &Connection,
    graph: &ArcSwap<MemoryGraph>,
    metrics: &StoreMetrics,
    touches_graph: bool,
    touched_activation_keys: &BTreeSet<String>,
) -> Result<bool> {
    if touches_graph {
        let rebuilt = MemoryGraph::build_from_db(conn)?;
        graph.store(Arc::new(rebuilt));
        metrics.record_graph_rebuild();
        return Ok(true);
    }
    if !touched_activation_keys.is_empty() {
        let cur = graph.load();
        if let Some(patched) = cur.patch_activations(conn, touched_activation_keys)? {
            graph.store(Arc::new(patched));
            metrics.record_activation_patch();
            return Ok(true);
        }
    }
    Ok(false)
}
