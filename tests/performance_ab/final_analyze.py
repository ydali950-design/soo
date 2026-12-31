"""Offline verification of one 30 s × 3 round full + paced soga/soo capture.

See final_analyze.md for the explicit inventory and offline verification commands.
No binaries or runner modules are executed.
"""
import argparse
import hashlib
import json
from pathlib import Path, PurePosixPath
from statistics import mean, median

import factor_analyze as factor
from factor_analyze import close, digest, integer, number, percentile, require, verify_full, verify_paced

MODES = ("full", "paced")
PROTOCOLS = ("vmess", "ssr")
SIDES = ("soga", "soo")
DIRECTIONS = ("U", "D")
TOOLS = ("run.py", "paced_run.py", "load.go", "paced.go")
ELFS = (*SIDES, "mihomo", "load", "paced")
ROUNDS = (1, 2, 3)
SECONDS = 30
ORDER = [(f"{protocol}-{i}-{side}", protocol, i, side)
         for protocol in PROTOCOLS for i in ROUNDS
         for side in (SIDES if i % 2 else SIDES[::-1])]


def filenames(mode):
    yield from ("manifest.json", "status.json", "results.json")
    for label in ["direct"] + [entry[0] for entry in ORDER]:
        for name in ("result.json", "U-samples.json", "D-samples.json"):
            yield f"{label}/{name}"
        if label != "direct":
            yield f"{label}/server.conf"
            yield f"{label}/client.json"
        if mode == "paced":
            yield f"{label}/paced-result.json"


def parse(raw):
    def unique(items):
        obj = dict(items)
        require(len(obj) == len(items), "duplicate_json_key")
        return obj

    def invalid(_):
        raise ValueError("nonfinite_json_number")

    return json.loads(raw, object_pairs_hook=unique, parse_constant=invalid)


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def source_sha(value):
    require(isinstance(value, str) and len(value) == 40 and
            all(c in "0123456789abcdef" for c in value), "source_sha")
    return value


def raw_file(root, relative):
    path = root / relative
    require(path.is_relative_to(root) and path.is_file() and path.resolve() == path,
            "missing_or_indirect_input:" + relative)
    return path.read_bytes()


def descriptors(items, names, check_files=False):
    require(len(items) == len(names) and {name for name, _, _ in items} == set(names),
            "identity_roles")
    result = {}
    for name, path, expected in items:
        require(PurePosixPath(path).is_absolute() and ".." not in PurePosixPath(path).parts,
                "identity_absolute_path")
        result[name] = {"path": path, "sha256": digest(expected)}
        if check_files:
            with Path(path).open("rb") as handle:
                h = hashlib.sha256()
                head = handle.read(4)
                if name in ELFS:
                    require(head == b"\x7fELF", "not_elf:" + name)
                h.update(head)
                for block in iter(lambda: handle.read(1 << 20), b""):
                    h.update(block)
                require(h.hexdigest() == expected, "file_identity:" + name)
    require(len({item["path"] for item in result.values()}) == len(names), "identity_path_collision")
    require(len({item["sha256"] for item in result.values()}) == len(names), "identity_hash_collision")
    return result


def manifest_for(mode, identity):
    return {name: identity["elf"][name] for name in ELFS if name != "paced" or mode == "paced"}


def inventory(args, roots):
    identity = {"source_sha": source_sha(args.source_sha),
                "tools_source_sha": source_sha(args.tools_source_sha),
                "elf": descriptors(args.elf, ELFS, True),
                "tools": descriptors(args.tool, TOOLS, True),
                "evidence": {}}
    for mode, root in roots.items():
        hashes = {}
        for relative in filenames(mode):
            raw = raw_file(root, relative)
            if relative == "manifest.json":
                require(parse(raw) == manifest_for(mode, identity), "inventory_manifest")
            hashes[relative] = sha(raw)
        identity["evidence"][mode] = hashes
    return identity


def check_identity(identity):
    require(set(identity) == {"source_sha", "tools_source_sha", "elf", "tools", "evidence"},
            "identity_keys")
    source_sha(identity["source_sha"])
    source_sha(identity["tools_source_sha"])
    for key, roles in (("elf", ELFS), ("tools", TOOLS)):
        entries = identity[key]
        require(descriptors([(role, v["path"], v["sha256"]) for role, v in entries.items()],
                            roles) == entries, "identity_fields")
    require(set(identity["evidence"]) == set(MODES), "identity_modes")
    for mode in MODES:
        require(set(identity["evidence"][mode]) == set(filenames(mode)), "evidence_scope:" + mode)


