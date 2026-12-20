use kernel_store::replica::{
    atomic_write_json, compute_hw_fingerprint, load_or_init_replica, mint_replica_id,
    ReplicaIdentity,
};
use serde::Serialize;
use std::fs;
use std::path::Path;
use tempfile::tempdir;
use tracing::{span, Event, Id, Metadata, Subscriber};

struct NoopActiveSubscriber;

impl Subscriber for NoopActiveSubscriber {
    fn enabled(&self, _metadata: &Metadata<'_>) -> bool {
        true
    }
    fn new_span(&self, _span: &span::Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _span: &Id, _values: &span::Record<'_>) {}
    fn record_follows_from(&self, _span: &Id, _follows: &Id) {}
    fn event(&self, _event: &Event<'_>) {}
    fn enter(&self, _span: &Id) {}
    fn exit(&self, _span: &Id) {}
}

struct FailingSerialize;

impl Serialize for FailingSerialize {
    fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        Err(serde::ser::Error::custom("forced serialization failure"))
    }
}

#[test]
fn replica_lifecycle_fresh_reload_corrupt_and_clone_rotation() {
    let dir = tempdir().unwrap();

    let id1 = mint_replica_id();
    let id2 = mint_replica_id();
    assert!(id1.starts_with("rep_"));
    assert_ne!(id1, id2);

    let fp1 = compute_hw_fingerprint();
    let fp2 = compute_hw_fingerprint();
    assert_eq!(fp1, fp2);
    assert_eq!(fp1.len(), 64);

    // 1. Fresh init
    let (fresh, rotated) = load_or_init_replica(dir.path(), "dev-mac-1").unwrap();
    assert!(!rotated);
    assert_eq!(fresh.schema_v, 1);
    assert_eq!(fresh.device_label, "dev-mac-1");
    assert_eq!(fresh.hw_fingerprint_sha256, fp1);

    // 2. Existing matching hardware fingerprint -> unchanged, rotated == false
    let (reloaded, rotated) = load_or_init_replica(dir.path(), "dev-mac-1").unwrap();
    assert!(!rotated);
    assert_eq!(reloaded.replica_id, fresh.replica_id);

    // 3. Hardware fingerprint mismatch -> clone protection rotates replica_id!
    let mut cloned = reloaded.clone();
    cloned.hw_fingerprint_sha256 = "0000000000000000000000000000000000000000000000000000000000000000".into();
    atomic_write_json(&dir.path().join("replica.json"), &cloned).unwrap();

    let (rotated_id, rotated) = tracing::subscriber::with_default(NoopActiveSubscriber, || {
        load_or_init_replica(dir.path(), "cloned-mac-2").unwrap()
    });
    assert!(rotated);
    assert_ne!(rotated_id.replica_id, fresh.replica_id);
    assert_eq!(rotated_id.device_label, "cloned-mac-2");
    assert_eq!(rotated_id.hw_fingerprint_sha256, fp1);

    // 4. Corrupt replica.json -> falls through and creates a brand new ReplicaIdentity
    fs::write(dir.path().join("replica.json"), "{not-valid-json").unwrap();
    let (recovered, rotated) = load_or_init_replica(dir.path(), "recovered-mac").unwrap();
    assert!(!rotated);
    assert_ne!(recovered.replica_id, rotated_id.replica_id);
    assert_eq!(recovered.device_label, "recovered-mac");

    // Verify ReplicaIdentity deserialization from disk
    let raw = fs::read_to_string(dir.path().join("replica.json")).unwrap();
    let parsed: ReplicaIdentity = serde_json::from_str(&raw).unwrap();
    assert_eq!(parsed.replica_id, recovered.replica_id);

    // 5. Unreadable replica.json (directory instead of file) -> error
    let dir_err = tempdir().unwrap();
    fs::create_dir_all(dir_err.path().join("replica.json")).unwrap();
    assert!(load_or_init_replica(dir_err.path(), "err-mac").is_err());

    // 6. Home path is a regular file -> atomic_write_json fails during fresh init
    let file_home = dir_err.path().join("home_is_file");
    fs::write(&file_home, b"not-a-dir").unwrap();
    assert!(load_or_init_replica(&file_home, "err-mac").is_err());
}

#[test]
fn atomic_write_json_nested_and_error_paths() {
    let dir = tempdir().unwrap();

    // Nested directory creation succeeds
    let nested = dir.path().join("a").join("b").join("out.json");
    atomic_write_json(&nested, &serde_json::json!({"ok": true})).unwrap();
    assert!(nested.exists());

    // Serialization error
    let ser_target = dir.path().join("fail_ser.json");
    assert!(atomic_write_json(&ser_target, &FailingSerialize).is_err());

    // Parent is a regular file -> create_dir_all fails
    let blocker = dir.path().join("file_not_dir");
    fs::write(&blocker, b"x").unwrap();
    assert!(atomic_write_json(&blocker.join("child.json"), &serde_json::json!({})).is_err());

    // Target path is an existing directory -> rename fails
    let target_dir = dir.path().join("existing_dir");
    fs::create_dir_all(&target_dir).unwrap();
    assert!(atomic_write_json(&target_dir, &serde_json::json!({})).is_err());

    // Root path has parent() == None -> exercises None branch cleanly and fails on write
    assert!(atomic_write_json(Path::new("/"), &serde_json::json!({})).is_err());
}
