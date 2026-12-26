use super::VIEW_TIER_V1;
use serde_json::{json, Value};

fn view_v1_example_spec() -> Value {
    json!({
        "schema_v": 1,
        "title": "Service Latency Monitor",
        "mount": "nav",
        "inputs": {
            "t": "data://shared/ops/slo_targets",
            "d": "data://shared/ops/deploys",
            "m": "data://shared/ops/latency_samples"
        },
        "queries": {
            "main": {
                "sql": "WITH agg_d AS (SELECT service, SUM(instances) AS instances FROM d GROUP BY service) SELECT t.service, t.owner, m.p99_ms, t.slo_low_ms, t.slo_high_ms, ROUND((m.p99_ms - t.slo_low_ms) / NULLIF(t.slo_low_ms, 0), 4) AS vs_slo_pct, COALESCE(agg_d.instances, 0) AS instances, CASE WHEN m.p99_ms IS NULL THEN 'MISSING_SAMPLE' WHEN m.p99_ms < t.slo_low_ms AND COALESCE(agg_d.instances, 0) = 0 THEN 'IDLE_FAST' WHEN m.p99_ms > t.slo_high_ms AND COALESCE(agg_d.instances, 0) > 0 THEN 'SLO_BREACH' ELSE 'HEALTHY_ZONE' END AS health_signal, m.sampled_ts, t.workstream_slug, t.ref_id, t.memory_key FROM t LEFT JOIN agg_d ON t.service = agg_d.service LEFT JOIN m ON t.service = m.service",
                "max_rows": 500,
                "base_coverage": { "input": "t" },
                "assertions": [
                    { "id": "non_empty", "label": "Service Catalog Non-Empty", "severity": "error", "rule": { "type": "min_rows", "value": 1 } },
                    { "id": "sample_freshness", "label": "Telemetry Freshness Watch", "description": "Latency samples should refresh within 24h for active services.", "severity": "warn", "rule": { "type": "freshness_max_hours", "column": "sampled_ts", "max_hours": 24.0 } }
                ]
            }
        },
        "blocks": [
            { "id": "health", "type": "assertion_banner", "query": "main" },
            { "id": "kpis", "type": "kpi_strip", "query": "main", "items": [
                { "label": "Idle Fast", "agg": "count_where", "column": "health_signal", "eq": "IDLE_FAST", "tone": "emerald" },
                { "label": "SLO Breach", "agg": "count_where", "column": "health_signal", "eq": "SLO_BREACH", "tone": "rose" }
            ]},
            { "id": "grid", "type": "data_table", "query": "main", "row_key": "service", "default_sort": { "column": "vs_slo_pct", "dir": "asc" }, "filters": [
                { "column": "health_signal", "kind": "pills", "label": "Status" },
                { "column": "service", "kind": "search", "label": "Search", "also_columns": ["owner"] }
            ], "columns": [
                { "key": "service", "label": "Service", "format": "mono" },
                { "key": "owner", "label": "Team" },
                { "key": "p99_ms", "label": "p99 (ms)", "format": "number:2" },
                { "key": "vs_slo_pct", "label": "Vs SLO", "format": "percent:1", "tone_rule": { "lt": 0.0, "tone": "emerald", "gt": 0.3, "tone_hi": "rose" } },
                { "key": "health_signal", "label": "Status", "format": "badge", "badge_map": {
                    "IDLE_FAST": { "label": "Idle · Fast", "tone": "emerald" },
                    "SLO_BREACH": { "label": "SLO · Breach", "tone": "rose" },
                    "HEALTHY_ZONE": { "label": "Healthy Zone", "tone": "slate" },
                    "MISSING_SAMPLE": { "label": "Missing Sample", "tone": "amber" }
                }}
            ]},
            { "id": "latency_gap_chart", "type": "chart", "query": "main", "title": "Latency Gap vs SLO Target", "chart_type": "bar", "x_field": "service", "y_field": "vs_slo_pct", "color_by_sign": true, "ref_lines": [{ "value": 0.0, "label": "SLO Target", "tone": "slate", "style": "dashed" }] }
        ],
        "detail_drawer": {
            "query": "main",
            "title_column": "owner",
            "subtitle_column": "service",
            "ref_link": { "workstream_column": "workstream_slug", "ref_id_column": "ref_id" },
            "memory_key_column": "memory_key",
            "actions": [
                { "when": { "column": "health_signal", "eq": "SLO_BREACH" }, "kind": "copy_prompt", "label": "Copy Investigation Prompt", "template": "Investigate {{service}} ({{owner}}) at p99 {{p99_ms}}ms vs slo_high_ms {{slo_high_ms}}ms." }
            ]
        }
    })
}

