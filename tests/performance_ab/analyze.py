"""Verify a completed three-round result set and emit comparison JSON/CSV."""
import argparse
import csv
import json
import math
import pathlib
import statistics


def percentile(values, fraction):
    ordered = sorted(values)
    return ordered[math.floor((len(ordered) - 1) * fraction)]


def analyze(results):
    if len(results) != 12:
        raise ValueError("expected_12_complete_runs")
    rows = []
    for protocol in ("vmess", "ssr"):
        for implementation in ("soga", "soo"):
            runs = [r for r in results if r["protocol"] == protocol and r["implementation"] == implementation]
            if len(runs) != 3 or len({r["label"] for r in runs}) != 3:
                raise ValueError("expected_three_distinct_runs")
            idle = []
            for run in runs:
                latency = run["idle_latency"]["connect_first_echo_ms"]
                assert latency["failures"] == 0 and latency["attempts"] == 100
                assert len(latency["samples_ms"]) == latency["count"] == 100
                idle.extend(latency["samples_ms"])
                assert len(run["phases"]) == 2
            for direction in ("U", "D"):
                phases = [next(p for p in run["phases"] if p["direction"] == direction) for run in runs]
                for phase in phases:
                    assert phase["valid"] and phase["target_seconds"] == 30 and phase["workers"] == 8
                    assert phase["block_failures"] == phase["loaded_latency_failures"] == 0
                    assert phase["verified_bytes"] == phase["block_attempts"] * 4 * 1024 * 1024
                    assert math.isclose(phase["mbps"], phase["verified_bytes"] * 8 / phase["elapsed_seconds"] / 1e6, rel_tol=1e-12)
                    latency = phase["loaded_connect_first_echo_ms"]
                    assert latency["count"] == phase["loaded_latency_attempts"] == len(latency["samples_ms"])
                    assert latency["p95_ms"] == percentile(latency["samples_ms"], .95)
                speeds = [p["mbps"] for p in phases]
                servers = [p["resources"]["processes"]["server"] for p in phases]
                loaded = [sample for p in phases for sample in p["loaded_connect_first_echo_ms"]["samples_ms"]]
                row = {"protocol": protocol, "implementation": implementation, "direction": direction,
                       "mbps_median": statistics.median(speeds), "mbps_min": min(speeds), "mbps_max": max(speeds),
                       "server_cpu_percent_median": statistics.median(p["cpu_percent_one_core"] for p in servers),
                       "server_cpu_seconds_per_gib_median": statistics.median(s["cpu_seconds"] / (p["verified_bytes"] / 2**30) for s, p in zip(servers, phases)),
                       "server_rss_mean_mib_median": statistics.median(p["rss_mean_mib"] for p in servers),
                       "server_rss_peak_sampled_mib_max": max(p["rss_peak_sampled_mib"] for p in servers),
                       "idle_connect_first_echo_p95_ms": percentile(idle, .95),
                       "loaded_connect_first_echo_p95_ms": percentile(loaded, .95),
                       "host_steal_percent_max": max(p["resources"]["host_steal_percent"] for p in phases),
                       "block_attempts": sum(p["block_attempts"] for p in phases),
                       "loaded_latency_attempts": sum(p["loaded_latency_attempts"] for p in phases),
                       "block_failures": 0, "loaded_latency_failures": 0}
                rows.append(row)
    return rows


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("results", type=pathlib.Path)
    parser.add_argument("output", type=pathlib.Path)
    args = parser.parse_args()
    rows = analyze(json.loads(args.results.read_text()))
    args.output.mkdir(parents=True, exist_ok=True)
    (args.output / "comparison.json").write_text(json.dumps(rows, indent=2))
    with (args.output / "comparison.csv").open("w", newline="", encoding="utf-8-sig") as handle:
        writer = csv.DictWriter(handle, fieldnames=rows[0])
        writer.writeheader()
        writer.writerows(rows)
    print(json.dumps(rows, indent=2))
