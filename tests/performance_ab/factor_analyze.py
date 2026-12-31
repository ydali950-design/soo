"""Offline verification of opt4_factor_trial results; never launches a workload.

Usage: python3 factor_analyze.py RESULTS_JSON NEW_OUTPUT --mode full|paced
       --protocol vmess|ssr --before-sha256 SHA256 --after-sha256 SHA256
Keep manifest.json, status.json, tool-identity.json and each LABEL/{result.json,U-samples.json,
D-samples.json,server.conf} beside results.json. Binary paths in the captured
manifest are remote identities, not files opened on the analysis machine.
"""
import argparse
import csv
import hashlib
import json
import math
from pathlib import Path, PurePosixPath
import statistics


ROLES = ("server", "mihomo", "target", "load")
VARIANTS = ("before", "after")
PROBE_FIELDS = ("service_ms", "scheduled_completion_ms", "start_lateness_ms")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def number(value, name, minimum=0):
    require(type(value) in (int, float) and math.isfinite(value) and value >= minimum,
            "invalid_number:" + name)
    return value


def integer(value, name, minimum=0):
    require(type(value) is int and value >= minimum, "invalid_integer:" + name)
    return value


def close(actual, expected, name):
    number(actual, name, -math.inf)
    require(math.isclose(actual, expected, rel_tol=1e-10, abs_tol=1e-9),
            "recalculation_mismatch:" + name)


def digest(value):
    require(isinstance(value, str) and len(value) == 64 and
            all(c in "0123456789abcdef" for c in value), "invalid_sha256")
    return value


