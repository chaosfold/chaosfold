use kernel_store::tables_db::{ColumnDef, TablesDb};
use rusqlite::Connection;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

#[test]
fn tables_db_full_api_and_edge_cases() {
    let dir = tempdir().unwrap();

    // Open error on nonexistent directory
    assert!(TablesDb::open(&dir.path().join("does_not_exist")).is_err());

    let db = TablesDb::open(dir.path()).unwrap();
    assert_eq!(db.path(), dir.path().join("tables.db"));

    // Identifier validation
    assert!(TablesDb::validate_ident("valid_table_1").is_ok());
    assert!(TablesDb::validate_ident("").is_err());
    assert!(TablesDb::validate_ident("1starts_with_digit").is_err());
    assert!(TablesDb::validate_ident("UpperCase").is_err());
    assert!(TablesDb::validate_ident("has-dash").is_err());
    assert!(TablesDb::validate_ident(&"a".repeat(64)).is_err());

    // create_table error paths
    assert!(db.create_table("BadTable", &[]).is_err());
    assert!(db.create_table("empty_cols", &[]).is_err());
    assert!(db
        .create_table(
            "bad_col",
            &[ColumnDef {
                name: "BadCol".into(),
                col_type: "TEXT".into(),
            }],
        )
        .is_err());
    assert!(db
        .create_table(
            "bad_type",
            &[ColumnDef {
                name: "c1".into(),
                col_type: "JSONB".into(),
            }],
        )
        .is_err());

    // create_table with every supported column type alias
    let all_type_cols = vec![
        ColumnDef { name: "c_text".into(), col_type: "text".into() },
        ColumnDef { name: "c_str".into(), col_type: "STRING".into() },
        ColumnDef { name: "c_utf8".into(), col_type: "UTF8".into() },
        ColumnDef { name: "c_varchar".into(), col_type: "VARCHAR".into() },
        ColumnDef { name: "c_int".into(), col_type: "INTEGER".into() },
        ColumnDef { name: "c_int2".into(), col_type: "INT".into() },
        ColumnDef { name: "c_i64".into(), col_type: "I64".into() },
        ColumnDef { name: "c_bigint".into(), col_type: "BIGINT".into() },
        ColumnDef { name: "c_real".into(), col_type: "REAL".into() },
        ColumnDef { name: "c_float".into(), col_type: "FLOAT".into() },
        ColumnDef { name: "c_double".into(), col_type: "DOUBLE".into() },
        ColumnDef { name: "c_f64".into(), col_type: "F64".into() },
        ColumnDef { name: "c_num".into(), col_type: "NUMERIC".into() },
        ColumnDef { name: "c_blob".into(), col_type: "BLOB".into() },
    ];
    db.create_table("all_types", &all_type_cols).unwrap();

    // upsert_rows edge cases
    assert!(db.upsert_rows("BadTable", &[]).is_err());
    assert_eq!(db.upsert_rows("all_types", &[]).unwrap(), 0);

    // Invalid column key in row
    let mut bad_row = Map::new();
    bad_row.insert("InvalidCol".into(), Value::from(1));
    assert!(db.upsert_rows("all_types", &[bad_row]).is_err());

    // Nonexistent table fails on execute
    let mut valid_row = Map::new();
    valid_row.insert("c_text".into(), Value::from("hi"));
    assert!(db.upsert_rows("no_such_table", &[valid_row]).is_err());

    // Upsert with empty row skipped + all json_to_sql_value variants
    let mut r1 = Map::new();
    r1.insert("c_text".into(), Value::Null);
    r1.insert("c_int".into(), Value::Bool(true));
    r1.insert("c_int2".into(), Value::Bool(false));
    r1.insert("c_i64".into(), Value::from(-42_i64));
    r1.insert("c_real".into(), Value::from(3.5_f64));
    r1.insert("c_double".into(), Value::from(u64::MAX)); // as_i64() == None -> Real fallback
    r1.insert("c_str".into(), Value::String("hello".into()));
    r1.insert("c_utf8".into(), json!([1, 2, 3]));
    r1.insert("c_varchar".into(), json!({"k": "v"}));

    let mut r2 = Map::new();
    r2.insert("c_text".into(), Value::from("row2"));
    let mut r3 = Map::new();
    r3.insert("c_text".into(), Value::from("row3"));

    let inserted = db
        .upsert_rows("all_types", &[Map::new(), r1, r2, r3])
        .unwrap();
    assert_eq!(inserted, 3);

    // Inject an invalid-ident table directly via SQLite to verify list_tables skips it
    {
        let raw_conn = Connection::open(db.path()).unwrap();
        raw_conn
            .execute_batch("CREATE TABLE \"BadIdentTable\" (x TEXT)")
            .unwrap();
    }

    let tables = db.list_tables().unwrap();
    assert_eq!(tables.len(), 1);
    assert_eq!(tables[0].name, "all_types");
    assert_eq!(tables[0].columns.len(), 14);
    assert_eq!(tables[0].row_count, 3);

    // query_readonly: all sql_ref_to_json variants (Null, Integer, Real, Text, Blob)
    let typed = db
        .query_readonly(
            "SELECT NULL AS n, 42 AS i, 2.5 AS r, 'hi' AS t, X'DEADBEEF' AS b",
            10,
        )
        .unwrap();
    assert_eq!(typed.row_count, 1);
    assert!(!typed.truncated);
    assert_eq!(typed.rows[0]["n"], Value::Null);
    assert_eq!(typed.rows[0]["i"], json!(42));
    assert_eq!(typed.rows[0]["r"], json!(2.5));
    assert_eq!(typed.rows[0]["t"], json!("hi"));
    assert_eq!(typed.rows[0]["b"], json!("deadbeef"));

    // query_readonly: truncation when rows exceed limit
    let capped = db
        .query_readonly("SELECT c_text FROM all_types", 2)
        .unwrap();
    assert_eq!(capped.row_count, 2);
    assert!(capped.truncated);

    // query_readonly: recursive CTE + SQL function (>1000 VM ops to exercise progress_handler)
    let rec = db
        .query_readonly(
            "WITH RECURSIVE cnt(x) AS (SELECT 1 UNION ALL SELECT x + 1 FROM cnt WHERE x < 3000)
             SELECT COUNT(*) AS n, length('abc') AS l FROM cnt",
            10,
        )
        .unwrap();
    assert_eq!(rec.rows[0]["n"], json!(3000));
    assert_eq!(rec.rows[0]["l"], json!(3));

    // query_readonly: authorizer denies writes / DDL / PRAGMA, and bad SQL errors
    assert!(db.query_readonly("DROP TABLE all_types", 10).is_err());
    assert!(db.query_readonly("PRAGMA table_info(all_types)", 10).is_err());
    assert!(db
        .query_readonly("INSERT INTO all_types(c_text) VALUES ('x')", 10)
        .is_err());
    assert!(db.query_readonly("SELECT FROM", 10).is_err());
    // Runtime execution error inside rows.next() (SQLITE_TOOBIG)
    assert!(db
        .query_readonly("SELECT zeroblob(1000000000000)", 10)
        .is_err());

    // Missing tables.db file errors on read-only open
    std::fs::remove_file(db.path()).unwrap();
    assert!(db.list_tables().is_err());
    assert!(db.query_readonly("SELECT 1", 10).is_err());
}