class Capture:
    def __init__(self, root, hashes):
        self.root, self.hashes = root, hashes
        self.read_files = set()

    def read(self, relative, binary=False):
        raw = raw_file(self.root, relative)
        require(sha(raw) == digest(self.hashes[relative]), "raw_digest:" + relative)
        self.read_files.add(relative)
        return raw if binary else parse(raw)


def verify_config(capture, run):
    label, protocol, side = run["label"], run["protocol"], run["implementation"]
    raw = capture.read(label + "/server.conf", binary=True)
    require(sha(raw) == digest(run["server_config_sha256"]), "server_config_digest")
    lines = raw.decode("utf-8").splitlines()
    server = dict(line.split("=", 1) for line in lines)
    panel_port = server["webapi_url"].removeprefix("http://127.0.0.1:")
    require(len(server) == len(lines) and server["listen"] == "127.0.0.1" and
            server["webapi_url"] != panel_port and panel_port.isascii() and panel_port.isdecimal() and
            0 < int(panel_port) <= 65535 and
            server["server_type"] == ("v2ray" if protocol == "vmess" else "ssr") and
            server["check_interval"] == server["submit_interval"] == "60" and
            all(server[k] == "false" for k in ("redis_ip_limit_enable", "redis_speed_limit_enable",
                                               "redis_tcp_limit_enable", "proxy_protocol",
                                               "udp_proxy_protocol", "force_proxy_protocol")),
            "common_server_fixture")
    if side == "soo":
        require(server["soo_allow_http_loopback"] == "true" and
                PurePosixPath(server["soo_state_database"]).parts[-2:] == (label, "traffic.sqlite3"),
                "soo_fixture")
    else:
        require(all(server[k] == "0" for k in ("user_conn_limit", "user_tcp_limit",
                                                "user_speed_limit", "node_speed_limit")),
                "soga_fixture")
    client = capture.read(label + "/client.json")
    proxy, = client["proxies"]
    ports = (int(panel_port), integer(client["mixed-port"], "mixed_port", 1),
             integer(proxy["port"], "proxy_port", 1))
    require(max(ports) <= 65535 and len(set(ports)) == 3, "loopback_ports")
    require(client["bind-address"] == proxy["server"] == "127.0.0.1" and
            client["allow-lan"] is False and client["mode"] == "rule" and
            client["rules"] == ["MATCH,test"] and proxy["name"] == "test" and
            proxy["type"] == protocol, "client_fixture")
    if protocol == "vmess":
        require(proxy["cipher"] == run["vmess_cipher"] == "aes-128-gcm" and
                proxy["network"] == "tcp" and proxy["alterId"] == 0 and
                proxy["global-padding"] is run["vmess_padding"] is False and
                proxy["authenticated-length"] is False and proxy["packet-encoding"] == "",
                "vmess_fixture")
    else:
        require(proxy["cipher"] == "chacha20-ietf" and proxy["protocol"] == "auth_aes128_sha1" and
                proxy["obfs"] == "tls1.2_ticket_auth", "ssr_fixture")
    # Static settings must agree across modes and rounds, and clients across both servers.
    del server["webapi_url"]
    server.pop("soo_state_database", None)
    del client["mixed-port"], proxy["port"]
    return server, client


def check_load(phase, seconds, event):
    require(phase["event"] == event and phase["valid"] is True and phase["workers"] == 8 and
            phase["target_seconds"] == seconds and phase["block_failures"] == 0, "invalid_phase")
    integer(phase["block_attempts"], "block_attempts", 1)
    size = integer(phase["verified_bytes"], "verified_bytes", 1)
    elapsed = number(phase["elapsed_seconds"], "elapsed_seconds")
    require(elapsed >= seconds, "short_phase")
    mbps = size * 8 / elapsed / 1e6
    close(phase["mbps"], mbps, "mbps")
    return mbps


