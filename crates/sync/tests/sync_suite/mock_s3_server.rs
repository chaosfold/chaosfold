//! Concurrent per-connection mock S3 HTTP server with lock-free fault-injection hooks
//! (supporting CAS -> GC pause barriers without deadlocking concurrent replicas).

use kernel_core::models::now_utc_rfc3339;
use kernel_sync::transport::SyncManifest;
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
pub(crate) struct MockObj {
    pub(crate) bytes: Vec<u8>,
    pub(crate) etag: String,
    pub(crate) last_modified_http: String,
    pub(crate) last_modified_iso: String,
}

type RaceHook = Box<dyn FnOnce(&mut BTreeMap<String, MockObj>, &mut u64) + Send>;
type BarrierHook = Box<dyn FnOnce(&str) + Send>;

pub(crate) struct MockS3State {
    pub(crate) objects: BTreeMap<String, MockObj>,
    pub(crate) etag_seq: u64,
    pub(crate) deleted_keys: Vec<String>,
    pub(crate) if_match_headers: Vec<String>,
    pub(crate) if_none_match_headers: Vec<String>,
    pub(crate) race_on_snap_manifest_put: Option<RaceHook>,
    pub(crate) race_on_manifest_create: bool,
    pub(crate) fail_head_manifest_500: bool,
    pub(crate) fail_put_manifest_500: bool,
    /// When true, omits the `ETag` response header for `meta/manifest.json` (`S1_06` test hook).
    pub(crate) omit_manifest_etag: bool,
    /// Optional one-shot hook invoked BEFORE answering `LIST` on `ops/` (`S1_07` torn-read hook).
    pub(crate) before_ops_list_hook: Option<RaceHook>,
    /// Number of remaining `HEAD meta/manifest.json` requests that mutate ETag to test bounded retry.
    pub(crate) churn_manifest_etag_reads: u32,
    /// Optional one-shot barrier invoked AFTER releasing `MockS3State` lock when `PUT meta/manifest.json`
    /// succeeds, enabling true concurrent CAS -> post-CAS GC interleavings without lock deadlocks.
    pub(crate) after_manifest_put_barrier: Option<BarrierHook>,
    /// Optional one-shot barrier invoked AFTER releasing `MockS3State` lock right BEFORE a `DELETE`
    /// executes on a matching key substring.
    pub(crate) before_delete_barrier: Option<(String, BarrierHook)>,
}

impl Default for MockS3State {
    fn default() -> Self {
        Self {
            objects: BTreeMap::new(),
            etag_seq: 0,
            deleted_keys: Vec::new(),
            if_match_headers: Vec::new(),
            if_none_match_headers: Vec::new(),
            race_on_snap_manifest_put: None,
            race_on_manifest_create: false,
            fail_head_manifest_500: false,
            fail_put_manifest_500: false,
            omit_manifest_etag: false,
            before_ops_list_hook: None,
            churn_manifest_etag_reads: 0,
            after_manifest_put_barrier: None,
            before_delete_barrier: None,
        }
    }
}

pub(crate) fn http_now() -> (String, String) {
    let now = chrono::Utc::now();
    (
        now.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        now.format("%Y-%m-%dT%H:%M:%S.000Z").to_string(),
    )
}

pub(crate) fn http_past_secs(secs_ago: i64) -> (String, String) {
    let dt = chrono::Utc::now() - chrono::Duration::seconds(secs_ago);
    (
        dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string(),
        dt.format("%Y-%m-%dT%H:%M:%S.000Z").to_string(),
    )
}

fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub(crate) struct ConcurrentMockS3 {
    pub(crate) state: Arc<Mutex<MockS3State>>,
    pub(crate) addr: SocketAddr,
    shutdown: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl ConcurrentMockS3 {
    pub(crate) fn start() -> anyhow::Result<Self> {
        let state = Arc::new(Mutex::new(MockS3State::default()));
        let shutdown = Arc::new(AtomicBool::new(false));
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;

        let srv_state = Arc::clone(&state);
        let srv_shutdown = Arc::clone(&shutdown);
        let handle = std::thread::spawn(move || {
            while !srv_shutdown.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let st = Arc::clone(&srv_state);
                        std::thread::spawn(move || handle_connection(stream, st));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(std::time::Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            state,
            addr,
            shutdown,
            handle: Some(handle),
        })
    }

    pub(crate) fn endpoint(&self) -> String {
        format!("http://127.0.0.1:{}", self.addr.port())
    }
}

impl Drop for ConcurrentMockS3 {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_connection(mut stream: TcpStream, srv_state: Arc<Mutex<MockS3State>>) {
    let _ = stream.set_nonblocking(false);
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("").to_string();
    let target = parts.next().unwrap_or("/").to_string();
    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut body);
    }

    let (raw_path, query) = target.split_once('?').unwrap_or((&target, ""));
    let decoded_path = percent_decode(raw_path);
    let key = decoded_path
        .trim_start_matches('/')
        .strip_prefix("test-bkt/")
        .or_else(|| decoded_path.trim_start_matches('/').strip_prefix("test-bkt"))
        .unwrap_or("")
        .trim_start_matches('/')
        .to_string();

    if method == "DELETE" {
        let barrier = {
            let mut st = srv_state.lock().unwrap();
            let matches = st
                .before_delete_barrier
                .as_ref()
                .is_some_and(|(pat, _)| key.contains(pat));
            if matches {
                st.before_delete_barrier.take().map(|(_, cb)| cb)
            } else {
                None
            }
        };
        if let Some(cb) = barrier {
            cb(&key);
        }
    }

    let (resp, post_hook) = execute_mock_s3_op(&srv_state, &method, query, &key, &headers, body);
    if let Some(cb) = post_hook {
        cb(&key);
    }
    let _ = stream.write_all(&resp);
}

fn execute_mock_s3_op(
    srv_state: &Arc<Mutex<MockS3State>>,
    method: &str,
    query: &str,
    key: &str,
    headers: &BTreeMap<String, String>,
    body: Vec<u8>,
) -> (Vec<u8>, Option<BarrierHook>) {
    let mut st = srv_state.lock().unwrap();
    let mut post_hook = None;
    let resp: Vec<u8> = match method {
        "HEAD" => {
            if st.fail_head_manifest_500 && key.ends_with("meta/manifest.json") {
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            } else if st.objects.contains_key(key) {
                if st.churn_manifest_etag_reads > 0 && key.ends_with("meta/manifest.json") {
                    st.churn_manifest_etag_reads -= 1;
                    st.etag_seq += 1;
                    let next_etag = format!("\"etag-churn-{}\"", st.etag_seq);
                    if let Some(obj) = st.objects.get_mut(key) {
                        obj.etag = next_etag;
                    }
                }
                let obj = st.objects.get(key).unwrap();
                let etag_hdr = if st.omit_manifest_etag && key.ends_with("meta/manifest.json") {
                    String::new()
                } else {
                    format!("ETag: {}\r\n", obj.etag)
                };
                format!(
                    "HTTP/1.1 200 OK\r\n{}Content-Length: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                    etag_hdr,
                    obj.bytes.len(),
                    obj.last_modified_http
                )
                .into_bytes()
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            }
        }
        "GET" if query.contains("list-type=2") => {
            let prefix = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("prefix="))
                .map(percent_decode)
                .unwrap_or_default();
            if prefix.ends_with("ops/") {
                if let Some(hook) = st.before_ops_list_hook.take() {
                    let mut seq = st.etag_seq;
                    hook(&mut st.objects, &mut seq);
                    st.etag_seq = seq;
                }
            }
            let mut xml = String::from(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><ListBucketResult xmlns=\"http://s3.amazonaws.com/doc/2006-03-01/\"><Name>test-bkt</Name><IsTruncated>false</IsTruncated>",
            );
            for (k, obj) in &st.objects {
                if k.starts_with(&prefix) {
                    xml.push_str(&format!(
                        "<Contents><Key>{}</Key><LastModified>{}</LastModified><ETag>{}</ETag><Size>{}</Size></Contents>",
                        k,
                        obj.last_modified_iso,
                        obj.etag,
                        obj.bytes.len()
                    ));
                }
            }
            xml.push_str("</ListBucketResult>");
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                xml.len(),
                xml
            )
            .into_bytes()
        }
        "GET" => {
            if let Some(obj) = st.objects.get(key) {
                let etag_hdr = if st.omit_manifest_etag && key.ends_with("meta/manifest.json") {
                    String::new()
                } else {
                    format!("ETag: {}\r\n", obj.etag)
                };
                let mut out = format!(
                    "HTTP/1.1 200 OK\r\n{}Content-Length: {}\r\nLast-Modified: {}\r\nConnection: close\r\n\r\n",
                    etag_hdr,
                    obj.bytes.len(),
                    obj.last_modified_http
                )
                .into_bytes();
                out.extend_from_slice(&obj.bytes);
                out
            } else {
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            }
        }
        "PUT" => {
            if st.fail_put_manifest_500 && key.ends_with("meta/manifest.json") {
                b"HTTP/1.1 500 Internal Server Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
            } else {
                if st.race_on_manifest_create
                    && key.ends_with("meta/manifest.json")
                    && !st.objects.contains_key(key)
                {
                    st.race_on_manifest_create = false;
                    st.etag_seq += 1;
                    let (lm_http, lm_iso) = http_now();
                    let raced_m = SyncManifest {
                        protocol_v: kernel_sync::transport::SYNC_PROTOCOL_VERSION,
                        min_cli_version: None,
                        cipher: "none".into(),
                        key_fingerprint: None,
                        latest_snapshot: None,
                        manifest_epoch: 1,
                        created_at: now_utc_rfc3339(),
                    };
                    let et = format!("\"etag-{}\"", st.etag_seq);
                    st.objects.insert(
                        key.to_string(),
                        MockObj {
                            bytes: serde_json::to_vec(&raced_m).unwrap(),
                            etag: et,
                            last_modified_http: lm_http,
                            last_modified_iso: lm_iso,
                        },
                    );
                }

                let if_none_match = headers.get("if-none-match").cloned();
                let if_match = headers.get("if-match").cloned();
                if let Some(v) = &if_none_match {
                    st.if_none_match_headers.push(v.clone());
                }
                if let Some(v) = &if_match {
                    st.if_match_headers.push(v.clone());
                }

                let precondition_failed = (if_none_match.as_deref() == Some("*")
                    && st.objects.contains_key(key))
                    || if_match.as_deref().is_some_and(|want| {
                        st.objects.get(key).map(|o| o.etag.as_str()) != Some(want)
                    });

                if precondition_failed {
                    b"HTTP/1.1 412 Precondition Failed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
                } else {
                    st.etag_seq += 1;
                    let etag = format!("\"etag-{}\"", st.etag_seq);
                    let (lm_http, lm_iso) = http_now();
                    st.objects.insert(
                        key.to_string(),
                        MockObj {
                            bytes: body,
                            etag: etag.clone(),
                            last_modified_http: lm_http,
                            last_modified_iso: lm_iso,
                        },
                    );
                    if key.contains("/snapshots/manifests/") {
                        if let Some(hook) = st.race_on_snap_manifest_put.take() {
                            let mut seq = st.etag_seq;
                            hook(&mut st.objects, &mut seq);
                            st.etag_seq = seq;
                        }
                    }
                    if key.ends_with("meta/manifest.json") {
                        post_hook = st.after_manifest_put_barrier.take();
                    }
                    format!(
                        "HTTP/1.1 200 OK\r\nETag: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        etag
                    )
                    .into_bytes()
                }
            }
        }
        "DELETE" => {
            st.objects.remove(key);
            st.deleted_keys.push(key.to_string());
            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()
        }
        _ => b"HTTP/1.1 405 Method Not Allowed\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec(),
    };
    (resp, post_hook)
}
