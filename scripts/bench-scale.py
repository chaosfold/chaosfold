#!/usr/bin/env python3
"""L2 Release UDS macro-benchmark for Chaosfold (100 / 1,000 / 5,000 synthetic notes).

Measures warm UDS latency AND real OS daemon RSS (`rss_mb` / `max_sampled_rss_mb`):
  - navigate init_set (median / P95)
  - locate 1-hit needle, 10-hit broad, 0-hit fallback (median / P95)
  - activation-patching feedback (verifies MemoryGraph CoW Arc sharing cost)
  - lazy multi-table DataFusion SQL (queries small table with unrelated heavy table present)
  - streaming local snapshot compaction + transcript ingest
  - bulk import, OpLog cache-wipe rebuild, and Snapshot+Transcript cache-wipe rebuild

Usage:
  python3 scripts/bench-scale.py <path-to-release-chaosfold> [--write-baseline ./baseline.json] [--compare ./baseline.json]
"""

import http.client
import argparse
import json
import os
import platform
import re
import shutil
import socket
import statistics
import subprocess
import sys
import tempfile
import time


class UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, sock_path: str, timeout: float = 60.0):
        super().__init__("localhost", timeout=timeout)
        self.sock_path = sock_path

    def connect(self):
        s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        s.settimeout(self.timeout)
        s.connect(self.sock_path)
        self.sock = s


def uds_request(sock_path: str, method: str, path: str, body=None):
    conn = UnixHTTPConnection(sock_path)
    payload = json.dumps(body).encode("utf-8") if body is not None else None
    t0 = time.perf_counter()
    conn.request(method, path, body=payload, headers={"Content-Type": "application/json"})
    resp = conn.getresponse()
    raw = resp.read()
    elapsed_ms = (time.perf_counter() - t0) * 1000.0
    conn.close()
    return resp.status, json.loads(raw.decode("utf-8")), elapsed_ms


def sample_pid_rss_mb(pid: int) -> float:
    """Read real process RSS in MiB via /proc/<pid>/status (Linux) or `ps -o rss=` (macOS/BSD)."""
    proc_status = f"/proc/{pid}/status"
    if os.path.exists(proc_status):
        try:
            with open(proc_status, "r", encoding="utf-8") as fp:
                for line in fp:
                    if line.startswith("VmRSS:"):
                        kb = int(line.split()[1])
                        return round(kb / 1024.0, 2)
        except Exception:
            pass
    try:
        out = subprocess.check_output(["ps", "-o", "rss=", "-p", str(pid)], text=True).strip()
        if out:
            return round(int(out) / 1024.0, 2)
    except Exception:
        pass
    return 0.0


def sample_pid_cpu_secs(pid: int) -> float:
    """Read cumulative process CPU time (user + sys) in seconds."""
    try:
        out = subprocess.check_output(["ps", "-o", "cputime=", "-p", str(pid)], text=True).strip()
        if out:
            # Format: [[dd-]hh:]mm:ss[.cc]
            days = 0
            if "-" in out:
                d_str, out = out.split("-", 1)
                days = int(d_str)
            parts = out.split(":")
            secs = float(parts[-1])
            mins = int(parts[-2]) if len(parts) >= 2 else 0
            hrs = int(parts[-3]) if len(parts) >= 3 else 0
            return round(days * 86400 + hrs * 3600 + mins * 60 + secs, 3)
    except Exception:
        pass
    return 0.0


def total_dir_bytes(root: str) -> int:
    total = 0
    if not os.path.isdir(root):
        return 0
    for dirpath, _, filenames in os.walk(root):
        for fn in filenames:
            try:
                total += os.path.getsize(os.path.join(dirpath, fn))
            except OSError:
                pass
    return total


