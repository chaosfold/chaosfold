#!/usr/bin/env python3
"""Canonical tiered Rust LLVM coverage evaluator.

Consumes a single workspace LLVM summary JSON produced by either:
  - `cargo llvm-cov ... --json --summary-only --output-path <json>`
  - `llvm-cov export --summary-only ... > <json>`

Enforces:
  1. Complete authoritative workspace package & production target-root enumeration via
     `cargo metadata` (fail on unclassified, stale, or unlisted first-party manifests).
  2. Strict LLVM counter validation (`0 <= covered <= count`, integer-only, non-zero
     lines AND functions for every governed package) and canonical path provenance.
  3. Complete on-disk enumeration of executable source files matching
     `critical_100_prefixes` across all governed production source roots, requiring
     EVERY executable sentinel file individually to have non-zero line & function
     counts and 100.0% individual line & function coverage before aggregation.
  4. Processing of all LLVM `data` entries with duplicate/malformed rejection.
"""

import json
import os
import re
import subprocess
import sys
import tempfile


PROD_TARGET_KINDS = {"lib", "rlib", "cdylib", "dylib", "staticlib", "proc-macro", "bin"}


def canonical_rel_if_inside(raw_path: str, root_dir: str):
    """Return repo-relative POSIX path ONLY if raw_path resolves inside root_dir."""
    root_norm = os.path.normpath(root_dir).replace("\\", "/").rstrip("/")
    root_real = os.path.realpath(root_dir).replace("\\", "/").rstrip("/")
    raw_norm = os.path.normpath(raw_path).replace("\\", "/")
    raw_real = os.path.realpath(raw_path).replace("\\", "/")

    for candidate, base in ((raw_real, root_real), (raw_norm, root_norm)):
        prefix = base + "/"
        if candidate.startswith(prefix):
            return candidate[len(prefix) :]
        if candidate == base:
            return ""
    return None


def pct(covered: int, total: int) -> float:
    return 100.0 if total == 0 else (covered * 100.0) / total


def is_excluded_test_rel(rel: str) -> bool:
    parts = rel.split("/")
    return rel.endswith("_tests.rs") or "/tests/" in rel or parts[-1] == "tests.rs"


def derive_coverage_key(pkg_name: str, dir_rel: str) -> str:
    parts = dir_rel.split("/")
    if len(parts) == 2 and parts[0] == "crates" and parts[1]:
        return parts[1]
    return pkg_name


def find_unlisted_manifests(root_dir: str, ws_manifests: set) -> list:
    unlisted = []
    for top in ("crates", "tools"):
        base = os.path.join(root_dir, top)
        if not os.path.isdir(base):
            continue
        for name in sorted(os.listdir(base)):
            manifest = os.path.join(base, name, "Cargo.toml")
            if os.path.isfile(manifest):
                rel = f"{top}/{name}/Cargo.toml"
                if rel not in ws_manifests:
                    unlisted.append(rel)
    return sorted(unlisted)


def load_workspace_inventory(root_dir: str, locked: bool = True) -> tuple:
    """Enumerate governed workspace packages & prod roots via `cargo metadata`."""
    cmd = ["cargo", "metadata", "--format-version", "1", "--no-deps"]
    if locked and os.path.isfile(os.path.join(root_dir, "Cargo.lock")):
        cmd.append("--locked")
    proc = subprocess.run(
        cmd,
        cwd=root_dir,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"cargo metadata failed (exit {proc.returncode}): {proc.stderr.strip()}"
        )
    meta = json.loads(proc.stdout)
    ws_ids = set(meta.get("workspace_members") or [])
    packages = []
    seen_keys = {}
    ws_manifests = set()
    for pkg in meta.get("packages") or []:
        if pkg.get("id") not in ws_ids:
            continue
        manifest_path = pkg.get("manifest_path", "")
        manifest_rel = canonical_rel_if_inside(manifest_path, root_dir)
        if manifest_rel:
            ws_manifests.add(manifest_rel)
        pkg_dir = os.path.dirname(manifest_path)
        dir_rel = canonical_rel_if_inside(pkg_dir, root_dir) or os.path.normpath(pkg_dir)
        src_abs = os.path.join(pkg_dir, "src")
        src_rel = canonical_rel_if_inside(src_abs, root_dir) if os.path.isdir(src_abs) else None

        prod_roots = set()
        if src_rel:
            prod_roots.add(src_rel)
        for target in pkg.get("targets") or []:
            kinds = set(target.get("kind") or [])
            if kinds & PROD_TARGET_KINDS:
                t_rel = canonical_rel_if_inside(target.get("src_path", ""), root_dir)
                if t_rel:
                    t_dir = os.path.dirname(t_rel).replace("\\", "/")
                    if t_dir and (not src_rel or (t_dir != src_rel and not t_dir.startswith(src_rel + "/"))):
                        prod_roots.add(t_dir)

        pkg_name = pkg["name"]
        cov_key = derive_coverage_key(pkg_name, dir_rel)
        if cov_key in seen_keys:
            raise RuntimeError(
                f"duplicate coverage_key '{cov_key}' for '{seen_keys[cov_key]}' and '{pkg_name}'"
            )
        seen_keys[cov_key] = pkg_name
        packages.append(
            {
                "name": pkg_name,
                "dir_rel": dir_rel,
                "src_rel": src_rel,
                "prod_source_roots": sorted(prod_roots),
                "coverage_key": cov_key,
            }
        )
    packages.sort(key=lambda p: (p["dir_rel"], p["name"]))
    unlisted = find_unlisted_manifests(root_dir, ws_manifests)
    return packages, unlisted


