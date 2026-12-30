"""Linux fixed-offered-load companion to run.py; results are a separate table."""
import argparse
import hashlib
import json
import pathlib
import signal
import threading

import run as ab


def workload(directory, binaries, socks, target, pids, duration):
    result = {"phases": []}
    expected = [(event, direction) for direction in ("U", "D")
                for event in ("start", "measurement_end", "finish")]
    meter = None
    resources = None
    boundary = None
    timed_out = threading.Event()
    with (directory / "paced.stderr").open("w") as error:
        child = ab.spawn([binaries["paced"], "-socks", socks, "-target", target,
                          "-duration", f"{duration}s"], directory, ab.subprocess.PIPE, error)

        def deadline():
            timed_out.set()
            ab.stop(child)

        timer = threading.Timer(2 * duration + 150, deadline)
        timer.daemon = True
        timer.start()
        try:
            for line in child.stdout:
                row = json.loads(line)
                if not expected or (row["event"], row["direction"]) != expected.pop(0):
                    raise RuntimeError("paced_event_order")
                if row["event"] == "start":
                    meter = ab.Meter(dict(pids, load=child.pid))
                elif row["event"] == "measurement_end":
                    boundary = row
                    resources, samples = meter.finish()
                    ab.dump(directory / (row["direction"] + "-samples.json"), samples)
                else:
                    for key in ("measurement_start_unix_ns", "measurement_end_unix_ns", "elapsed_seconds"):
                        if row[key] != boundary[key]:
                            raise RuntimeError("paced_measurement_boundary_mismatch")
                    row["resources"] = resources
                    row["meter_elapsed_difference_seconds"] = resources["elapsed_seconds"] - row["elapsed_seconds"]
                    result["phases"].append(row)
                    ab.dump(directory / "paced-result.json", result)
                    if not row["valid"]:
                        raise RuntimeError("paced_invalid_sample")
                child.stdin.write("\n")
                child.stdin.flush()
            code = child.wait(timeout=10)
        finally:
            timer.cancel()
            if meter:
                meter.finished.set()
                meter.thread.join(timeout=2)
            ab.stop(child)
            for stream in (child.stdin, child.stdout, child.stderr):
                if stream is not None:
                    stream.close()
        if timed_out.is_set() or code or expected:
            raise RuntimeError("paced_incomplete_or_failed")
    return result


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--duration", type=int, default=30)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--direct-only", action="store_true")
    args = parser.parse_args()
    if not 1 <= args.duration <= 60 or not 1 <= args.rounds <= 3:
        parser.error("duration must be 1..60 and rounds 1..3")
    root = args.directory.resolve()
    manifest = json.loads((root / "manifest.json").read_text())
    required = {"load", "paced"} if args.direct_only else {"load", "paced", "soo", "soga", "mihomo"}
    if set(manifest) != required:
        raise ValueError("paced_manifest_keys")
    binaries = {}
    for name, item in manifest.items():
        path = pathlib.Path(item["path"])
        if not path.is_absolute() or hashlib.sha256(path.read_bytes()).hexdigest() != item["sha256"]:
            raise ValueError("paced_binary_identity")
        binaries[name] = str(path)
    ab.workload = workload
    results = []
    try:
        with (root / "target.stderr").open("w") as error:
            target = ab.spawn([binaries["load"], "-mode", "target"], root, ab.subprocess.PIPE, error)
            address = json.loads(target.stdout.readline())["address"]
            direct = root / "direct"
            direct.mkdir()
            ab.dump(root / "status.json", {"state": "running", "label": "direct"})
            control = workload(direct, binaries, "", address, {"target": target.pid}, args.duration)
            ab.dump(direct / "result.json", control)
            if not args.direct_only:
                for protocol in ("vmess", "ssr"):
                    for iteration in range(args.rounds):
                        order = ("soga", "soo") if iteration % 2 == 0 else ("soo", "soga")
                        for implementation in order:
                            label = f"{protocol}-{iteration + 1}-{implementation}"
                            ab.dump(root / "status.json", {"state": "running", "label": label,
                                                          "completed": len(results)})
                            result = ab.run_case(root, binaries, protocol, implementation, label,
                                                 args.duration, address, target.pid)
                            results.append(result)
                            ab.dump(root / "results.json", results)
    except BaseException as error:
        ab.dump(root / "status.json", {"state": "failed", "completed": len(results),
                                       "error": type(error).__name__ + ":" + str(error)})
        raise
    finally:
        cleanup_errors = []
        for child in reversed(ab.CHILDREN):
            try:
                ab.stop(child)
            except Exception as error:
                cleanup_errors.append(type(error).__name__)
        if cleanup_errors:
            ab.dump(root / "status.json", {"state": "cleanup_failed", "errors": cleanup_errors})
            raise RuntimeError("paced_cleanup_failed")
    ab.dump(root / "status.json", {"state": "complete", "completed": len(results),
                                  "direct_only": args.direct_only})


if __name__ == "__main__":
    def interrupted(*_):
        raise RuntimeError("paced_interrupted")
    signal.signal(signal.SIGTERM, interrupted)
    try:
        main()
    finally:
        for child in reversed(ab.CHILDREN):
            ab.stop(child)