def bench_idle_and_dormant_spaces(bin_path: str, dormant_count: int = 5, idle_secs: float = 5.0):
    """Verify dormant multi-space isolation (cold SQLite) and near-zero idle daemon churn."""
    tmp = tempfile.mkdtemp(dir="/tmp", prefix="cf-l2-idle-")
    daemon = None
    try:
        home = os.path.join(tmp, "home")
        os.makedirs(home, exist_ok=True)
        cfg_lines = ["[sync]", "enabled = false", ""]
        dormant_db_paths = []
        dormant_telemetry_paths = []
        for idx in range(1, dormant_count + 1):
            sp_dir = os.path.join(home, "spaces", f"dormant_{idx}")
            cfg_lines.extend(
                [
                    f"[spaces.dormant_{idx}]",
                    f'label = "Dormant {idx}"',
                    f'root_dir = "{sp_dir}"',
                    "",
                ]
            )
            dormant_db_paths.append(os.path.join(sp_dir, "cache", "index.db"))
            dormant_telemetry_paths.append(os.path.join(sp_dir, "cache", "telemetry.db"))
        with open(os.path.join(home, "config.toml"), "w", encoding="utf-8") as fp:
            fp.write("\n".join(cfg_lines))

        sock_path = os.path.join(home, "run", "daemon.sock")
        daemon = subprocess.Popen(
            [bin_path, "--home", home, "serve", "--http-port", "0"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        wait_for_uds(sock_path)

        st, _, _ = uds_request(sock_path, "GET", "/api/v1/status")
        assert st == 200
        default_telemetry_db = os.path.join(home, "cache", "telemetry.db")
        assert not os.path.exists(
            default_telemetry_db
        ), f"telemetry.db should open lazily, but existed after /status: {default_telemetry_db}"
        store_dir = os.path.join(home, "store")
        bytes_pre_nav = total_dir_bytes(store_dir)
        st, _, _ = uds_request(sock_path, "POST", "/api/v1/memories/navigate", {"scope": "all"})
        assert st == 200
        bytes_post_nav = total_dir_bytes(store_dir)
        assert (
            bytes_post_nav == bytes_pre_nav
        ), f"navigate must not write Control Plane store/oplog: {bytes_pre_nav} -> {bytes_post_nav} bytes"

        rss_before = sample_pid_rss_mb(daemon.pid)
        cpu_before = sample_pid_cpu_secs(daemon.pid)
        bytes_before = total_dir_bytes(store_dir)

        time.sleep(idle_secs)

        rss_after = sample_pid_rss_mb(daemon.pid)
        cpu_after = sample_pid_cpu_secs(daemon.pid)
        bytes_after = total_dir_bytes(store_dir)
        opened_dormant = sum(1 for p in dormant_db_paths if os.path.exists(p))
        opened_dormant_telemetry = sum(1 for p in dormant_telemetry_paths if os.path.exists(p))

        assert opened_dormant == 0, f"expected 0 dormant spaces opened, got {opened_dormant}"
        assert (
            opened_dormant_telemetry == 0
        ), f"expected 0 dormant telemetry DBs opened, got {opened_dormant_telemetry}"
        assert (
            bytes_after == bytes_before
        ), f"unexpected idle store writes: {bytes_before} -> {bytes_after} bytes"
        cpu_delta = round(max(0.0, cpu_after - cpu_before), 3)
        assert cpu_delta <= 0.5, f"excessive idle daemon CPU delta: {cpu_delta}s over {idle_secs}s"

        return {
            "dormant_spaces_configured": dormant_count,
            "dormant_spaces_opened": opened_dormant,
            "dormant_telemetry_opened": opened_dormant_telemetry,
            "idle_window_secs": idle_secs,
            "idle_store_bytes_delta": bytes_after - bytes_before,
            "idle_cpu_delta_s": cpu_delta,
            "idle_rss_before_mb": rss_before,
            "idle_rss_after_mb": rss_after,
            "idle_rss_delta_mb": round(rss_after - rss_before, 2),
        }
    finally:
        stop_proc(daemon)
        stop_home_daemon(os.path.join(tmp, "home"))
        shutil.rmtree(tmp, ignore_errors=True)


def wait_for_uds(sock_path: str, timeout_s: float = 30.0):
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        if os.path.exists(sock_path):
            try:
                st, _, _ = uds_request(sock_path, "GET", "/healthz")
                if st == 200:
                    return
            except Exception:
                pass
        time.sleep(0.05)
    raise RuntimeError(f"Daemon failed to become healthy at {sock_path}")


def percentile(values, p):
    s = sorted(values)
    idx = min(len(s) - 1, max(0, int(round((p / 100.0) * (len(s) - 1)))))
    return s[idx]


def stop_proc(proc):
    if proc is None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
        proc.wait(timeout=5)


def stop_home_daemon(home: str):
    pid_file = os.path.join(home, "run", "daemon.pid")
    if not os.path.exists(pid_file):
        return
    try:
        pid = int(open(pid_file, "r", encoding="utf-8").read().strip())
        os.kill(pid, 15)
        for _ in range(50):
            try:
                os.kill(pid, 0)
                time.sleep(0.05)
            except ProcessLookupError:
                break
    except Exception:
        pass


def wipe_index_db(home: str):
    db_file = os.path.join(home, "cache", "index.db")
    for suffix in ("", "-wal", "-shm"):
        p = db_file + suffix
        if os.path.exists(p):
            os.remove(p)


def seed_tables_and_bench_sql(sock_path: str, note_count: int):
    heavy_rows = min(note_count * 2, 4000)
    small_batch = [
        {"service": f"svc-{i:02d}", "p99_ms": 110.0 + i, "notes": f"demo-lab metric {i}"}
        for i in range(20)
    ]
    st, small_res, _ = uds_request(
        sock_path,
        "POST",
        "/api/v1/data/manage",
        {
            "action": "put",
            "target": "data://shared/bench/small_metrics",
            "format": "jsonl",
            "content": "\n".join(json.dumps(row) for row in small_batch),
            "title": "small_metrics",
            "role": "intermediate",
        },
    )
    assert st == 200 and small_res["row_count"] == 20
    small_tbl = small_res["sql_table"]

    heavy_batch = [
        {
            "service": f"archive-{i:04d}",
            "p99_ms": 150.0 + (i % 200),
            "notes": f"demo-lab heavy row {i} service_metrics payload",
        }
        for i in range(heavy_rows)
    ]
    st, heavy_res, _ = uds_request(
        sock_path,
        "POST",
        "/api/v1/data/manage",
        {
            "action": "put",
            "target": "data://shared/bench/heavy_archive",
            "format": "jsonl",
            "content": "\n".join(json.dumps(row) for row in heavy_batch),
            "title": "heavy_archive",
            "role": "intermediate",
        },
    )
    assert st == 200 and heavy_res["row_count"] == heavy_rows

    sql_ms = []
    for _ in range(15):
        st, res, dt = uds_request(
            sock_path,
            "POST",
            "/api/v1/query",
            {
                "action": "query_sql",
                "sql": f"SELECT service, p99_ms FROM {small_tbl} ORDER BY p99_ms ASC LIMIT 10",
                "limit": 10,
            },
        )
        assert st == 200 and res["row_count"] == 10
        assert res["bound_tables"] == [small_tbl]
        sql_ms.append(dt)
    return sql_ms


def seed_transcript_and_compact(sock_path: str, tmp: str, note_count: int):
    turn_count = min(note_count, 400)
    transcript_path = os.path.join(tmp, "demo_session.jsonl")
    with open(transcript_path, "w", encoding="utf-8") as fp:
        for i in range(turn_count):
            role = "user" if i % 2 == 0 else "assistant"
            row = {
                "role": role,
                "content": f"Turn {i}: verifying service_metrics p99_ms latency budget for demo-lab shard {i % 12}.",
                "timestamp": f"2026-02-12T10:{(i // 60) % 60:02d}:{i % 60:02d}Z",
            }
            fp.write(json.dumps(row) + "\n")

    st, ing, _ = uds_request(
        sock_path,
        "POST",
        "/api/v1/transcripts/ingest",
        {
            "path": transcript_path,
            "host": "generic",
            "session_id": f"ses_bench_{note_count}",
            "cwd": "/Users/demo/demo-lab",
            "repo_root": "/Users/demo/demo-lab",
        },
    )
    assert st == 200 and ing["new_turns"] == turn_count

    st, comp, compact_ms = uds_request(
        sock_path,
        "POST",
        "/api/v1/sync/compact",
        {"local_only": True, "prune_now": False},
    )
    assert st == 200 and comp.get("ok") is True
    return compact_ms


def bench_scale(bin_path: str, note_count: int):
    tmp = tempfile.mkdtemp(prefix=f"cf_l2_{note_count}_")
    daemon = None
    try:
        home = os.path.join(tmp, "home")
        vault = os.path.join(tmp, "vault")
        os.makedirs(home, exist_ok=True)
        os.makedirs(vault, exist_ok=True)

        for f in range(10):
            os.makedirs(os.path.join(vault, f"service_{f:02d}"), exist_ok=True)

        needle_idx = note_count // 2
        for i in range(note_count):
            folder = f"service_{i % 10:02d}"
            extra = (
                "Special alert threshold needle_latency_canary_742 requires p99_ms below 250ms."
                if i == needle_idx
                else f"Routine deployment runbook entry {i} for service_metrics cluster_{i % 25}."
            )
            content = (
                f"---\n"
                f"title: Service Runbook {i:04d}\n"
                f"description: Operational telemetry note {i:04d} covering latency budgets and rollout checks.\n"
                f"---\n\n"
                f"# Service Runbook {i:04d}\n\n"
                f"{extra}\n"
                f"Requests baseline: {1000 + i} rps, error budget: 0.1%, region: us-east-{i % 4}.\n"
            )
            with open(os.path.join(vault, folder, f"note_{i:04d}.md"), "w", encoding="utf-8") as fp:
                fp.write(content)

        # 1. Start controlled daemon, bulk-import vault, then stop daemon
        sock_path = os.path.join(home, "run", "daemon.sock")
        daemon = subprocess.Popen(
            [bin_path, "--home", home, "serve", "--http-port", "0"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        wait_for_uds(sock_path)

        t_imp = time.perf_counter()
        imp = subprocess.run(
            [
                bin_path, "--home", home, "import", vault,
                "--format", "obsidian", "--scope-id", "project:demo-lab",
                "--folder-routers", "auto", "--json",
            ],
            capture_output=True,
            text=True,
            check=True,
        )
        import_ms = (time.perf_counter() - t_imp) * 1000.0
        imp_report = json.loads(imp.stdout)
        rss_after_import = sample_pid_rss_mb(daemon.pid)
        stop_proc(daemon)
        daemon = None
        stop_home_daemon(home)
        if os.path.exists(sock_path):
            os.remove(sock_path)

        # 2. Full OpLog cache-wipe rebuild time
        wipe_index_db(home)
        t_cold = time.perf_counter()
        daemon = subprocess.Popen(
            [bin_path, "--home", home, "serve", "--http-port", "0"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        wait_for_uds(sock_path)
        cache_rebuild_ms = (time.perf_counter() - t_cold) * 1000.0
        rss_after_rebuild = sample_pid_rss_mb(daemon.pid)

        # Warmup
        needle_key = None
        for _ in range(8):
            st, _, _ = uds_request(sock_path, "POST", "/api/v1/memories/navigate", {"scope": "all"})
            assert st == 200
            st, loc, _ = uds_request(
                sock_path,
                "POST",
                "/api/v1/memories/locate",
                {"query": "needle_latency_canary_742", "limit": 1, "scope": "all"},
            )
            assert st == 200 and len(loc["hits"]) == 1
            needle_key = loc["hits"][0]["key"]

        # Measured 30 iterations per workload
        nav_ms, loc1_ms, loc10_ms, loc0_ms, patch_ms = [], [], [], [], []
        for idx in range(30):
            st, _, dt = uds_request(sock_path, "POST", "/api/v1/memories/navigate", {"scope": "all"})
            assert st == 200
            nav_ms.append(dt)

            st, loc1, dt = uds_request(
                sock_path,
                "POST",
                "/api/v1/memories/locate",
                {"query": "needle_latency_canary_742", "limit": 1, "scope": "all"},
            )
            assert st == 200 and len(loc1["hits"]) == 1
            loc1_ms.append(dt)

            st, loc10, dt = uds_request(
                sock_path,
                "POST",
                "/api/v1/memories/locate",
                {"query": "service_metrics rollout latency", "limit": 10, "scope": "all"},
            )
            assert st == 200 and len(loc10["hits"]) == 10
            loc10_ms.append(dt)

            st, loc0, dt = uds_request(
                sock_path,
                "POST",
                "/api/v1/memories/locate",
                {"query": "nonexistent_canary_xyz_999", "limit": 5, "scope": "all"},
            )
            assert st == 200 and len(loc0["hits"]) == 0
            loc0_ms.append(dt)

            if idx < 15:
                st, _, dt = uds_request(
                    sock_path,
                    "POST",
                    "/api/v1/memories/feedback",
                    {"trace_id": loc1["trace_id"], "outcome": "helpful", "keys": [needle_key]},
                )
                assert st == 200
                patch_ms.append(dt)

        rss_after_queries = sample_pid_rss_mb(daemon.pid)
        telemetry_bytes = sum(
            os.path.getsize(os.path.join(home, "cache", f"telemetry.db{sfx}"))
            for sfx in ("", "-wal", "-shm")
            if os.path.exists(os.path.join(home, "cache", f"telemetry.db{sfx}"))
        )
        assert telemetry_bytes > 0, "expected local telemetry.db after retrieval benchmark"
        assert (
            telemetry_bytes <= 16 * 1024 * 1024
        ), f"telemetry.db exceeded 16 MiB cap: {telemetry_bytes} bytes"
        telemetry_db_kb = round(telemetry_bytes / 1024.0, 1)

        # 3. Lazy multi-table DataFusion SQL + Streaming Snapshot + Transcript ingest
        sql_ms = seed_tables_and_bench_sql(sock_path, note_count)
        rss_after_sql = sample_pid_rss_mb(daemon.pid)

        compact_ms = seed_transcript_and_compact(sock_path, tmp, note_count)
        rss_after_compact = sample_pid_rss_mb(daemon.pid)

        # 4. Snapshot + Transcript FTS cache-wipe rebuild
        stop_proc(daemon)
        daemon = None
        stop_home_daemon(home)
        if os.path.exists(sock_path):
            os.remove(sock_path)
        wipe_index_db(home)

        t_snap = time.perf_counter()
        daemon = subprocess.Popen(
            [bin_path, "--home", home, "serve", "--http-port", "0"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        wait_for_uds(sock_path)
        snapshot_rebuild_ms = (time.perf_counter() - t_snap) * 1000.0
        rss_after_snap_rebuild = sample_pid_rss_mb(daemon.pid)

        rss_samples = [
            rss_after_import,
            rss_after_rebuild,
            rss_after_queries,
            rss_after_sql,
            rss_after_compact,
            rss_after_snap_rebuild,
        ]
        return {
            "notes": note_count,
            "imported_memories": imp_report["memories_created"],
            "import_ms": round(import_ms, 1),
            "cache_rebuild_ms": round(cache_rebuild_ms, 1),
            "snapshot_rebuild_ms": round(snapshot_rebuild_ms, 1),
            "compact_ms": round(compact_ms, 1),
            "navigate_p50_ms": round(statistics.median(nav_ms), 2),
            "navigate_p95_ms": round(percentile(nav_ms, 95), 2),
            "locate_1hit_p50_ms": round(statistics.median(loc1_ms), 2),
            "locate_1hit_p95_ms": round(percentile(loc1_ms, 95), 2),
            "locate_10hit_p50_ms": round(statistics.median(loc10_ms), 2),
            "locate_10hit_p95_ms": round(percentile(loc10_ms, 95), 2),
            "locate_0hit_p50_ms": round(statistics.median(loc0_ms), 2),
            "locate_0hit_p95_ms": round(percentile(loc0_ms, 95), 2),
            "activation_patch_p50_ms": round(statistics.median(patch_ms), 2),
            "activation_patch_p95_ms": round(percentile(patch_ms, 95), 2),
            "sql_lazy_p50_ms": round(statistics.median(sql_ms), 2),
            "sql_lazy_p95_ms": round(percentile(sql_ms, 95), 2),
            "rss_after_import_mb": rss_after_import,
            "rss_after_rebuild_mb": rss_after_rebuild,
            "rss_after_queries_mb": rss_after_queries,
            "rss_after_sql_mb": rss_after_sql,
            "rss_after_compact_mb": rss_after_compact,
            "rss_after_snap_rebuild_mb": rss_after_snap_rebuild,
            "max_sampled_rss_mb": max(rss_samples),
            "telemetry_db_kb": telemetry_db_kb,
        }
    finally:
        stop_proc(daemon)
        stop_home_daemon(os.path.join(tmp, "home"))
        shutil.rmtree(tmp, ignore_errors=True)


def compare_with_baseline(report, baseline_path):
    with open(baseline_path, "r", encoding="utf-8") as fp:
        base = json.load(fp)
    base_by_notes = {s["notes"]: s for s in base.get("scales", [])}
    metrics = [
        "import_ms",
        "cache_rebuild_ms",
        "snapshot_rebuild_ms",
        "compact_ms",
        "navigate_p95_ms",
        "locate_10hit_p95_ms",
        "max_sampled_rss_mb",
    ]
    print(f"==> Comparing against baseline: {baseline_path}")
    for cur in report["scales"]:
        n = cur["notes"]
        prev = base_by_notes.get(n)
        if not prev:
            continue
        deltas = []
        for m in metrics:
            if m in cur and m in prev and prev[m]:
                pct = ((cur[m] - prev[m]) / prev[m]) * 100.0
                deltas.append(f"{m}={cur[m]} ({pct:+.1f}%)")
        print(f"  [scale={n}] " + ", ".join(deltas))


def main():
    parser = argparse.ArgumentParser(
        description="Chaosfold scale, latency, and RSS regression benchmark."
    )
    parser.add_argument(
        "positional_bin",
        nargs="?",
        help="Path to the chaosfold release binary (positional alternative to --bin).",
    )
    parser.add_argument(
        "--bin",
        dest="flag_bin",
        help="Path to the chaosfold release binary.",
    )
    parser.add_argument(
        "--idle-only",
        action="store_true",
        help="Run only the idle & dormant-space residency benchmark.",
    )
    parser.add_argument(
        "--write-baseline",
        dest="write_baseline",
        help="Write the JSON benchmark report to this path.",
    )
    parser.add_argument(
        "--compare",
        dest="compare_baseline",
        help="Compare measurements against an existing baseline JSON file.",
    )
    args = parser.parse_args()
    raw_bin = args.flag_bin or args.positional_bin
    if not raw_bin:
        parser.error("chaosfold binary path is required (positional or --bin <path>)")
    bin_path = os.path.abspath(raw_bin)
    idle_only = args.idle_only
    write_path = args.write_baseline
    compare_path = args.compare_baseline

    raw_ver = subprocess.check_output([bin_path, "--version"], text=True).strip()
    # Strip trailing `(<git_sha>)` so committed baselines stay independent of local commit SHAs
    ver = re.sub(r"\s+\([0-9a-f]{7,40}\)$", "", raw_ver)
    idle_res = bench_idle_and_dormant_spaces(bin_path)
    print(f"[L2 idle_dormancy] {json.dumps(idle_res)}", flush=True)
    if idle_only:
        return 0

    scales = []
    for n in (100, 1000, 5000):
        res = bench_scale(bin_path, n)
        print(f"[L2 scale={n}] {json.dumps(res)}", flush=True)
        scales.append(res)

    report = {
        "schema_version": 2,
        "binary_version": ver,
        "os": platform.system().lower(),
        "arch": platform.machine().lower(),
        "iterations_per_workload": 30,
        "idle_dormancy": idle_res,
        "scales": scales,
    }
    if compare_path:
        compare_with_baseline(report, compare_path)
    if write_path:
        os.makedirs(os.path.dirname(os.path.abspath(write_path)), exist_ok=True)
        with open(write_path, "w", encoding="utf-8") as fp:
            json.dump(report, fp, indent=2)
            fp.write("\n")
        print(f"Wrote L2 baseline to {write_path}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
