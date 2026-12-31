"""Collect an already finished profiling run and reject incomplete evidence."""
import argparse
import gzip
import json
import os
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
from profile_parse import (ROLES, dump, file_sha, lost_samples, parse_cpu, parse_io,
                           require, validate_formats, validate_perf_header)


def scheduling(before, samples, after):
    """Per-TID observed deltas, never a claim to capture between-sample exits."""
    result = {}
    points = [before] + [row["counters"] for row in samples] + [after]
    for role in ROLES:
        identities, vanished, born = {}, set(), set()
        previous = None
        races = 0
        for point in points:
            snapshot = point[role]
            races += len(snapshot["disappeared_while_reading"])
            current = {(tid, row["start_ticks"]) for tid, row in snapshot["threads"].items()}
            if previous is not None:
                vanished.update(previous - current)
                born.update(current - previous)
            previous = current
            for tid, row in snapshot["threads"].items():
                key = (tid, row["start_ticks"])
                if key not in identities:
                    identities[key] = [row, row]
                identities[key][1] = row
        totals = {key: 0 for key in ("runtime_ns", "runqueue_wait_ns", "timeslices",
                                      "voluntary_ctxt_switches", "nonvoluntary_ctxt_switches")}
        threads = []
        for (tid, start), (first, last) in sorted(identities.items()):
            delta = {key: last[key] - first[key] for key in totals}
            require(all(value >= 0 for value in delta.values()), "thread_counter_reversed")
            for key, value in delta.items():
                totals[key] += value
            threads.append({"tid": int(tid), "start_ticks": start, "observed_delta": delta})
        result[role] = {"observed_delta": totals, "threads": threads,
                        "threads_born_observed": len(born), "threads_vanished_observed": len(vanished),
                        "disappeared_while_reading": races,
                        "lifecycle_between_samples_unobserved": True,
                        "runqueue_wait_available": None}
    return result


def execute(command, env, output, timeout):
    with output.open("w", encoding="utf-8") as handle:
        response = subprocess.run(command, env=env, stdout=handle, stderr=subprocess.PIPE,
                                  text=True, timeout=timeout)
    output.with_suffix(output.suffix + ".stderr").write_text(response.stderr, encoding="utf-8")
    require(response.returncode == 0, "perf_collection_command_failed")
    return response.stderr