def split_top_level_args(text: str) -> list:
    parts = []
    buf = []
    depth = 0
    in_str = False
    esc = False
    for ch in text:
        if in_str:
            buf.append(ch)
            if esc:
                esc = False
            elif ch == "\\":
                esc = True
            elif ch == '"':
                in_str = False
            continue
        if ch == '"':
            in_str = True
            buf.append(ch)
        elif ch == "(":
            depth += 1
            buf.append(ch)
        elif ch == ")":
            depth = max(0, depth - 1)
            buf.append(ch)
        elif ch == "," and depth == 0:
            item = "".join(buf).strip()
            if item:
                parts.append(item)
            buf = []
        else:
            buf.append(ch)
    tail = "".join(buf).strip()
    if tail:
        parts.append(tail)
    return parts


def eval_cfg_test_expr(expr: str) -> bool:
    s = expr.strip()
    if s == "test":
        return True
    m_all = re.match(r"^all\s*\((.*)\)$", s, re.S)
    if m_all:
        return any(eval_cfg_test_expr(p) for p in split_top_level_args(m_all.group(1)))
    m_any = re.match(r"^any\s*\((.*)\)$", s, re.S)
    if m_any:
        items = split_top_level_args(m_any.group(1))
        return bool(items) and all(eval_cfg_test_expr(p) for p in items)
    return False


def is_test_only_cfg_attr_body(attr_body: str) -> bool:
    m = re.match(r"^\s*cfg\s*\((.*)\)\s*$", attr_body, re.S)
    if not m:
        return False
    return eval_cfg_test_expr(m.group(1))


