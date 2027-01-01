mod catalog;
mod fts;
mod locate;
mod locate_cross;
mod navigate;
mod types;

#[cfg(test)]
mod tests;

pub use fts::{search_transcript_turns, search_transcript_turns_scoped};
pub use types::{
    CrossEntityHit, GoverningRouterBrief, LocateHit, LocateRequest, LocateResponse, NavigateNode,
    NavigateRequest, NavigateResponse, SearchDiagnostics,
};

use anyhow::Result;
use kernel_store::Store;

pub const MAX_EXPANDED_CHILDREN_PER_ROUTER: usize = 20;

/// Internal retrieval execution policy controlling whether local diagnostic telemetry is recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TracePolicy {
    Record,
    Suppress,
}

/// Pluggable Retriever trait reserving a clean seam for optional hybrid retrieval later.
pub trait Retriever: Send + Sync {
    fn navigate(&self, req: NavigateRequest) -> Result<NavigateResponse>;
    fn locate(&self, req: LocateRequest) -> Result<LocateResponse>;
}

pub struct WhiteBoxRetriever<'a> {
    store: &'a Store,
}

impl<'a> WhiteBoxRetriever<'a> {
    pub fn new(store: &'a Store) -> Self {
        Self { store }
    }

    pub fn navigate_with_policy(
        &self,
        req: NavigateRequest,
        policy: TracePolicy,
    ) -> Result<NavigateResponse> {
        navigate::run_navigate(self.store, req, policy)
    }

    pub fn locate_with_policy(
        &self,
        req: LocateRequest,
        policy: TracePolicy,
    ) -> Result<LocateResponse> {
        locate::run_locate(self.store, req, policy)
    }
}

impl<'a> Retriever for WhiteBoxRetriever<'a> {
    fn navigate(&self, req: NavigateRequest) -> Result<NavigateResponse> {
        self.navigate_with_policy(req, TracePolicy::Record)
    }

    fn locate(&self, req: LocateRequest) -> Result<LocateResponse> {
        self.locate_with_policy(req, TracePolicy::Record)
    }
}