def validate_identity(identity, manifest, implementation):
    require(set(identity["pids"]) == ROLES and len(set(identity["pids"].values())) == 4,
            "four_process_identity_roles")
    require(identity["source_sha"] == manifest["source_sha"]
            and identity["binary_kind"] == manifest["binary_kind"] and identity["recorder_exit"] == 0,
            "capture_identity")
    require(set(identity["process_identity"]) == ROLES
            and set(identity["process_identity_after"]) == ROLES, "process_identity_keys")
    for role, pid in identity["pids"].items():
        first = identity["process_identity"][role]
        last = identity["process_identity_after"][role]
        binary = implementation if role == "server" else "load" if role == "target" else role
        require(first["pid"] == pid and first["executable_sha256"] == manifest["binaries"][binary]["sha256"],
                "process_binary_identity")
        for field in ("pid", "start_ticks", "executable", "executable_sha256", "affinity"):
            require(first[field] == last[field], "process_identity_changed")
    controls = identity["control_events"]
    require([row["command"] for row in controls] == ["enable", "disable", "stop"], "perf_control_sequence")
    times = [value for row in controls for value in (row["sent_monotonic"], row["ack_monotonic"])]
    require(times == sorted(times), "perf_control_time_order")
    require(controls[0]["ack_monotonic"] <= identity["measurement_start_monotonic"]
            <= identity["measurement_end_monotonic"] <= controls[1]["sent_monotonic"],
            "perf_measurement_coverage")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("capture", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    require(sys.flags.optimize == 0, "python_optimization_forbidden")
    root = args.capture.resolve(strict=True)
    output = args.output.absolute()
    require(not output.exists() and not output.is_symlink(), "collector_output_exists")
    inventory = json.loads((root / "capture-files.json").read_text())
    actual = set()
    for path in root.rglob("*"):
        require(not path.is_symlink(), "capture_symlink")
        if path.is_file() and path != root / "capture-files.json":
            name = path.relative_to(root).as_posix()
            require(name in inventory and path.stat().st_size == inventory[name]["bytes"]
                    and file_sha(path) == inventory[name]["sha256"], "capture_file_identity")
            actual.add(name)
    require(actual == set(inventory), "capture_file_set")
    status = json.loads((root / "status.json").read_text())
    require(status["state"] == "complete" and status["data_complete"] and not status["cleanup_errors"],
            "capture_not_complete")
    labels = status["results"]
    expected_labels = [f"{status['protocol']}-{iteration + 1}-{implementation}"
                       for iteration in range(status["rounds"])
                       for implementation in (("soga", "soo") if iteration % 2 == 0 else ("soo", "soga"))]
    require(labels == expected_labels and labels, "capture_result_labels")
    manifest = json.loads((root / "manifest.json").read_text())
    perf = manifest["binaries"]["perf"]
    require(Path(perf["path"]).is_absolute() and file_sha(perf["path"]) == perf["sha256"], "perf_identity")
    require(file_sha(manifest["runner"]["path"]) == manifest["runner"]["sha256"], "runner_identity")
    for entry in manifest["binaries"].values():
        require(file_sha(entry["path"]) == entry["sha256"], "binary_identity_changed")
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    if manifest["perf_library_path"] is not None:
        env["LD_LIBRARY_PATH"] = manifest["perf_library_path"]
    environment = json.loads((root / "environment.json").read_text())
    os.umask(0o077)
    output.mkdir(mode=0o700)
    records, failures = [], []
    for label in labels:
        require(Path(label).name == label, "capture_label_path")
        directory = root / label
        result = json.loads((directory / "result.json").read_text())
        require(result["label"] == label and result["implementation"] in ("soo", "soga")
                and result["diagnostic_only"] and len(result["phases"]) == 2
                and {p["direction"] for p in result["phases"]} == {"U", "D"}
                and all(p["valid"] for p in result["phases"]), "invalid_workload_result")
        expected_data = set()
        for phase in result["phases"]:
            direction = phase["direction"]
            identities = list(directory.glob(f"*-{direction}.identity.json"))
            require(len(identities) == 1, "ambiguous_phase_identity")
            identity_path = identities[0]
            identity = json.loads(identity_path.read_text())
            mode = identity["mode"]
            require(mode == status["mode"] and mode in ("cpu", "io")
                    and identity["direction"] == direction, "phase_identity_mode")
            validate_identity(identity, manifest, result["implementation"])
            base = directory / f"{mode}-{direction}"
            data = base.with_suffix(".data")
            expected_data.add(data.name)
            target = output / label / f"{mode}-{direction}"
            target.parent.mkdir(mode=0o700, exist_ok=True)
            header = target.with_suffix(".header.txt")
            execute([perf["path"], "report", "-i", str(data), "--stdio", "--header-only"], env, header, 90)
            perf_events = validate_perf_header(header.read_text(), identity)
            fields = "comm,pid,tid,time,event,ip,sym,dso" if mode == "cpu" else "comm,pid,tid,time,event,trace"
            script = target.with_suffix(".script.txt")
            execute([perf["path"], "script", "-i", str(data), "-F", fields], env, script, 180)
            quality = target.with_suffix(".quality.txt")
            execute([perf["path"], "report", "-i", str(data), "--stdio", "--no-children", "--call-graph", "none",
                     "--sort", "comm", "--show-nr-samples", "--percent-limit", "0"], env, quality, 90)
            lost = lost_samples(quality.read_text())
            with script.open() as lines:
                if mode == "io":
                    formats = json.loads((root / "tracepoint-formats.json").read_text())
                    validate_formats(formats)
                    with gzip.open(target.with_suffix(".calls.jsonl.gz"), "wt", encoding="utf-8") as calls:
                        parsed = parse_io(lines, identity["pids"], calls)
                    roles_observed = all(sum(row["paired_calls"] for row in parsed["counts"][name].values()) > 0
                                         for name in ROLES)
                else:
                    parsed = parse_cpu(lines, identity["pids"])
                    roles_observed = parsed["all_roles_sampled"]
            samples = json.loads((directory / f"{direction}-samples.json").read_text())
            require(len(samples) == phase["resources"]["sample_count"] and samples, "sample_count")
            require(set(phase["resources"]["processes"]) == ROLES, "resource_process_roles")
            for row in samples:
                require(set(row["processes"]) == ROLES and set(row["counters"]) == ROLES,
                        "resource_sample_roles")
                for role in ROLES:
                    require(row["processes"][role]["start_ticks"]
                            == identity["process_identity"][role]["start_ticks"], "sample_pid_reused")
            counter = json.loads(base.with_suffix(".counters.json").read_text())
            scheduler = scheduling(counter["before"], samples, counter["after"])
            for row in scheduler.values():
                row["runqueue_wait_available"] = environment["sched_schedstats"] == "1"
            valid = parsed["valid"] and lost == 0 and roles_observed
            record = {"label": label, "direction": direction, "mode": mode,
                      "source_sha": manifest["source_sha"], "binary_kind": manifest["binary_kind"],
                      "diagnostic_only": True, "valid": valid, "lost_samples": lost,
                      "all_roles_observed": roles_observed, "parsed": parsed, "scheduling": scheduler,
                      "perf_events": perf_events,
                      "resources": phase["resources"], "verified_bytes": phase["verified_bytes"],
                      "recording_process_cpu_seconds": counter["perf_after"]["cpu_seconds"] - counter["perf_before"]["cpu_seconds"],
                      "controller_cpu_seconds": counter["controller_after"]["cpu_seconds"] - counter["controller_before"]["cpu_seconds"],
                      "input_sha256": {"data": file_sha(data), "identity": file_sha(identity_path),
                                        "samples": file_sha(directory / f"{direction}-samples.json"),
                                        "result": file_sha(directory / "result.json"),
                                        "counters": file_sha(base.with_suffix(".counters.json"))}}
            dump(target.with_suffix(".json"), record)
            records.append(record)
            if not valid:
                failures.append(label + "/" + direction)
        require({p.name for p in directory.glob("*.data")} == expected_data, "undeclared_perf_data")
    summary = {"valid": not failures, "diagnostic_only": True, "failures": failures,
               "windows": len(records), "source_sha": manifest["source_sha"],
               "manifest_sha256": file_sha(root / "manifest.json"), "capture_status_sha256": file_sha(root / "status.json"),
               "capture_files_sha256": file_sha(root / "capture-files.json"),
               "collector_sha256": file_sha(__file__),
               "parser_sha256": file_sha(Path(__file__).with_name("profile_parse.py")), "records": records}
    dump(output / "summary.json", summary)
    return 0 if summary["valid"] else 1


if __name__ == "__main__":
    sys.exit(main())