def full_stats(run, phase):
    details, pools = verify_full(run, phase)
    attempts = phase["block_attempts"]
    connections = integer(phase["connections"], "connections", 8)
    require(connections * 8 >= attempts and connections <= 8 + (attempts - 1) // 8,
            "full_connection_rotation")
    require(details["loaded_latency_attempts"] <= phase["target_seconds"] * 4, "full_probe_count")
    require(all(values == sorted(values) for values in pools.values()), "full_sample_order")
    del details["idle_first_echo_p95_ms"], pools["idle_first_echo_p95_ms"]
    return details, pools


def paced_stats(phase):
    details, pools = verify_paced(phase, SECONDS)
    require(phase["phase_deadline_seconds"] == SECONDS + 30 and
            integer(phase["connections"], "connections") == 8 * (1 + (phase["blocks_per_worker"] - 1) // 128),
            "paced_fixture_bounds")
    # Go uses integer nanoseconds. Reject a changed tail even at the eligibility boundary.
    ns = round(phase["elapsed_seconds"] * 1e9)
    require(round(phase["measurement_tail_seconds"] * 1e9) == ns - SECONDS * 10**9,
            "paced_tail_nanoseconds")
    padding = number(phase["scheduled_window_padding_seconds"], "padding")
    if padding:
        padding_start = ns - round(padding * 1e9)
        require(round(phase["probes_collected_seconds"] * 1e9) <= padding_start < SECONDS * 10**9,
                "paced_padding_order")
    blocks = phase["block_results"]["samples"]
    require(all(a["finished_ns"] <= b["started_ns"] for a, b in zip(blocks, blocks[8:])),
            "worker_overlap")
    established = phase["established_connection_echo"]["samples"]
    require(all(a[k] <= b[k] for a, b in zip(established, established[1:])
                for k in ("started_ns", "finished_ns")), "established_order")
    for name, prefix in (("block_results", "block"), ("new_connection_first_echo", "new"),
                         ("established_connection_echo", "established")):
        for k in ("failures", "late_over_1ms", "completed_after_nominal_end"):
            details[prefix + "_" + k] = integer(phase[name][k], k)
    details["probe_collection_tail_seconds"] = phase["probe_collection_tail_seconds"]
    details["wall_minus_elapsed_ns"] = (phase["measurement_end_unix_ns"] -
                                       phase["measurement_start_unix_ns"] - ns)
    return details, pools


def meter(phase, samples, roles, hz):
    # The existing factor-only meter requires four roles. A direct control has only two.
    res = phase["resources"]
    ep = res["endpoints"]
    require(integer(ep["clock_ticks_per_second"], "hz", 1) == hz, "clock_tick_change")
    start = number(ep["started_monotonic"], "meter_start")
    end = number(ep["finished_monotonic"], "meter_end")
    elapsed = end - start
    close(res["elapsed_seconds"], elapsed, "meter_elapsed")
    require(elapsed >= phase["elapsed_seconds"], "meter_shorter_than_load")
    require(integer(res["sample_count"], "sample_count", 2) == len(samples), "sample_count")
    times = [0] + [number(s["elapsed"], "sample_time") for s in samples] + [elapsed]
    require(all(a < b for a, b in zip(times, times[1:])), "sample_time_order")
    first, last = ep["processes_first"], ep["processes_last"]
    processes = [first] + [s["processes"] for s in samples] + [last]
    require(all(set(item) == set(roles) for item in [ep["pids"], res["processes"], *processes]),
            "meter_roles")
    require(len(set(ep["pids"].values())) == len(roles), "duplicate_pid")
    a, b = ep["host_first"], ep["host_last"]
    for value in a + b:
        integer(value, "host_ticks")
    require(len(a) == len(b) == 8 and sum(b) > sum(a), "host_counters")
    out = {"meter_elapsed_seconds": elapsed, "clock_ticks_per_second": hz,
           "meter_elapsed_difference_seconds": elapsed - phase["elapsed_seconds"],
           "sample_count": len(samples), "max_sample_gap_seconds": max(y - x for x, y in zip(times, times[1:]))}
    for key, index in (("host_idle_percent", 3), ("host_steal_percent", 7)):
        out[key] = 100 * (b[index] - a[index]) / (sum(b) - sum(a))
        require(0 <= out[key] <= 100, "host_percent")
        close(res[key], out[key], key)
    for role in roles:
        integer(ep["pids"][role], "pid", 1)
        starts = {integer(p[role]["start_ticks"], "start_ticks", 1) for p in processes}
        require(len(starts) == 1, "process_replaced")
        rss = [integer(p[role]["rss_kib"], "rss") for p in processes][1:-1]
        ticks = []
        for p in processes:
            cpu = number(p[role]["cpu_seconds"], "cpu_seconds")
            tick = round(cpu * hz)
            require(cpu == tick / hz, "fractional_tick")
            ticks.append(tick)
        require(ticks == sorted(ticks), "cpu_counter_order")
        delta = ticks[-1] - ticks[0]
        seconds = delta / hz
        out[role + "_cpu_ticks"] = delta
        out[role + "_cpu_seconds_per_gib"] = seconds / (phase["verified_bytes"] / 2**30)
        for key, value in (("cpu_seconds", seconds), ("cpu_percent_one_core", seconds / elapsed * 100),
                           ("rss_mean_mib", mean(rss) / 1024), ("rss_peak_sampled_mib", max(rss) / 1024)):
            close(res["processes"][role][key], value, role + "_" + key)
            out[role + "_" + key] = value
    return out


def continuity(run, previous, seen, direct, paced):
    roles = ("target", "load") if direct else factor.ROLES
    up, down = run["phases"]
    first = up["resources"]["endpoints"]
    if not direct:
        require(integer(run["server_pid"], "server_pid", 1) == first["pids"]["server"],
                "server_pid_mismatch")
    for phase in (up, down):
        ep = phase["resources"]["endpoints"]
        if previous:
            last = previous["resources"]["endpoints"]
            require(last["finished_monotonic"] <= ep["started_monotonic"], "overlapping_windows")
            if paced:
                require(previous["measurement_end_unix_ns"] <= phase["measurement_start_unix_ns"],
                        "wall_clock_order")
        for role in roles:
            start = ep["processes_first"][role]
            identity = (ep["pids"][role], start["start_ticks"])
            if phase is up and (role != "target" or previous is None):
                require(identity not in seen, "reused_process")
                seen.add(identity)
            else:
                old = last["processes_last"][role]
                require(identity == (last["pids"][role], old["start_ticks"]) and
                        old["cpu_seconds"] <= start["cpu_seconds"], "cross_window_process:" + role)
        previous = phase
    return down


def read_mode(capture, identity, mode, settings):
    paced = mode == "paced"
    require(capture.read("manifest.json") == manifest_for(mode, identity), "manifest_identity")
    status = {"state": "complete", "completed": 12}
    if paced:
        status["direct_only"] = False
    require(capture.read("status.json") == status, "incomplete_status")
    results = capture.read("results.json")
    require([run["label"] for run in results] == [item[0] for item in ORDER], "order_AB_BA_AB")
    previous, seen, rows = None, set(), []
    control = capture.read("direct/result.json")
    start = control["phases"][0]["resources"]["endpoints"]["started_monotonic"]
    hz = control["phases"][0]["resources"]["endpoints"]["clock_ticks_per_second"]
    order = [("direct", "direct", 0, "direct"), *ORDER]
    for (label, protocol, i, side), run in zip(order, [control, *results]):
        direct = label == "direct"
        if direct:
            require(set(run) == ({"phases"} if paced else {"phases", "warmup", "idle_latency"}),
                    "direct_scope")
        else:
            require(run["implementation"] == side and run["protocol"] == protocol and
                    capture.read(label + "/result.json") == run, "proxy_result_identity")
            server, client = verify_config(capture, run)
            require(server == settings.setdefault((protocol, side), server) and
                    client == settings.setdefault(protocol, client), "changed_fixture")
        require([p["direction"] for p in run["phases"]] == list(DIRECTIONS), "phase_order")
        common = {"label": label, "mode": mode, "protocol": protocol, "round": i, "implementation": side}
        if paced:
            require(capture.read(label + "/paced-result.json") == {"phases": run["phases"]} and
                    "warmup" not in run and "idle_latency" not in run, "paced_result_mismatch")
        else:
            require([p["direction"] for p in run["warmup"]] == list(DIRECTIONS) and
                    run["idle_latency"]["event"] == "idle_latency", "warmup_order")
            for phase in run["warmup"]:
                check_load(phase, 3, "warmup")
                full_stats(run, phase)
            idle = run["idle_latency"]["connect_first_echo_ms"]
            rows.append(({**common, "direction": "idle", "idle_first_echo_p95_ms": percentile(idle["samples_ms"]),
                          "attempts": idle["attempts"], "failures": idle["failures"]},
                         {"idle_first_echo_p95_ms": idle["samples_ms"]}))
        for phase in run["phases"]:
            direction = phase["direction"]
            mbps = check_load(phase, SECONDS, "finish")
            detail, pool = paced_stats(phase) if paced else full_stats(run, phase)
            samples = capture.read(f"{label}/{direction}-samples.json")
            resources = meter(phase, samples, ("target", "load") if direct else factor.ROLES, hz)
            row = {**common, "direction": direction, "mbps": mbps, **resources, **detail}
            for key in ("target_seconds", "elapsed_seconds", "verified_bytes", "block_attempts",
                        "block_failures", "connections", "valid"):
                row[key] = phase[key]
            if not paced:
                row["loaded_latency_failures"] = phase["loaded_latency_failures"]
            rows.append((row, pool))
        previous = continuity(run, previous, seen, direct, paced)
    require(capture.read_files == set(capture.hashes), "unverified_inputs")
    return rows, start, previous["resources"]["endpoints"]["finished_monotonic"], hz


def difference(a, b):
    return {"soga": a, "soo": b, "difference": b - a, "ratio": b / a if a else None,
            "difference_percent": (b / a - 1) * 100 if a else None}


def summarize(rows):
    groups, pairs, comparisons, eligibility = {}, [], [], []
    for row, pools in rows:
        if row["label"] == "direct":
            continue
        group = groups.setdefault((row["mode"], row["protocol"], row["direction"]), {})
        group[row["round"], row["implementation"]] = (row, pools)
    for (mode, protocol, direction), group in groups.items():
        base = {"mode": mode, "protocol": protocol, "direction": direction}
        paced = mode == "paced"
        keys = list(group[1, "soga"][1])
        if direction != "idle":
            keys += ["mbps", "server_cpu_seconds_per_gib", "server_cpu_percent_one_core",
                     "server_rss_mean_mib", "server_rss_peak_sampled_mib"]
        eligible = []
        for i in ROUNDS:
            a, b = [group[i, side][0] for side in SIDES]
            pair = {**base, "round": i, "first": SIDES[0 if i % 2 else 1]}
            if paced:
                require(a["verified_bytes"] == b["verified_bytes"] and
                        a["offered_mbps"] == b["offered_mbps"], "mismatched_paced_work")
                pair["both_equal_rate_eligible"] = a["equal_rate_eligible"] and b["equal_rate_eligible"]
                if pair["both_equal_rate_eligible"]:
                    eligible.append(i)
                for key in ("equal_rate_eligible", "missed_worker_slots", "measurement_tail_ms"):
                    pair["soga_" + key], pair["soo_" + key] = a[key], b[key]
            for key in keys:
                for field, value in difference(a[key], b[key]).items():
                    pair[field + "_" + key] = value
            pairs.append(pair)
        count = len(eligible) if paced else None
        if paced:
            costs = [median(group[i, side][0]["server_cpu_seconds_per_gib"] for i in ROUNDS)
                     for side in SIDES]
            eligibility.append({**base, "eligible_rounds": eligible, "total_pairs": len(ROUNDS),
                                "three_eligible_pairs": count == 3,
                                "three_pair_cpu_seconds_per_gib": difference(*costs) if count == 3 else None})
        for key in keys:
            peak = key.endswith("_peak_sampled_mib")
            all_values = [[group[i, side][0][key] for i in ROUNDS] for side in SIDES]
            aggregate = max if peak else median
            ratio = [b / a for a, b in zip(*all_values) if a]
            comparisons.append({**base, "metric": key, "aggregation": "max" if peak else "median",
                                "eligible_pairs": count, "pairs": 3,
                                **difference(*(aggregate(values) for values in all_values)),
                                "median_of_pair_ratios": median(ratio) if len(ratio) == 3 else None})
            if key in group[1, "soga"][1]:
                pools = [[v for i in ROUNDS for v in group[i, side][1][key]] for side in SIDES]
                comparisons.append({**base, "metric": key, "aggregation": "pooled_p95",
                                    "eligible_pairs": count, "pairs": 3,
                                    "soga_samples": len(pools[0]), "soo_samples": len(pools[1]),
                                    **difference(*(percentile(pool) for pool in pools))})
    return pairs, comparisons, eligibility


def analyze(roots, identity):
    check_identity(identity)
    settings, rows, windows = {}, [], []
    for mode in MODES:
        capture = Capture(roots[mode], identity["evidence"][mode])
        result, start, end, hz = read_mode(capture, identity, mode, settings)
        rows.extend(result)
        windows.append((start, end, hz))
    earlier, later = sorted(windows)
    require(earlier[1] <= later[0] and earlier[2] == later[2], "mode_overlap_or_clock_change")
    pairs, comparisons, eligibility = summarize(rows)
    public = [r for r, _ in rows if r["direction"] != "idle"]
    tables = {"trials": [r for r in public if r["label"] != "direct"],
              "direct": [r for r in public if r["label"] == "direct"],
              "idle": [r for r, _ in rows if r["direction"] == "idle"],
              "pairs": [r for r in pairs if r["direction"] != "idle"],
              "idle_pairs": [r for r in pairs if r["direction"] == "idle"],
              "comparisons": comparisons}
    summary = {"source_sha": identity["source_sha"], "tools_source_sha": identity["tools_source_sha"],
               "elf_sha256": {k: v["sha256"] for k, v in identity["elf"].items()},
               "tool_sha256": {k: v["sha256"] for k, v in identity["tools"].items()},
               "rows": {k: len(v) for k, v in tables.items()}, "eligibility": eligibility,
               "limits": [
                   "No performance verdict. All three pairs are included in each descriptive comparison.",
                   "Same-rate CPU requires three eligible pairs and inspection of actual Mbps and variability.",
                   "No CPU comparison across unequal full-load rates. Direct controls are separate.",
                   "Idle is one full-load sample set per run. Full load has no established or scheduled latency.",
                   "Only paced runs retain per-event timings. Block ACK and payload checks are runner reports.",
                   "Meter reads are sequential. Sampled RSS does not cover connection scaling or retained memory.",
                   "No inference about scheduler, recovery, accounting, service cleanup or long-term stability.",
                   "Source-to-ELF provenance and live process binding require separate build and host evidence."]}
    return tables, summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("full", type=Path)
    parser.add_argument("paced", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--inventory", action="store_true")
    parser.add_argument("--source-sha")
    parser.add_argument("--tools-source-sha")
    parser.add_argument("--elf", nargs=3, action="append", default=[], metavar=("ROLE", "PATH", "SHA256"))
    parser.add_argument("--tool", nargs=3, action="append", default=[], metavar=("NAME", "PATH", "SHA256"))
    parser.add_argument("--identity", type=Path)
    parser.add_argument("--identity-sha256")
    args = parser.parse_args()
    roots = {"full": args.full.resolve(strict=True), "paced": args.paced.resolve(strict=True)}
    require(roots["full"] != roots["paced"], "identical_roots")
    require(not args.output.exists(), "output_already_exists")
    if args.inventory:
        require(not args.identity and not args.identity_sha256, "inventory_arguments")
        identity = inventory(args, roots)
        raw = json.dumps(identity, indent=2, allow_nan=False).encode()
        with args.output.open("xb") as handle:
            handle.write(raw)
        print(json.dumps({"identity_sha256": sha(raw)}))
        return
    require(args.identity and not (args.source_sha or args.tools_source_sha or args.tool or args.elf),
            "verification_arguments")
    raw = args.identity.read_bytes()
    require(sha(raw) == digest(args.identity_sha256), "identity_digest")
    tables, summary = analyze(roots, parse(raw))
    summary["identity_sha256"] = sha(raw)
    summary["analysis_sha256"] = {p.name: sha(p.read_bytes()) for p in (Path(__file__), Path(factor.__file__))}
    args.output.mkdir(mode=0o700)
    for name, rows in tables.items():
        fields = dict.fromkeys(k for row in rows for k in row)
        factor.write_csv(args.output / (name + ".csv"), [fields | row for row in rows])
    (args.output / "summary.json").write_text(json.dumps(summary, indent=2, allow_nan=False), encoding="utf-8")
    print(json.dumps({"rows": summary["rows"], "eligibility": summary["eligibility"]}))


if __name__ == "__main__":
    main()