def percentile(values, fraction=95):
    require(bool(values), "empty_percentile_samples")
    return sorted(values)[(len(values) - 1) * fraction // 100]


def verify_stats(value, expected=None):
    samples = value["samples_ms"]
    require(isinstance(samples, list) and bool(samples), "missing_latency_samples")
    for sample in samples:
        number(sample, "latency_sample")
    require(integer(value["count"], "latency_count") == len(samples), "latency_count")
    if expected is not None:
        require(samples == expected, "latency_samples_recalculation")
    close(value["p50_ms"], percentile(samples, 50), "p50_ms")
    close(value["p95_ms"], percentile(samples), "p95_ms")
    close(value["max_ms"], max(samples), "max_ms")
    return samples


class Inputs:
    def __init__(self, root):
        self.root = root
        self.hashes = {}

    def read(self, relative, parse=True):
        path = self.root / relative
        require(path.is_file() and not path.is_symlink() and path.resolve().is_relative_to(self.root),
                "missing_or_escaping_input:" + relative)
        raw = path.read_bytes()
        self.hashes[relative] = hashlib.sha256(raw).hexdigest()
        return json.loads(raw) if parse else raw


def verify_resources(inputs, label, phase):
    resources = phase["resources"]
    elapsed = number(resources["elapsed_seconds"], "meter_elapsed")
    require(elapsed > 0, "empty_meter_window")
    samples = inputs.read(label + "/" + phase["direction"] + "-samples.json")
    require(len(samples) == integer(resources["sample_count"], "sample_count") and
            len(samples) >= 2, "resource_samples_count")
    require(set(resources["processes"]) == set(ROLES), "resource_roles")
    times = [number(s["elapsed"], "sample_elapsed") for s in samples]
    require(all(a < b for a, b in zip(times, times[1:])) and times[-1] <= elapsed,
            "resource_sample_window")
    require(all(set(s["processes"]) == set(ROLES) for s in samples), "sample_roles")
    out = {"meter_elapsed_seconds": elapsed, "resource_sample_count": len(samples),
           "raw_observed_seconds": times[-1] - times[0],
           "meter_elapsed_difference_seconds": elapsed - phase["elapsed_seconds"]}
    for key in ("host_idle_percent", "host_steal_percent"):
        out[key] = number(resources[key], key)
        require(out[key] <= 100, "invalid_host_percent")
    endpoints = resources.get("endpoints")
    out["cpu_endpoints_verified"] = endpoints is not None
    if endpoints is not None:
        start = number(endpoints["started_monotonic"], "started_monotonic")
        finish = number(endpoints["finished_monotonic"], "finished_monotonic")
        require(finish > start, "endpoint_time_order")
        close(elapsed, finish - start, "endpoint_elapsed")
        integer(endpoints["clock_ticks_per_second"], "clock_ticks_per_second", 1)
        for key in ("processes_first", "processes_last", "pids"):
            require(set(endpoints[key]) == set(ROLES), "endpoint_roles:" + key)
        pids = [integer(endpoints["pids"][role], "pid", 1) for role in ROLES]
        require(len(set(pids)) == len(ROLES), "endpoint_duplicate_pid")
        host_first, host_last = endpoints["host_first"], endpoints["host_last"]
        require(len(host_first) == len(host_last) == 8, "host_endpoint_length")
        for value in host_first + host_last:
            integer(value, "host_cpu_ticks")
        total = sum(host_last) - sum(host_first)
        require(total >= 0, "host_total_decreased")
        for key, index in (("host_idle_percent", 3), ("host_steal_percent", 7)):
            expected = 100 * (host_last[index] - host_first[index]) / total if total else 0
            close(resources[key], expected, "endpoint_" + key)
    gib = phase["verified_bytes"] / 2**30
    for role in ROLES:
        rows = [sample["processes"][role] for sample in samples]
        starts = [integer(row["start_ticks"], "start_ticks", 1) for row in rows]
        require(len(set(starts)) == 1, "resource_process_replaced:" + role)
        cpu = [number(row["cpu_seconds"], "raw_cpu_seconds") for row in rows]
        rss = [integer(row["rss_kib"], "rss_kib") for row in rows]
        require(all(a <= b for a, b in zip(cpu, cpu[1:])), "cpu_counter_decreased")
        metric = resources["processes"][role]
        seconds = number(metric["cpu_seconds"], "cpu_seconds")
        if endpoints is not None:
            first, last = [endpoints[key][role] for key in ("processes_first", "processes_last")]
            require(integer(first["start_ticks"], "first_start_ticks", 1) == starts[0] ==
                    integer(last["start_ticks"], "last_start_ticks", 1), "endpoint_process_replaced")
            first_cpu = number(first["cpu_seconds"], "first_cpu_seconds")
            last_cpu = number(last["cpu_seconds"], "last_cpu_seconds")
            require(first_cpu <= cpu[0] <= cpu[-1] <= last_cpu, "cpu_outside_endpoints")
            close(seconds, last_cpu - first_cpu, "endpoint_cpu_seconds:" + role)
        observed = cpu[-1] - cpu[0]
        require(observed <= seconds + 1e-8, "raw_cpu_exceeds_total:" + role)
        close(metric["cpu_percent_one_core"], seconds / elapsed * 100, "cpu_percent")
        close(metric["rss_mean_mib"], statistics.mean(rss) / 1024, "rss_mean")
        close(metric["rss_peak_sampled_mib"], max(rss) / 1024, "rss_peak")
        out.update({role + "_cpu_seconds": seconds,
                    role + "_cpu_seconds_per_gib": seconds / gib,
                    role + "_cpu_percent_one_core": seconds / elapsed * 100,
                    role + "_rss_mean_mib": metric["rss_mean_mib"],
                    role + "_rss_peak_sampled_mib": metric["rss_peak_sampled_mib"],
                    role + "_raw_cpu_seconds_lower_bound": observed})
    return out


def verify_paced_summary(summary, schedule, nominal_ns):
    samples = summary["samples"]
    count = len(schedule)
    require(len(samples) == count == summary["scheduled"] == summary["attempts"],
            "paced_sample_count")
    require(summary["failures"] == 0, "paced_sample_failures")
    for sample, (index, worker, scheduled) in zip(samples, schedule):
        require(sample["index"] == index and sample["worker"] == worker and
                sample["scheduled_ns"] == scheduled, "paced_schedule")
        require(sample["attempted"] is True and sample["ok"] is True and
                not sample.get("error"), "paced_sample_failed")
        start = integer(sample["started_ns"], "started_ns")
        end = integer(sample["finished_ns"], "finished_ns")
        require(scheduled <= start <= end, "paced_sample_time_order")
    require(summary["late_over_1ms"] ==
            sum(s["started_ns"] - s["scheduled_ns"] > 1_000_000 for s in samples),
            "paced_late_count")
    require(summary["completed_after_nominal_end"] ==
            sum(s["finished_ns"] > nominal_ns for s in samples), "paced_tail_count")
    values = {}
    for name, left, right in (("service_ms", "finished_ns", "started_ns"),
                              ("scheduled_completion_ms", "finished_ns", "scheduled_ns"),
                              ("start_lateness_ms", "started_ns", "scheduled_ns")):
        values[name] = verify_stats(summary[name], [(s[left] - s[right]) / 1e6 for s in samples])
    return samples, values


def verify_paced(phase, seconds):
    require(phase["fixture"] == "paced_v1" and phase["workers"] == 8 and
            phase["blocks_per_worker_second"] == 24 and phase["block_bytes"] == 262144 and
            phase["rotate_blocks"] == 128, "paced_fixture")
    per_worker = seconds * 24
    expected = per_worker * 8
    require(phase["blocks_per_worker"] == per_worker and
            phase["expected_blocks"] == phase["block_attempts"] == expected and
            phase["verified_bytes"] == phase["expected_bytes"] == expected * 262144,
            "paced_payload_count")
    close(phase["offered_mbps"], 8 * 24 * 262144 * 8 / 1e6, "offered_mbps")
    require(phase["probe_interval_ms"] == 250 and phase["new_probe_offset_ms"] == 1 and
            phase["established_probe_offset_ms"] == 126, "paced_probe_fixture")
    nominal = seconds * 1_000_000_000
    schedule = [(j // 8, j % 8, j * 1_000_000_000 // (8 * 24)) for j in range(expected)]
    blocks, _ = verify_paced_summary(phase["block_results"], schedule, nominal)
    missed = sum(s["started_ns"] - s["scheduled_ns"] >= 1_000_000_000 // 24 for s in blocks)
    require(phase["missed_worker_slots"] == missed, "paced_missed_slots")
    tail = number(phase["measurement_tail_seconds"], "measurement_tail_seconds")
    close(phase["elapsed_seconds"] - seconds, tail, "measurement_tail_seconds")
    eligible = missed == 0 and tail <= (1_000_000_000 // 24) / 1e9
    require(phase["equal_rate_eligible"] is eligible, "paced_eligibility")
    start = integer(phase["measurement_start_unix_ns"], "measurement_start_unix_ns", 1)
    end = integer(phase["measurement_end_unix_ns"], "measurement_end_unix_ns", 1)
    require(end > start, "paced_wallclock_order")
    close(phase["meter_elapsed_difference_seconds"],
          phase["resources"]["elapsed_seconds"] - phase["elapsed_seconds"], "meter_difference")
    close(phase["last_block_finished_seconds"], max(s["finished_ns"] for s in blocks) / 1e9,
          "last_block_finished_seconds")
    out = {"equal_rate_eligible": eligible, "offered_mbps": phase["offered_mbps"],
           "missed_worker_slots": missed, "measurement_tail_ms": tail * 1000,
           "block_late_over_1ms": phase["block_results"]["late_over_1ms"]}
    pools, probe_ends = {}, []
    for name, short, offset in (("new_connection_first_echo", "new", 1),
                                ("established_connection_echo", "established", 126)):
        schedule = [(i, -1, i * 250_000_000 + offset * 1_000_000) for i in range(seconds * 4)]
        samples, values = verify_paced_summary(phase[name], schedule, nominal)
        probe_ends.extend(s["finished_ns"] for s in samples)
        out[short + "_probe_count"] = len(samples)
        for field in PROBE_FIELDS:
            key = short + "_" + field.removesuffix("_ms") + "_p95_ms"
            out[key] = percentile(values[field])
            pools[key] = values[field]
    close(phase["last_probe_finished_seconds"], max(probe_ends) / 1e9,
          "last_probe_finished_seconds")
    for field in ("last_block_finished_seconds", "last_probe_finished_seconds",
                  "bulk_finished_seconds", "probes_collected_seconds"):
        require(number(phase[field], field) <= phase["elapsed_seconds"], "paced_finish_after_window")
    require(phase["last_block_finished_seconds"] <= phase["bulk_finished_seconds"] <=
            phase["probes_collected_seconds"] and phase["last_probe_finished_seconds"] <=
            phase["probes_collected_seconds"], "paced_completion_order")
    close(phase["probe_collection_tail_seconds"], phase["probes_collected_seconds"] -
          phase["bulk_finished_seconds"], "probe_collection_tail_seconds")
    return out, pools


def verify_full(run, phase):
    require(phase["workers"] == 8 and phase["verified_bytes"] ==
            phase["block_attempts"] * 4 * 1024 * 1024, "full_payload_count")
    require(phase["loaded_latency_failures"] == 0, "full_latency_failures")
    loaded = verify_stats(phase["loaded_connect_first_echo_ms"])
    require(len(loaded) == phase["loaded_latency_attempts"], "full_latency_count")
    idle = run["idle_latency"]["connect_first_echo_ms"]
    require(idle["attempts"] == 100 and idle["failures"] == 0, "idle_latency_failures")
    idle_samples = verify_stats(idle)
    require(len(idle_samples) == 100, "idle_latency_count")
    return {"loaded_first_echo_p95_ms": percentile(loaded),
            "idle_first_echo_p95_ms": percentile(idle_samples),
            "loaded_latency_attempts": len(loaded),
            "probe_collection_tail_seconds": number(phase["probe_collection_tail_seconds"], "probe_tail")}, {
                "loaded_first_echo_p95_ms": loaded, "idle_first_echo_p95_ms": idle_samples}


def write_csv(path, rows):
    with path.open("x", newline="", encoding="utf-8") as handle:
        writer = csv.DictWriter(handle, fieldnames=list(rows[0]))
        writer.writeheader()
        writer.writerows(rows)


def analyze(args):
    require(args.results.name == "results.json", "results_filename")
    inputs = Inputs(args.results.resolve().parent)
    results = inputs.read("results.json")
    manifest = inputs.read("manifest.json")
    status = inputs.read("status.json")
    tool_identity = inputs.read("tool-identity.json")
    require(set(manifest) == {"before", "after", "mihomo", "load", "paced", "runner"}, "manifest_keys")
    for entry in manifest.values():
        require(set(entry) == {"path", "sha256"} and PurePosixPath(entry["path"]).is_absolute(),
                "manifest_entry")
        digest(entry["sha256"])
    expected_hashes = {"before": digest(args.before_sha256), "after": digest(args.after_sha256)}
    require(all(manifest[v]["sha256"] == expected_hashes[v] for v in VARIANTS), "expected_binary_identity")
    names = [PurePosixPath(path).name for path in tool_identity]
    require(len(names) == 5 and set(names) == {"opt4_factor_trial.py", "run.py", "paced_run.py",
                                           "profile_driver.py", "profile_parse.py"}, "tool_identity_keys")
    for value in tool_identity.values():
        digest(value)
    require(tool_identity[manifest["runner"]["path"]] == manifest["runner"]["sha256"], "runner_identity")
    require(status["state"] == "complete" and status["completed"] == 6 and
            status["data_complete"] is True and status["cleanup_errors"] == [] and
            status["mode"] == args.mode and not status.get("error_type"), "incomplete_factor_status")
    seconds = integer(status["duration"], "duration", 10)
    require(seconds <= 60, "duration_range")
    order = [(iteration, variant) for iteration in (1, 2, 3)
             for variant in (VARIANTS if iteration % 2 else VARIANTS[::-1])]
    labels = [f"{args.protocol}-{iteration}-{variant}" for iteration, variant in order]
    require([run["label"] for run in results] == labels, "factor_order_AB_BA_AB")
    require(status["label"] == labels[-1], "factor_final_label")
    trials, pools = [], {}
    for run, (iteration, variant), label in zip(results, order, labels):
        require(run["protocol"] == args.protocol and run["variant"] == variant and
                run["implementation"] == "soo" and run["source_binary_sha256"] == expected_hashes[variant],
                "factor_run_identity:" + label)
        require(inputs.read(label + "/result.json") == run, "per_run_result_mismatch")
        inputs.read(label + "/server.conf", parse=False)
        require(inputs.hashes[label + "/server.conf"] == digest(run["server_config_sha256"]), "server_config_identity")
        if args.protocol == "vmess":
            require(run["vmess_cipher"] == "aes-128-gcm" and run["vmess_padding"] is False,
                    "vmess_fixture")
        if args.mode == "full":
            require([phase["direction"] for phase in run["warmup"]] == ["U", "D"], "warmup_order")
            for warmup in run["warmup"]:
                require(warmup["event"] == "warmup" and warmup["valid"] is True and
                        warmup["target_seconds"] == 3 and warmup["elapsed_seconds"] >= 3 and
                        warmup["workers"] == 8 and warmup["block_failures"] == 0 and
                        warmup["loaded_latency_failures"] == 0 and warmup["verified_bytes"] > 0,
                        "invalid_warmup")
        require([phase["direction"] for phase in run["phases"]] == ["U", "D"], "phase_order")
        for phase in run["phases"]:
            require(phase["event"] == "finish" and phase["valid"] is True and
                    phase["block_failures"] == 0 and phase["target_seconds"] == seconds, "invalid_phase")
            integer(phase["verified_bytes"], "verified_bytes", 1)
            integer(phase["block_attempts"], "block_attempts", 1)
            require(number(phase["elapsed_seconds"], "elapsed_seconds") >= seconds, "short_phase")
            close(phase["mbps"], phase["verified_bytes"] * 8 / phase["elapsed_seconds"] / 1e6, "mbps")
            row = {"label": label, "protocol": args.protocol, "mode": args.mode, "round": iteration,
                   "variant": variant, "source_binary_sha256": expected_hashes[variant],
                   "direction": phase["direction"], "valid": True, "target_seconds": seconds,
                   "elapsed_seconds": phase["elapsed_seconds"], "verified_bytes": phase["verified_bytes"],
                   "mbps": phase["mbps"], "block_attempts": phase["block_attempts"]}
            row.update(verify_resources(inputs, label, phase))
            detail, values = verify_paced(phase, seconds) if args.mode == "paced" else verify_full(run, phase)
            row.update(detail)
            pools[(variant, phase["direction"], iteration)] = values
            trials.append(row)
    groups, pairs, eligibility = [], [], []
    metrics = [key for key, value in trials[0].items() if type(value) in (int, float)
               and key not in ("round", "target_seconds")]
    for direction in ("U", "D"):
        for variant in VARIANTS:
            selected = [row for row in trials if row["direction"] == direction and row["variant"] == variant]
            group = {"direction": direction, "variant": variant, "windows": 3,
                     "medians": {key: statistics.median(row[key] for row in selected) for key in metrics},
                     "pooled_p95_ms": {}}
            for key in pools[(variant, direction, 1)]:
                values = [value for iteration in (1, 2, 3) for value in pools[(variant, direction, iteration)][key]]
                group["pooled_p95_ms"][key] = {"count": len(values), "p95_ms": percentile(values)}
            group["missed_worker_slots_sum"] = sum(row["missed_worker_slots"] for row in selected) if args.mode == "paced" else None
            group["measurement_tail_ms_max"] = max(row["measurement_tail_ms"] for row in selected) if args.mode == "paced" else None
            group["rss_peak_sampled_mib_max"] = {role: max(row[role + "_rss_peak_sampled_mib"] for row in selected) for role in ROLES}
            groups.append(group)
        directional_pairs = []
        for iteration in (1, 2, 3):
            before, after = [next(row for row in trials if row["direction"] == direction and
                                  row["round"] == iteration and row["variant"] == variant) for variant in VARIANTS]
            eligible = before["equal_rate_eligible"] and after["equal_rate_eligible"] if args.mode == "paced" else None
            pair = {"protocol": args.protocol, "mode": args.mode, "direction": direction, "round": iteration,
                    "both_equal_rate_eligible": eligible, "before_mbps": before["mbps"], "after_mbps": after["mbps"],
                    "rate_difference_percent": (after["mbps"] / before["mbps"] - 1) * 100}
            for role in ROLES:
                key = role + "_cpu_seconds_per_gib"
                pair["before_" + key], pair["after_" + key] = before[key], after[key]
                pair[role + "_cpu_difference_percent"] = (after[key] / before[key] - 1) * 100 if before[key] else None
            pairs.append(pair)
            if eligible:
                directional_pairs.append((before, after))
        eligibility.append({"direction": direction, "total_pairs": 3,
                            "eligible_pairs": len(directional_pairs) if args.mode == "paced" else None,
                            "eligible_cpu_seconds_per_gib_medians": {
                                variant: {role: statistics.median(pair[index][role + "_cpu_seconds_per_gib"]
                                          for pair in directional_pairs) if directional_pairs else None for role in ROLES}
                                for index, variant in enumerate(VARIANTS)} if args.mode == "paced" else None})
    return inputs, trials, pairs, {"valid": True, "mode": args.mode, "protocol": args.protocol,
        "runs": 6, "windows": 12, "order": labels, "expected_binary_sha256": expected_hashes,
        "manifest": manifest, "tool_identity": tool_identity, "groups": groups, "eligibility": eligibility,
        "limits": ["Descriptive three-round results; no significance or performance-target verdict.",
                   "This factor trial does not include a direct-path control run.",
                   "Full-load CPU/GiB is not an equal-throughput CPU comparison.",
                   "Equal-rate eligibility is recalculated per window and requires both windows per pair; inspect actual rate differences.",
                   "RSS is the mean and maximum of recorded samples, not continuous peak RSS.",
                   ("Saved process/host endpoints and monotonic times verify the original CPU and elapsed calculations. Processes are read sequentially; first reads precede the start time and last reads follow the finish time, so these are not simultaneous or exact payload-window snapshots."
                    if all(row["cpu_endpoints_verified"] for row in trials) else
                    "Some or all windows lack Meter CPU endpoints. Periodic samples only prove monotonic counters and an observed-interval lower bound for those windows."),
                   "Binary SHA256 is linked to captured manifest and caller-supplied hashes; remote binaries are not reopened by this offline tool."]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("results", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--mode", choices=("full", "paced"), required=True)
    parser.add_argument("--protocol", choices=("vmess", "ssr"), required=True)
    parser.add_argument("--before-sha256", required=True)
    parser.add_argument("--after-sha256", required=True)
    args = parser.parse_args()
    require(not args.output.exists(), "output_already_exists")
    inputs, trials, pairs, summary = analyze(args)
    summary["input_files_sha256"] = inputs.hashes
    summary["analyzer_sha256"] = hashlib.sha256(Path(__file__).read_bytes()).hexdigest()
    args.output.mkdir(mode=0o700)
    write_csv(args.output / "trials.csv", trials)
    write_csv(args.output / "pairs.csv", pairs)
    (args.output / "summary.json").write_text(json.dumps(summary, indent=2, allow_nan=False), encoding="utf-8")
    print(json.dumps({"valid": True, "runs": 6, "windows": 12, "output": str(args.output),
                      "eligibility": summary["eligibility"]}, allow_nan=False))


if __name__ == "__main__":
    main()