pub fn view_v1_schema_doc(include_example: bool) -> Value {
    let mut doc = json!({
        "tier": VIEW_TIER_V1,
        "schema_v": 1,
        "uri_formats": [
            "view://shared/<domain>/<name>",
            "@shared/<domain>/<name>",
            "view://ws/<workstream_slug>/<name>",
            "@ws/<name>"
        ],
        "root_fields": {
            "schema_v": "1 (required)",
            "title": "optional string",
            "description": "optional string",
            "category": "optional hierarchical category path (e.g. 'Engineering/Benchmarks', 1..=4 levels) for the Workbench Views Smart Categories tree",
            "mount": "'nav' (top-bar Views) | 'ws' (Workstream sub-tab)",
            "inputs": "{ <sql_alias>: 'data://shared/<domain>/<table>' | 'data://ws/<slug>/<table>[@vN]' } (required, non-empty)",
            "queries": "{ <query_name>: { sql, max_rows?: 1..2000, base_coverage?: { input, where_eq? }, assertions?: [{ id, label?, description?, severity?: 'error'|'warn', target?: '__result'|<input_alias>, rule }] } } (1..8 queries)",
            "blocks": "[ assertion_banner | kpi_strip | data_table | chart ] (1..12 blocks; each supports optional span: 1|2 for responsive 2-col desktop grid; data_table supports optional default_collapsed: bool)",
            "chart_block": "chart supports chart_type: 'bar'|'hbar'|'line'|'area'|'kpi'|'composed', tone/tone_column/tone_rule/color_by_sign, group_by/group_label_column/subtitle_column, layers (1..6 of bar|line|area|ohlc), ref_lines / ref_lines_query, regions / regions_query, shared-X sub_pane, and shared-Y marginal_y histogram",
            "detail_drawer": "optional { query, title_column, subtitle_column?, ref_link?: { workstream_column, ref_id_column }, memory_key_column?, actions?: [{ when?: { column, eq }, kind: 'copy_prompt', label, template }] }"
        },
        "assertion_rules": [
            { "type": "min_rows", "value": 1 },
            { "type": "max_null_ratio", "column": "<col>", "max_ratio": 0.0 },
            { "type": "unique_keys", "columns": ["<col>"] },
            { "type": "sql_scalar_assert", "sql": "SELECT COUNT(*) FROM __result WHERE ...", "op": "==", "value": 0 },
            { "type": "freshness_max_hours", "column": "<rfc3339_col>", "max_hours": 24.0 }
        ],
        "column_formats": ["text", "mono", "date", "datetime", "number:0..6", "percent:0..4", "badge"],
        "tones": ["slate", "indigo", "emerald", "amber", "rose"],
        "scaffold_tip": "Run `chaosfold view scaffold <data_uri...> --mount ws|nav` to generate a visual-first draft view_v1 spec, then refine its title, SQL aggregations, and charts before `chaosfold view put`."
    });
    if include_example {
        doc.as_object_mut()
            .expect("schema object")
            .insert("example".into(), view_v1_example_spec());
    }
    doc
}