def strip_rust_comments_strings_and_tests(source: str) -> str:
    """Lexically strip comments, strings, char literals, and proven test-only `#[cfg(...)]` items."""
    out = []
    n = len(source)
    i = 0

    def skip_ws_and_comments(pos: int) -> int:
        while pos < n:
            if source[pos].isspace():
                pos += 1
            elif source.startswith("//", pos):
                nl = source.find("\n", pos)
                pos = n if nl == -1 else nl + 1
            elif source.startswith("/*", pos):
                depth = 1
                pos += 2
                while pos < n and depth > 0:
                    if source.startswith("/*", pos):
                        depth += 1
                        pos += 2
                    elif source.startswith("*/", pos):
                        depth -= 1
                        pos += 2
                    else:
                        pos += 1
            else:
                break
        return pos

    def skip_string(pos: int) -> int:
        if source[pos] == '"':
            pos += 1
            while pos < n:
                if source[pos] == "\\":
                    pos += 2
                elif source[pos] == '"':
                    return pos + 1
                else:
                    pos += 1
            return n
        return pos

    def try_char_literal(pos: int):
        j = pos
        if j < n and source[j] == "b" and j + 1 < n and source[j + 1] == "'":
            j += 1
        if j >= n or source[j] != "'":
            return None
        if j + 1 >= n:
            return None
        if source[j + 1] == "\\":
            k = j + 2
            while k < n and k < j + 16 and source[k] not in ("'", "\n"):
                k += 1
            return k + 1 if k < n and source[k] == "'" else None
        if j + 2 < n and source[j + 1] not in ("'", "\n") and source[j + 2] == "'":
            return j + 3
        return None

    def try_raw_string(pos: int):
        j = pos
        if j < n and source[j] in ("b", "c"):
            j += 1
        if j >= n or source[j] != "r":
            return None
        j += 1
        hashes = 0
        while j < n and source[j] == "#":
            hashes += 1
            j += 1
        if j >= n or source[j] != '"':
            return None
        j += 1
        closer = '"' + ("#" * hashes)
        end = source.find(closer, j)
        return n if end == -1 else end + len(closer)

    def skip_non_code(pos: int):
        if source.startswith("//", pos):
            nl = source.find("\n", pos)
            return n if nl == -1 else nl + 1
        if source.startswith("/*", pos):
            return skip_ws_and_comments(pos)
        rs = try_raw_string(pos)
        if rs is not None:
            return rs
        cl = try_char_literal(pos)
        if cl is not None:
            return cl
        if source[pos] == '"':
            return skip_string(pos)
        return None

    def skip_balanced_brackets(pos: int, open_ch: str, close_ch: str) -> int:
        if pos >= n or source[pos] != open_ch:
            return pos
        depth = 1
        pos += 1
        while pos < n and depth > 0:
            nxt = skip_non_code(pos)
            if nxt is not None:
                pos = nxt
                continue
            if source[pos] == open_ch:
                depth += 1
            elif source[pos] == close_ch:
                depth -= 1
            pos += 1
        return pos

    def skip_item_after_attr(pos: int) -> int:
        while pos < n:
            pos = skip_ws_and_comments(pos)
            if pos + 1 < n and source[pos] == "#" and source[pos + 1] == "[":
                pos = skip_balanced_brackets(pos + 1, "[", "]")
                continue
            break
        paren_depth = bracket_depth = brace_depth = 0
        while pos < n:
            nxt = skip_non_code(pos)
            if nxt is not None:
                pos = nxt
                continue
            ch = source[pos]
            if ch == "(":
                paren_depth += 1
            elif ch == ")":
                paren_depth = max(0, paren_depth - 1)
            elif ch == "[":
                bracket_depth += 1
            elif ch == "]":
                bracket_depth = max(0, bracket_depth - 1)
            elif ch == "{":
                brace_depth += 1
            elif ch == "}":
                brace_depth = max(0, brace_depth - 1)
                if brace_depth == 0 and paren_depth == 0 and bracket_depth == 0:
                    return pos + 1
            elif ch == ";" and brace_depth == 0 and paren_depth == 0 and bracket_depth == 0:
                return pos + 1
            pos += 1
        return n

    while i < n:
        if source.startswith("//", i):
            nl = source.find("\n", i)
            i = n if nl == -1 else nl + 1
            out.append("\n")
            continue
        if source.startswith("/*", i):
            i = skip_ws_and_comments(i)
            out.append(" ")
            continue
        if i + 1 < n and source[i] == "#" and source[i + 1] == "[":
            attr_end = skip_balanced_brackets(i + 1, "[", "]")
            attr_body = source[i + 2 : attr_end - 1]
            if is_test_only_cfg_attr_body(attr_body):
                i = skip_item_after_attr(attr_end)
                out.append("\n")
                continue
        rs = try_raw_string(i)
        if rs is not None:
            i = rs
            out.append('""')
            continue
        cl = try_char_literal(i)
        if cl is not None:
            i = cl
            out.append("''")
            continue
        if source[i] == '"':
            i = skip_string(i)
            out.append('""')
            continue
        out.append(source[i])
        i += 1
    return "".join(out)


def file_has_prod_fn(source: str) -> bool:
    cleaned = strip_rust_comments_strings_and_tests(source)
    return re.search(r"\bfn\s+(?:r#)?[^\W\d]\w*\b", cleaned, re.UNICODE) is not None


def pkg_prod_roots(pkg: dict) -> list:
    roots = pkg.get("prod_source_roots")
    if roots:
        return list(roots)
    return [pkg["src_rel"]] if pkg.get("src_rel") else []


