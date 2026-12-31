"""Offline validation of an extracted capacity-transition/ directory.

python3 -B capacity_analyze.py DIRECTORY --csv trials.csv --json summary.json

Read original JSON and server.conf bytes. No fixture imports, product execution,
network calls or writes to the input tree. CSV has one row per trial and level.
Differences are after minus before. RSS drops are positive when RSS falls.
"""
import argparse
from collections import Counter
import csv
import hashlib
import json
from pathlib import Path
from statistics import median


ROLES = ("server", "mihomo", "target")
PHASES = ("large", "small", "alternating")
PAYLOAD = {"U": 32768, "P": 32}
WORKERS = 16
MIN_REDUCTION = 6.0234375  # docs/PERFORMANCE_11DB_DIAGNOSIS.md, before reading results


def require(condition, context):
    if not condition:
        raise ValueError(context)


def read(path, digest):
    require(path.is_file() and not path.is_symlink(), path.name)
    body = path.read_bytes()
    require(hashlib.sha256(body).hexdigest() == digest, "sha256: " + path.name)
    return body


def latency(events):
    ms = sorted(1000 * (e["ack_monotonic"] - e["sent_monotonic"]) for e in events)
    if not ms:
        return {"count": 0}
    return {"count": len(ms), "p50_ms": ms[(len(ms) - 1) // 2],
            "p95_ms": ms[(len(ms) - 1) * 95 // 100], "max_ms": ms[-1]}


class Trial:
    def __init__(self, directory, trial, counts):
        self.directory = directory
        self.first = trial["initial_processes"]
        self.last = {}
        self.time = 0
        self.counts = counts
        self.processes(self.first)

    def mark(self, timestamp):
        require(self.time <= timestamp, "event or sample order")
        self.time = timestamp

    def target(self, check, sessions):
        require(check["expected"] == check["actual"] == sessions, "live sessions")
        self.mark(check["checked_monotonic"])
        self.counts["target_checks"] += 1

    def processes(self, values):
        require(set(values) == set(ROLES), "process roles")
        for role, current in values.items():
            require(current["start_ticks"] == self.first[role]["start_ticks"] and
                    current["rss_kib"] >= 0 and current["cpu_seconds"] >= 0, "process identity")

    def snapshot(self, value):
        self.mark(value["monotonic"])
        self.processes(value["processes"])
        return value["processes"]["server"]["rss_kib"]

    def raw(self, entry, stem, count):
        name = stem + ".json"
        require(entry["file"] == name, "unexpected filename: " + name)
        rows = json.loads(read(self.directory / name, entry["sha256"]))
        require(isinstance(rows, list) and len(rows) == entry["count"] == count, name)
        self.counts["raw_files"] += 1
        return rows

    def window(self, value, label, sessions):
        require(value["sessions"] == sessions, "window sessions")
        self.target(value["target_before"], sessions)
        samples = self.raw(value["samples"], label + "-samples", 20)
        start = samples[0]["planned_monotonic"]
        for index, row in enumerate(samples):
            planned = start + index * 0.25
            self.mark(row["planned_monotonic"])
            self.mark(row["sample_monotonic"])
            require(row["planned_monotonic"] == planned and self.time < planned + 0.25,
                    "missed sample slot")
            self.processes(row["processes"])
        self.mark(start + 5)
        self.target(value["target_after"], sessions)
        rss = {k: median(r["processes"][k]["rss_kib"] for r in samples) for k in ROLES}
        require(value["rss_median_kib"] == rss, "window medians")
        self.counts["rss_samples"] += len(samples)
        return rss["server"]

    def wave(self, events, kind, new=False):
        # pool.map preserves task order, not arrival order. Only consecutive waves
        # share a time barrier. Every existing session must appear exactly once.
        ids = {e["connection"] for e in events}
        require(len(ids) == len(events), "duplicate session")
        if new:
            require(ids.isdisjoint(self.last), "reused connection")
        else:
            require(ids == self.last.keys(), "missing session")
        for event in events:
            connection = event["connection"]
            sent, ack = event["sent_monotonic"], event["ack_monotonic"]
            previous = self.last.get(connection)
            require(event["kind"] == kind and event["payload_bytes"] == PAYLOAD[kind],
                    "request payload")
            require(self.time <= sent <= ack and 0 <= event["idle_gap_seconds"] < 12, "request time")
            require(event["sequence"] == (previous["sequence"] + 1 if previous else 1), "sequence")
            if previous:
                require(event["idle_gap_seconds"] == sent - previous["sent_monotonic"], "idle gap")
            self.last[connection] = event
        self.mark(max(e["ack_monotonic"] for e in events))

    def phase(self, phase, name, pattern, row):
        n = row["sessions"]
        prefix = f"{n}-{name}"
        events = self.raw(phase["events"], prefix + "-events", n * len(pattern))
        start, end = phase["start"], phase["end"]
        self.snapshot(start)
        checks = phase["checkpoints"]
        require(len(checks) == (3 if name == "small" else 0), "small checkpoints")
        for i, kind in enumerate(pattern):
            wave = events[n * i:n * (i + 1)]
            self.wave(wave, kind)
            if i < len(checks):
                point = checks[i]
                delay = latency(wave)
                require(point["small_requests"] == i + 1 and point["small_echo"] == delay,
                        "small checkpoint")
                row[f"small_{i + 1}_rss_kib"] = self.snapshot(point["snapshot"])
                row[f"small_{i + 1}_kib_per_connection"] = (
                    row[f"small_{i + 1}_rss_kib"] - row["initial_rss_kib"]) / n
                row[f"small_{i + 1}_p95_ms"] = delay["p95_ms"]
                self.target(point["target"], n)
        self.snapshot(end)
        elapsed = end["monotonic"] - start["monotonic"]
        cpu = {k: end["processes"][k]["cpu_seconds"] - start["processes"][k]["cpu_seconds"]
               for k in ROLES}
        require(phase["elapsed_seconds"] == elapsed > 0 and cpu == phase["cpu_seconds"]
                and min(cpu.values()) >= 0, "activity duration or CPU")
        row[name + "_cpu_seconds"] = cpu["server"]
        row[name + "_elapsed_seconds"] = elapsed
        rss = self.window(phase["window"], prefix, n)
        delta = (rss - row["initial_rss_kib"]) / n
        require(delta == phase["server_delta_kib_per_connection"], "RSS delta")
        row[name + "_rss_kib"] = rss
        row[name + "_kib_per_connection"] = delta
        for kind, key in (("U", "upload_ack"), ("P", "small_echo")):
            delay = latency(e for e in events if e["kind"] == kind)
            require(delay == phase[key], "latency: " + key)
            if delay["count"]:
                prefix = "" if name == "small" else name + "_"
                row[prefix + key + "_p95_ms"] = delay["p95_ms"]
        sizes = {"request_payload_bytes": sum(e["payload_bytes"] for e in events),
                 "echo_payload_bytes": n * pattern.count("P") * 32,
                 "ack_bytes": n * pattern.count("U") * 17}
        for key, value in sizes.items():
            require(value == phase[key], key)
        self.counts["activity_events"] += len(events)
        return sizes

    def stage(self, stage, row, patterns):
        n = row["sessions"]
        require(stage["sessions"] == n, "connection level")
        added = n - len(self.last)
        ramp = self.raw(stage["ramp"], f"{n}-ramp", added + n)
        for start in range(0, added, WORKERS):
            self.wave(ramp[start:min(start + WORKERS, added)], "U", new=True)
        self.wave(ramp[added:], "U")
        self.counts["ramp_events"] += len(ramp)
        self.target(stage["target_ready"], n)
        large, small, alternating = [self.phase(stage[k], k, patterns[k], row) for k in PHASES]
        for key, value in alternating.items():
            require(large[key] + small[key] == value, "unmatched workload")
            row["each_order_" + key] = value
        self.wave(self.raw(stage["post_window_echo"], f"{n}-post", n), "P")
        self.counts["post_events"] += n
        self.target(stage["target_end"], n)
        grouped = row["large_cpu_seconds"] + row["small_cpu_seconds"]
        drop = row["large_rss_kib"] - row["small_rss_kib"]
        require(grouped == stage["grouped_server_cpu_seconds"] and
                row["alternating_cpu_seconds"] == stage["alternating_server_cpu_seconds"] and
                drop == stage["server_rss_drop_after_small_kib"], "stage totals")
        row.update(grouped_cpu_seconds=grouped,
                   alternating_minus_grouped_cpu_seconds=row["alternating_cpu_seconds"] - grouped,
                   rss_drop_after_small_kib=drop, drop_kib_per_connection=drop / n)


def load(path):
    require(path.is_file() and not path.is_symlink(), path.name)
    return json.loads(path.read_bytes())


def trials(root, manifest, counts):
    status = load(root / "status.json")
    require(status["state"] == "complete" and status["completed"] == 12 and
            not status.get("cleanup_errors") and load(root / "target-errors.json") == [],
            "unfinished run or target errors")
    runs = load(root / "results.json")
    expected = [(maximum, turn, version) for maximum in (256, 64) for turn in (1, 2, 3)
                for version in (("before", "after") if turn != 2 else ("after", "before"))]
    cycles, burst = manifest["cycles"], manifest["small_requests"]
    require(1 <= cycles <= 32 and 3 <= burst <= 8 and manifest["workers"] == WORKERS and
            manifest["large_payload_bytes"] == 32768 and manifest["small_payload_bytes"] == 32 and
            manifest["window_seconds"] == 5 and manifest["sample_interval_seconds"] == 0.25,
            "fixture settings")
    patterns = {"large": "U" * cycles, "small": "P" * (burst * cycles),
                "alternating": ("U" + "P" * burst) * cycles}
    identities = {role: set() for role in ROLES}
    connections = set()
    records = []
    previous_close = 0
    for index, (result, (maximum, turn, version)) in enumerate(zip(runs, expected, strict=True)):
        label = f"vmess-{maximum}-{turn}-{version}"
        directory = root / label
        require(not directory.is_symlink() and result == load(directory / "result.json"), label)
        require(result["label"] == label and result["round"] == turn and result["version"] == version
                and result["protocol"] == "vmess" and result["implementation"] == "soo" and
                result["vmess_cipher"] == "aes-128-gcm" and result["vmess_padding"] is False and
                result["mode"] == "capacity-transition" and result["valid"] is True and
                result["server_sha256"] == manifest[version]["sha256"], "trial identity: " + label)
        read(directory / "server.conf", result["server_config_sha256"])
        pids = result["pids"]
        require(set(pids) == set(ROLES) and pids["server"] == result["server_pid"]
                and len(set(pids.values())) == 3, "pids")
        for role in ROLES:
            identities[role].add((pids[role], result["initial_processes"][role]["start_ticks"]))
        cleanup = result["cleanup"]
        require(len(cleanup) == 2 and cleanup == status["cleanup"][index * 2:index * 2 + 2]
                and {v["pid"] for v in cleanup} == {pids["server"], pids["mihomo"]} and
                all(not v["remaining_live_pids"] and not v["kill_sent"] and not v["early_exit"]
                    and v["returncode"] in (0, -15) for v in cleanup), "child cleanup: " + label)
        levels = [64, 256] if maximum == 256 else [64]
        require(result["levels"] == [0, *levels, 0], "level order")
        trial = Trial(directory, result, counts)
        require(previous_close <= result["initial"]["target_before"]["checked_monotonic"],
                "overlapping trials: " + label)
        initial = trial.window(result["initial"], "initial", 0)
        for n, stage in zip(levels, result["stages"], strict=True):
            meta = dict(label=label, max_sessions=maximum, sessions=n, round=turn, version=version,
                        server_sha256=result["server_sha256"])
            row = {"initial_rss_kib": initial, "sessions": n}
            trial.stage(stage, row, patterns)
            del row["sessions"]
            if n == 256:
                first = records[-1][1]
                for phase in PHASES:
                    key = phase + "_rss_kib"
                    row[phase + "_slope_64_to_256_kib"] = (row[key] - first[key]) / 192
            records.append((meta, row))
        closed = trial.window(result["closed"], "closed", 0)
        previous_close = result["closed"]["target_after"]["checked_monotonic"]
        require(closed - initial == result["server_close_residual_kib"], "close residual")
        # Close belongs only to the terminal level of each fresh process.
        row.update(closed_rss_kib=closed, close_residual_kib=closed - initial,
                   drop_after_close_kib=row["alternating_rss_kib"] - closed)
        require(connections.isdisjoint(trial.last), "reused trial identity")
        connections.update(trial.last)
    require(len(connections) == 1920 and len(status["cleanup"]) == 24 and
            {k: len(v) for k, v in identities.items()} == {"server": 12, "mihomo": 12, "target": 1},
            "process or connection coverage")
    counts.update(trials=len(runs), levels=len(records), unique_connections=len(connections))
    return records


def difference(before, after):
    return {key: after[key] - before[key] for key in before}


def comparisons(records):
    results = []
    for maximum, n in ((256, 64), (256, 256), (64, 64)):
        rows = {(m["round"], m["version"]): values for m, values in records
                if m["max_sessions"] == maximum and m["sessions"] == n}
        pairs = [{"round": t, "after_minus_before": difference(rows[t, "before"], rows[t, "after"])}
                 for t in (1, 2, 3)]
        keys = rows[1, "before"].keys()
        before, after = [{k: median(rows[t, version][k] for t in (1, 2, 3)) for k in keys}
                         for version in ("before", "after")]
        results.append(dict(max_sessions=maximum, sessions=n, before_median=before,
                            after_median=after, difference_of_medians=difference(before, after),
                            pairs=pairs))
    return results


def capacity_checks(groups):
    # These are only the numeric memory conditions from the preregistered plan.
    # Functional, full-load, paced and noise checks remain independent.
    primary64, primary256, separate64 = groups
    key = "small_kib_per_connection"
    reduction = -primary256["difference_of_medians"][key]
    return {
        "small_256_all_three_decrease": all(p["after_minus_before"][key] < 0
                                            for p in primary256["pairs"]),
        "small_256_median_reduction_kib_per_connection": reduction,
        "small_256_minimum_kib_per_connection": MIN_REDUCTION,
        "small_256_meets_minimum": reduction >= MIN_REDUCTION,
        "small_64_primary_nonincrease": primary64["difference_of_medians"][key] <= 0,
        "small_64_separate_nonincrease": separate64["difference_of_medians"][key] <= 0,
        "close_256_residual_nonincrease": primary256["difference_of_medians"]["close_residual_kib"] <= 0,
        "close_64_residual_nonincrease": separate64["difference_of_medians"]["close_residual_kib"] <= 0,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--csv", type=Path, required=True)
    parser.add_argument("--json", type=Path, required=True)
    args = parser.parse_args()
    root = args.directory.resolve(strict=True)
    require(args.csv.resolve() != args.json.resolve(), "distinct outputs required")
    for dest in (args.csv, args.json):
        require(not dest.exists() and dest.parent.is_dir() and root not in dest.resolve().parents,
                "supply new output paths outside the input tree")
    manifest = load(root / "manifest.json")
    counts = Counter()
    records = trials(root, manifest, counts)
    groups = comparisons(records)
    summary = {"input_sha256": {k: manifest[k]["sha256"] for k in ("before", "after", "mihomo", "runner")},
               "script_sha256": manifest["scripts"], "clock_ticks_per_second": manifest["clock_ticks_per_second"],
               "cycles": manifest["cycles"], "small_requests": manifest["small_requests"],
               "counts": counts, "groups": groups,
               "capacity_checks": capacity_checks(groups),
               "scope": "Offline event metadata and RSS/CPU only. No frame, leak or performance verdict."}
    rows = [{**meta, **values} for meta, values in records]
    fields = list(dict.fromkeys(key for row in rows for key in row))
    encoded = json.dumps(summary, indent=2, allow_nan=False)
    with args.csv.open("x", encoding="utf-8", newline="") as handle:
        writer = csv.DictWriter(handle, fieldnames=fields)
        writer.writeheader()
        writer.writerows(rows)
    with args.json.open("x", encoding="utf-8") as handle:
        handle.write(encoded + "\n")
    print(json.dumps({"counts": counts, "capacity_checks": summary["capacity_checks"]}))


if __name__ == "__main__":
    main()
