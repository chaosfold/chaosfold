use opendal::Metadata;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RemoteObjectMeta {
    pub is_dir: bool,
    pub content_length: u64,
    pub etag: Option<String>,
    pub content_type: Option<String>,
    pub last_modified_ms: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteListEntry {
    pub path: String,
    pub meta: RemoteObjectMeta,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RemoteCapabilities {
    pub write_with_if_match: bool,
    pub write_with_if_not_exists: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CasWriteOutcome {
    SwitchedWithCas,
    SwitchedWithoutCas,
    Conflict,
}

pub(crate) fn map_metadata(meta: &Metadata) -> RemoteObjectMeta {
    RemoteObjectMeta {
        is_dir: meta.is_dir(),
        content_length: meta.content_length(),
        etag: meta.etag().map(ToString::to_string),
        content_type: meta.content_type().map(ToString::to_string),
        last_modified_ms: meta.last_modified().map(|dt| dt.timestamp_millis()),
    }
}