def enumerate_disk_sentinel_files(root_dir: str, critical_prefixes: list, inventory: list) -> dict:
    disk_all = {pref: [] for pref in critical_prefixes}
    disk_exec = {pref: [] for pref in critical_prefixes}
    src_roots = sorted({r for pkg in inventory for r in pkg_prod_roots(pkg)})

    for src_rel in src_roots:
        src_abs = os.path.join(root_dir, src_rel)
        if not os.path.isdir(src_abs):
            continue
        for dirpath, _, filenames in os.walk(src_abs):
            for fn in sorted(filenames):
                if not fn.endswith(".rs"):
                    continue
                abs_path = os.path.join(dirpath, fn)
                rel = canonical_rel_if_inside(abs_path, root_dir)
                if not rel or is_excluded_test_rel(rel):
                    continue
                matched_prefs = [p for p in critical_prefixes if rel.startswith(p)]
                if not matched_prefs:
                    continue
                with open(abs_path, "r", encoding="utf-8") as fp:
                    has_fn = file_has_prod_fn(fp.read())
                for pref in matched_prefs:
                    disk_all[pref].append(rel)
                    if has_fn:
                        disk_exec[pref].append(rel)
    return {
        pref: (sorted(disk_all[pref]), sorted(disk_exec[pref]))
        for pref in critical_prefixes
    }


def parse_counter_pair(obj, label: str, rel: str, errors: list):
    if not isinstance(obj, dict):
        errors.append(f"LLVM coverage JSON '{rel}' missing {label} summary object")
        return None
    covered = obj.get("covered")
    count = obj.get("count")
    if type(covered) is not int or type(count) is not int:
        errors.append(
            f"LLVM coverage JSON '{rel}' has non-integer {label} counters (covered={covered!r}, count={count!r})"
        )
        return None
    if covered < 0 or count < 0 or covered > count:
        errors.append(
            f"LLVM coverage JSON '{rel}' has invalid {label} counters (covered={covered}, count={count})"
        )
        return None
    return covered, count