#[test]
fn export_and_import_table_snapshot_roundtrip_and_validation() {
    let src_dir = tempdir().unwrap();
    let dst_dir = tempdir().unwrap();
    let src = TablesDb::open(src_dir.path()).unwrap();
    let dst = TablesDb::open(dst_dir.path()).unwrap();

    // Error on missing table or invalid identifier
    assert!(src.export_table_snapshot("missing_tbl").is_err());
    assert!(src.export_table_snapshot("1bad").is_err());

    src.create_table(
        "service_metrics",
        &[
            ColumnDef {
                name: "service".into(),
                col_type: "TEXT".into(),
            },
            ColumnDef {
                name: "p99_ms".into(),
                col_type: "REAL".into(),
            },
            ColumnDef {
                name: "requests".into(),
                col_type: "INTEGER".into(),
            },
        ],
    )
    .unwrap();
    let mut row = Map::new();
    row.insert("service".into(), json!("SVC-A"));
    row.insert("p99_ms".into(), json!(24.5));
    row.insert("requests".into(), json!(42));
    src.upsert_rows("service_metrics", &[row]).unwrap();

    let snap = src.export_table_snapshot("service_metrics").unwrap();
    assert_eq!(snap["table_name"], json!("service_metrics"));
    assert_eq!(snap["rows"].as_array().unwrap().len(), 1);

    let inserted = dst.import_table_snapshot(&snap).unwrap();
    assert_eq!(inserted, 1);
    let q = dst
        .query_readonly("SELECT service, p99_ms, requests FROM service_metrics", 10)
        .unwrap();
    assert_eq!(q.row_count, 1);
    assert_eq!(q.rows[0]["service"], json!("SVC-A"));
    assert_eq!(q.rows[0]["requests"], json!(42));

    // Re-importing replaces existing rows cleanly and skips non-object items
    let updated = json!({
        "table_name": "service_metrics",
        "columns": snap["columns"],
        "rows": [
            {"service": "SVC-B", "p99_ms": 19.0, "requests": 15},
            "not_an_object"
        ]
    });
    assert_eq!(dst.import_table_snapshot(&updated).unwrap(), 1);
    let q2 = dst
        .query_readonly("SELECT service FROM service_metrics", 10)
        .unwrap();
    assert_eq!(q2.row_count, 1);
    assert_eq!(q2.rows[0]["service"], json!("SVC-B"));

    // Snapshot validation error branches
    assert!(dst.import_table_snapshot(&json!({})).is_err());
    assert!(dst
        .import_table_snapshot(&json!({"table_name": "x"}))
        .is_err());
    assert!(dst
        .import_table_snapshot(&json!({"table_name": "x", "columns": []}))
        .is_err());
    assert!(dst
        .import_table_snapshot(&json!({
            "table_name": "x",
            "columns": [{"name": "a", "col_type": "TEXT"}]
        }))
        .is_err());

    // TableImportPrecondition CAS guards preserve concurrent local creates/writes inside BEGIN IMMEDIATE
    let cas_dir = tempfile::tempdir().unwrap();
    let fresh_db = TablesDb::open(cas_dir.path()).unwrap();
    // MustNotExist succeeds when table is absent
    assert_eq!(
        fresh_db
            .import_table_snapshot_checked(
                &snap,
                Some("hash_v1"),
                &kernel_store::TableImportPrecondition::MustNotExist,
            )
            .unwrap(),
        Some(1)
    );
    // MustNotExist aborts (Ok(None)) when table already exists locally
    assert_eq!(
        fresh_db
            .import_table_snapshot_checked(
                &updated,
                Some("hash_v2"),
                &kernel_store::TableImportPrecondition::MustNotExist,
            )
            .unwrap(),
        None
    );
    // Clean baseline at gen=1, hash_v1 -> MustMatchClean with matching gen+hash succeeds and bumps gen to 2
    let meta1 = fresh_db.get_table_sync_meta("service_metrics").unwrap().unwrap();
    assert!(!meta1.local_dirty);
    assert_eq!(meta1.local_gen, 1);
    assert_eq!(
        fresh_db
            .import_table_snapshot_checked(
                &updated,
                Some("hash_v2"),
                &kernel_store::TableImportPrecondition::MustMatchClean {
                    expected_gen: 1,
                    expected_base_blake3: "hash_v1".into(),
                },
            )
            .unwrap(),
        Some(1)
    );
    let meta2 = fresh_db.get_table_sync_meta("service_metrics").unwrap().unwrap();
    assert_eq!(meta2.local_gen, 2);
    assert_eq!(meta2.base_snapshot_blake3, "hash_v2");

    // Concurrent local upsert marks table dirty and bumps gen -> stale MustMatchClean MUST abort and preserve local row!
    let mut local_row = Map::new();
    local_row.insert("service".into(), json!("SVC-LOCAL"));
    local_row.insert("p99_ms".into(), json!(11.2));
    local_row.insert("requests".into(), json!(99));
    fresh_db.upsert_rows("service_metrics", &[local_row]).unwrap();
    assert_eq!(
        fresh_db
            .import_table_snapshot_checked(
                &snap,
                Some("hash_v3"),
                &kernel_store::TableImportPrecondition::MustMatchClean {
                    expected_gen: 2,
                    expected_base_blake3: "hash_v2".into(),
                },
            )
            .unwrap(),
        None
    );
    let after = fresh_db
        .query_readonly("SELECT service FROM service_metrics ORDER BY service", 10)
        .unwrap();
    assert_eq!(after.row_count, 2);
    assert_eq!(after.rows[1]["service"], json!("SVC-LOCAL"));
    assert!(fresh_db.get_table_sync_meta("service_metrics").unwrap().unwrap().local_dirty);
}