def evaluate_coverage(
    report: dict,
    root_dir: str,
    policy: dict,
    quiet: bool = False,
    inventory: list = None,
    unlisted_manifests: list = None,
):
    def log(msg: str):
        if not quiet:
            print(msg)

    errors = []
    failed_file_paths = []
    advisory_uncovered = []

    data_entries = report.get("data")
    if not isinstance(data_entries, list) or not data_entries:
        return ["LLVM coverage JSON contains no data entries."], []

    crate_floors = policy["crate_floors"]
    critical_prefixes = policy["critical_100_prefixes"]

    if inventory is None:
        try:
            inventory, discovered_unlisted = load_workspace_inventory(root_dir)
            if unlisted_manifests is None:
                unlisted_manifests = discovered_unlisted
        except Exception as exc:
            return [f"failed to enumerate workspace packages via cargo metadata: {exc}"], []

    if unlisted_manifests:
        errors.append(
            "unlisted first-party manifest(s) excluded from Cargo workspace: "
            + ", ".join(unlisted_manifests)
        )

    if not inventory:
        errors.append("failed to enumerate workspace packages from cargo metadata")
    else:
        ws_set = {pkg["coverage_key"] for pkg in inventory}
        policy_set = set(crate_floors.keys())
        unclassified = sorted(ws_set - policy_set)
        stale = sorted(policy_set - ws_set)
        if unclassified:
            errors.append(
                "unclassified workspace package(s) missing from coverage-policy.json: "
                + ", ".join(unclassified)
            )
        if stale:
            errors.append(
                "stale package(s) in coverage-policy.json not present in cargo metadata: "
                + ", ".join(stale)
            )

    src_prefix_to_key = []
    for pkg in inventory:
        for root_rel in pkg_prod_roots(pkg):
            src_prefix_to_key.append((root_rel.rstrip("/") + "/", pkg["coverage_key"]))
    src_prefix_to_key.sort(key=lambda pair: -len(pair[0]))

    all_files = []
    for entry_idx, entry in enumerate(data_entries):
        if not isinstance(entry, dict):
            errors.append(f"LLVM coverage JSON data[{entry_idx}] is not an object")
            continue
        entry_files = entry.get("files")
        if not isinstance(entry_files, list):
            errors.append(f"LLVM coverage JSON data[{entry_idx}].files is missing or not a list")
            continue
        all_files.extend(entry_files)

    if not all_files:
        return errors or ["LLVM coverage JSON contains 0 files."], []

    disk_sentinels = enumerate_disk_sentinel_files(root_dir, critical_prefixes, inventory)

    crate_stats = {
        crate: {"lc": 0, "lt": 0, "fc": 0, "ft": 0, "files": []}
        for crate in crate_floors
    }
    critical_matches = {pref: [] for pref in critical_prefixes}
    unknown_json_files = []
    seen_rel_files = set()

    total_lc = total_lt = total_fc = total_ft = 0

    for fi in all_files:
        if not isinstance(fi, dict) or not isinstance(fi.get("filename"), str):
            errors.append("LLVM coverage JSON contains malformed file entry without string filename")
            continue
        rel = canonical_rel_if_inside(fi["filename"], root_dir)
        if rel is None:
            continue
        if is_excluded_test_rel(rel):
            continue

        matched_key = None
        for prefix, cov_key in src_prefix_to_key:
            if rel.startswith(prefix):
                matched_key = cov_key
                break
        if matched_key is None:
            parts = rel.split("/")
            if len(parts) >= 3 and parts[0] in ("crates", "tools") and rel.endswith(".rs"):
                unknown_json_files.append(rel)
            continue

        if rel in seen_rel_files:
            errors.append(f"duplicate LLVM coverage JSON entry for '{rel}'")
            continue
        seen_rel_files.add(rel)

        if matched_key not in crate_stats:
            unknown_json_files.append(rel)
            continue

        summary = fi.get("summary")
        if not isinstance(summary, dict):
            errors.append(f"LLVM coverage JSON entry for '{rel}' missing summary object")
            continue
        lpair = parse_counter_pair(summary.get("lines"), "lines", rel, errors)
        fpair = parse_counter_pair(summary.get("functions"), "functions", rel, errors)
        if lpair is None or fpair is None:
            continue
        lc, lt = lpair
        fc, ft = fpair

        st = crate_stats[matched_key]
        st["lc"] += lc
        st["lt"] += lt
        st["fc"] += fc
        st["ft"] += ft
        st["files"].append((rel, fi["filename"], lc, lt, fc, ft))

        total_lc += lc
        total_lt += lt
        total_fc += fc
        total_ft += ft

        for pref in critical_prefixes:
            if rel.startswith(pref):
                critical_matches[pref].append((rel, fi["filename"], lc, lt, fc, ft))

    if unknown_json_files:
        errors.append(
            "LLVM coverage JSON includes unclassified governed source file(s): "
            + ", ".join(sorted(set(unknown_json_files))[:10])
        )

    log(
        f"Rust LLVM coverage totals: lines={pct(total_lc, total_lt):.2f}% ({total_lc}/{total_lt}), "
        f"functions={pct(total_fc, total_ft):.2f}% ({total_fc}/{total_ft})"
    )

    log("Per-crate tiered coverage:")
    for crate_name in sorted(crate_floors):
        floor = crate_floors[crate_name]
        st = crate_stats[crate_name]
        if st["lt"] == 0 or st["ft"] == 0:
            errors.append(
                f"package '{crate_name}' missing instrumented totals in coverage report "
                f"(lines={st['lc']}/{st['lt']}, funcs={st['fc']}/{st['ft']})"
            )
            continue
        lp = pct(st["lc"], st["lt"])
        fp_val = pct(st["fc"], st["ft"])
        status = "OK"
        if lp + 1e-9 < floor["lines"] or fp_val + 1e-9 < floor["functions"]:
            status = "FAIL"
            errors.append(
                f"package '{crate_name}' below floor: lines={lp:.2f}% (need >={floor['lines']:.1f}%), "
                f"funcs={fp_val:.2f}% (need >={floor['functions']:.1f}%)"
            )
            for rel, abs_fn, lc, lt, fc, ft in sorted(st["files"]):
                if lc < lt or fc < ft:
                    failed_file_paths.append(abs_fn)
        else:
            for rel, _, lc, lt, fc, ft in sorted(st["files"]):
                if lc < lt or fc < ft:
                    advisory_uncovered.append((rel, lc, lt, fc, ft))
        log(
            f"  [{status:4s}] {crate_name:20s} lines={lp:6.2f}% ({st['lc']}/{st['lt']}) [>={floor['lines']:.0f}%]  "
            f"funcs={fp_val:6.2f}% ({st['fc']}/{st['ft']}) [>={floor['functions']:.0f}%]"
        )

    log("Critical 100% sentinels:")
    for pref in critical_prefixes:
        all_disk, exec_disk = disk_sentinels[pref]
        matched = critical_matches[pref]
        matched_by_rel = {m[0]: m for m in matched}
        if not all_disk:
            errors.append(f"critical 100% prefix '{pref}' matched 0 source files on disk")
            log(f"  [FAIL] {pref}* matched 0 source files on disk")
            continue
        if not exec_disk:
            errors.append(f"critical 100% prefix '{pref}' matched 0 executable source files on disk")
            log(f"  [FAIL] {pref}* matched 0 executable source files on disk")
            continue

        sentinel_file_failed = False
        for rel in exec_disk:
            entry = matched_by_rel.get(rel)
            if entry is None:
                sentinel_file_failed = True
                errors.append(
                    f"critical sentinel file '{rel}' (prefix '{pref}') missing from LLVM coverage JSON"
                )
                continue
            _, abs_fn, flc, flt, ffc, fft = entry
            if flt <= 0 or fft <= 0:
                sentinel_file_failed = True
                errors.append(
                    f"critical sentinel file '{rel}' (prefix '{pref}') has zero instrumented counts "
                    f"(lines={flc}/{flt}, funcs={ffc}/{fft})"
                )
                failed_file_paths.append(abs_fn)
            elif flc != flt or ffc != fft:
                sentinel_file_failed = True
                errors.append(
                    f"critical sentinel file '{rel}' (prefix '{pref}') below 100%: "
                    f"lines={flc}/{flt} ({pct(flc, flt):.2f}%), funcs={ffc}/{fft} ({pct(ffc, fft):.2f}%)"
                )
                failed_file_paths.append(abs_fn)

        if not matched:
            errors.append(f"critical 100% prefix '{pref}' matched 0 files in LLVM coverage JSON")
            log(f"  [FAIL] {pref}* matched 0 files in LLVM JSON")
            continue
        lc = sum(m[2] for m in matched)
        lt = sum(m[3] for m in matched)
        fc = sum(m[4] for m in matched)
        ft = sum(m[5] for m in matched)
        lp = pct(lc, lt)
        fp_val = pct(fc, ft)
        ok = (lc == lt) and (fc == ft) and lt > 0 and ft > 0 and not sentinel_file_failed
        log(
            f"  [{'OK  ' if ok else 'FAIL'}] {pref}* ({len(matched)}/{len(exec_disk)} exec file(s)) "
            f"lines={lp:6.2f}% ({lc}/{lt}) funcs={fp_val:6.2f}% ({fc}/{ft})"
        )
        if not sentinel_file_failed and ((lc != lt) or (fc != ft) or lt == 0 or ft == 0):
            errors.append(
                f"critical sentinel '{pref}*' below 100%: lines={lc}/{lt} ({lp:.2f}%), funcs={fc}/{ft} ({fp_val:.2f}%)"
            )
            for _, abs_fn, flc, flt, ffc, fft in matched:
                if flc < flt or ffc < fft:
                    failed_file_paths.append(abs_fn)

    if advisory_uncovered:
        log(f"Advisory: {len(advisory_uncovered)} non-sentinel file(s) below 100% (within tier floor):")
        for rel, lc, lt, fc, ft in advisory_uncovered[:20]:
            log(f"  {rel}: lines={lc}/{lt} ({pct(lc, lt):.2f}%), funcs={fc}/{ft} ({pct(fc, ft):.2f}%)")
        if len(advisory_uncovered) > 20:
            log(f"  ... ({len(advisory_uncovered) - 20} more)")

    return errors, sorted(set(failed_file_paths))


def run_self_tests() -> None:
    """Built-in self-test verifying cfg recursion, char/unicode lexing, counter/path provenance, and cargo metadata."""
    assert not file_has_prod_fn(
        'pub const SPECS: &[&str] = &["fn fake()"];\n// fn commented()\n#[cfg(test)]\nmod tests { fn t() {} }\n'
    ), "const-only + cfg(test) module must not be treated as executable prod code"
    assert file_has_prod_fn(
        '#[cfg(any(target_os = "macos", test))]\npub fn mac_guard() -> bool { true }\n'
    ), "cfg(any(target_os = macos, test)) is production code"
    assert file_has_prod_fn(
        "#[cfg(all(any(unix, test, windows)))]\npub fn guard() {}\n"
    ), "cfg(all(any(unix, test, windows))) is production code"
    assert file_has_prod_fn(
        "const Q: char = '\"';\npub fn guard() {}\n"
    ), "char literal quote must not swallow production fn"
    assert file_has_prod_fn("pub fn 試() {}\n"), "Unicode fn identifier must be recognized"
    assert not file_has_prod_fn("#[cfg(any(test, all(unix, test)))]\nfn hidden_test() {}\n")

    with tempfile.TemporaryDirectory() as tmp:
        for rel, body in [
            ("crates/alpha/src/guard/mod.rs", "pub fn verify() -> bool { true }\n"),
            ("crates/alpha/src/guard/specs.rs", 'pub const TABLE: &str = "fn ignored";\n'),
            ("crates/alpha/src/guard/extra.rs", "pub fn extra_check() -> bool { true }\n"),
            ("tools/checker/src/main.rs", "fn main() {}\n"),
        ]:
            full = os.path.join(tmp, rel)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w", encoding="utf-8") as fp:
                fp.write(body)

        inv = [
            {
                "name": "alpha",
                "dir_rel": "crates/alpha",
                "src_rel": "crates/alpha/src",
                "prod_source_roots": ["crates/alpha/src"],
                "coverage_key": "alpha",
            },
            {
                "name": "mini-checker",
                "dir_rel": "tools/checker",
                "src_rel": "tools/checker/src",
                "prod_source_roots": ["tools/checker/src"],
                "coverage_key": "mini-checker",
            },
        ]

        def mk_fi(rel_path: str, lc=10, lt=10, fc=1, ft=1, base=tmp):
            return {
                "filename": os.path.join(base, rel_path),
                "summary": {
                    "lines": {"covered": lc, "count": lt},
                    "functions": {"covered": fc, "count": ft},
                },
            }

        policy_ok = {
            "critical_100_prefixes": ["crates/alpha/src/guard"],
            "crate_floors": {
                "alpha": {"lines": 98.0, "functions": 98.0},
                "mini-checker": {"lines": 90.0, "functions": 90.0},
            },
        }

        # Missing executable sentinel file
        errs, _ = evaluate_coverage(
            {"data": [{"files": [mk_fi("crates/alpha/src/guard/mod.rs"), mk_fi("tools/checker/src/main.rs")]}]},
            tmp,
            policy_ok,
            quiet=True,
            inventory=inv,
            unlisted_manifests=[],
        )
        assert any("guard/extra.rs" in e and "missing from LLVM coverage JSON" in e for e in errs), errs

        # 0/0 executable sentinel MUST fail
        errs, _ = evaluate_coverage(
            {
                "data": [
                    {
                        "files": [
                            mk_fi("crates/alpha/src/guard/mod.rs", 10, 10, 1, 1),
                            mk_fi("crates/alpha/src/guard/extra.rs", 0, 0, 0, 0),
                            mk_fi("tools/checker/src/main.rs", 5, 5, 1, 1),
                        ]
                    }
                ]
            },
            tmp,
            policy_ok,
            quiet=True,
            inventory=inv,
            unlisted_manifests=[],
        )
        assert any("guard/extra.rs" in e and "zero instrumented counts" in e for e in errs), errs

        # Tooling package with 0/0 functions MUST fail
        errs, _ = evaluate_coverage(
            {
                "data": [
                    {
                        "files": [
                            mk_fi("crates/alpha/src/guard/mod.rs"),
                            mk_fi("crates/alpha/src/guard/extra.rs"),
                            mk_fi("tools/checker/src/main.rs", 5, 5, 0, 0),
                        ]
                    }
                ]
            },
            tmp,
            policy_ok,
            quiet=True,
            inventory=inv,
            unlisted_manifests=[],
        )
        assert any("mini-checker" in e and "missing instrumented totals" in e for e in errs), errs

        # Invalid counters covered > count MUST fail
        errs, _ = evaluate_coverage(
            {
                "data": [
                    {
                        "files": [
                            mk_fi("crates/alpha/src/guard/mod.rs"),
                            mk_fi("crates/alpha/src/guard/extra.rs"),
                            mk_fi("tools/checker/src/main.rs", 20, 10, 2, 1),
                        ]
                    }
                ]
            },
            tmp,
            policy_ok,
            quiet=True,
            inventory=inv,
            unlisted_manifests=[],
        )
        assert any("invalid lines counters" in e for e in errs), errs

        # Foreign checkout path MUST NOT satisfy local packages
        errs, _ = evaluate_coverage(
            {
                "data": [
                    {
                        "files": [
                            mk_fi("crates/alpha/src/guard/mod.rs", base="/other/checkout"),
                            mk_fi("crates/alpha/src/guard/extra.rs", base="/other/checkout"),
                            mk_fi("tools/checker/src/main.rs", base="/other/checkout"),
                        ]
                    }
                ]
            },
            tmp,
            policy_ok,
            quiet=True,
            inventory=inv,
            unlisted_manifests=[],
        )
        assert any("missing instrumented totals" in e for e in errs), errs

        # Multi-entry data array succeeds when valid
        report_multi = {
            "data": [
                {"files": [mk_fi("crates/alpha/src/guard/mod.rs"), mk_fi("crates/alpha/src/guard/extra.rs")]},
                {"files": [mk_fi("tools/checker/src/main.rs")]},
            ]
        }
        errs, _ = evaluate_coverage(report_multi, tmp, policy_ok, quiet=True, inventory=inv, unlisted_manifests=[])
        assert not errs, errs

        # Duplicate entry fails
        report_dup = {
            "data": [
                {"files": [mk_fi("crates/alpha/src/guard/mod.rs"), mk_fi("crates/alpha/src/guard/extra.rs")]},
                {"files": [mk_fi("crates/alpha/src/guard/mod.rs"), mk_fi("tools/checker/src/main.rs")]},
            ]
        }
        errs, _ = evaluate_coverage(report_dup, tmp, policy_ok, quiet=True, inventory=inv, unlisted_manifests=[])
        assert any("duplicate LLVM coverage JSON entry" in e for e in errs), errs

        # Unlisted first-party manifest fails
        errs, _ = evaluate_coverage(
            report_multi, tmp, policy_ok, quiet=True, inventory=inv, unlisted_manifests=["crates/rogue/Cargo.toml"]
        )
        assert any("unlisted first-party manifest" in e for e in errs), errs

    # Real end-to-end `cargo metadata` miniature workspace test (single-quoted TOML + nonstandard [[bin]])
    with tempfile.TemporaryDirectory() as tmp:
        with open(os.path.join(tmp, "Cargo.toml"), "w", encoding="utf-8") as fp:
            fp.write("[workspace]\nresolver = \"2\"\nmembers = [\"crates/alpha\", 'crates/extra', 'tools/audit']\n")
        for rel, body in [
            (
                "crates/alpha/Cargo.toml",
                '[package]\nname = "alpha"\nversion = "0.1.0"\nedition = "2021"\n\n[[bin]]\nname = "extra"\npath = "bin/extra.rs"\n',
            ),
            ("crates/alpha/src/lib.rs", "pub fn a() {}\n"),
            ("crates/alpha/bin/extra.rs", "fn main() {}\n"),
            ("crates/extra/Cargo.toml", '[package]\nname = "extra"\nversion = "0.1.0"\nedition = "2021"\n'),
            ("crates/extra/src/lib.rs", "pub fn b() {}\n"),
            ("tools/audit/Cargo.toml", '[package]\nname = "mini-audit"\nversion = "0.1.0"\nedition = "2021"\n'),
            ("tools/audit/src/main.rs", "fn main() {}\n"),
        ]:
            full = os.path.join(tmp, rel)
            os.makedirs(os.path.dirname(full), exist_ok=True)
            with open(full, "w", encoding="utf-8") as fp:
                fp.write(body)

        real_inv, unlisted = load_workspace_inventory(tmp, locked=False)
        keys = [p["coverage_key"] for p in real_inv]
        assert keys == ["alpha", "extra", "mini-audit"], keys
        assert not unlisted, unlisted
        alpha_roots = [p["prod_source_roots"] for p in real_inv if p["coverage_key"] == "alpha"][0]
        assert "crates/alpha/bin" in alpha_roots, f"expected nonstandard bin root, got {alpha_roots}"


def main() -> int:
    run_self_tests()
    if len(sys.argv) == 2 and sys.argv[1] == "--self-test":
        print("check-rust-coverage.py self-tests PASSED.")
        return 0
    if len(sys.argv) < 4:
        print(
            "Usage: check-rust-coverage.py <llvm-summary.json> <repo-root> <policy.json> [fail-files-out]",
            file=sys.stderr,
        )
        return 2

    summary_path, root_dir, policy_path = sys.argv[1], sys.argv[2], sys.argv[3]
    fail_files_out = sys.argv[4] if len(sys.argv) >= 5 else None

    with open(policy_path, "r", encoding="utf-8") as fp:
        policy = json.load(fp)["rust"]
    with open(summary_path, "r", encoding="utf-8") as fp:
        report = json.load(fp)

    errors, dedup_failed = evaluate_coverage(report, root_dir, policy, quiet=False)

    if fail_files_out:
        with open(fail_files_out, "w", encoding="utf-8") as out:
            for p in dedup_failed:
                out.write(p + "\n")

    if errors:
        print("\nFAIL: Tiered Rust coverage policy violated:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print("TIERED RUST COVERAGE GATE PASSED.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
