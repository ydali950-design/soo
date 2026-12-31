"""Linux VMess capacity transition experiment. See capacity_transition.md."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import signal
import statistics
import subprocess
import sys
import threading
import time
import types

import auxiliary as aux
import run_test_bundle as groups


LARGE = (b"U", 32768)
SMALL = (b"P", 32)
WORKERS = 16
WINDOW = 5
INTERVAL = 0.25


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def raw_file(path, rows):
    with path.open("x", encoding="utf-8") as handle:
        json.dump(rows, handle, separators=(",", ":"))
    return {"file": path.name, "sha256": digest(path), "count": len(rows)}


def latency(rows):
    ms = sorted((r["ack_monotonic"] - r["sent_monotonic"]) * 1000 for r in rows)
    if not ms:
        return {"count": 0}
    return {"count": len(ms), "p50_ms": ms[(len(ms) - 1) // 2],
            "p95_ms": ms[(len(ms) - 1) * 95 // 100], "max_ms": ms[-1]}


def measure(base, directory, socks, target, pids, levels, args, check):
    sessions = []
    lock = threading.Lock()
    first = {name: base.process(pid) for name, pid in pids.items()}

    def verify(processes):
        for name, current in processes.items():
            if current["start_ticks"] != first[name]["start_ticks"]:
                raise RuntimeError("process_identity_changed")

    def snapshot():
        check()
        values = {name: base.process(pid) for name, pid in pids.items()}
        verify(values)
        return {"processes": values, "host_cpu": base.host_cpu(), "monotonic": time.monotonic()}

    def window(label):
        count = len(sessions)
        before = aux.target_count(target, count)
        samples = aux.sample_stage(base, pids, WINDOW, INTERVAL)
        after = aux.target_count(target, count)
        check()
        for sample in samples:
            verify(sample["processes"])
            if not 0 <= sample["sample_monotonic"] - sample["planned_monotonic"] < INTERVAL:
                raise RuntimeError("missed_rss_sample_slot")
        if len(samples) != WINDOW / INTERVAL:
            raise RuntimeError("incomplete_rss_window")
        return {"sessions": count, "target_before": before, "target_after": after,
                "rss_median_kib": {k: statistics.median(x["processes"][k]["rss_kib"]
                                                       for x in samples) for k in pids},
                "samples": raw_file(directory / (label + "-samples.json"), samples)}

    def connect(_):
        check()
        session = aux.Session(socks, target.server_address)
        with lock:
            sessions.append(session)
        return session.exchange(*LARGE)

    def phase(name, pattern):
        # Every wave is a barrier. No unsolicited ping between the large and small waves.
        label = f"{len(sessions)}-{name}"
        events, checkpoints = [], []

        def exchange(session):
            check()
            return session.exchange(*request)

        start = snapshot()
        for index, request in enumerate(pattern, 1):
            check()
            wave = list(pool.map(exchange, sessions))
            events.extend(wave)
            if name == "small" and index <= 3:
                checkpoints.append({"small_requests": index, "snapshot": snapshot(),
                                    "small_echo": latency(wave),
                                    "target": aux.target_count(target, len(sessions))})
        end = snapshot()
        if len(events) != len(sessions) * len(pattern):
            raise RuntimeError("incomplete_wave")
        rss = window(label)
        large = [x for x in events if x["kind"] == "U"]
        small = [x for x in events if x["kind"] == "P"]
        cpu = {k: end["processes"][k]["cpu_seconds"] - start["processes"][k]["cpu_seconds"]
               for k in pids}
        if min(cpu.values()) < 0:
            raise RuntimeError("cpu_counter_reversed")
        return {"start": start, "end": end, "cpu_seconds": cpu,
                "elapsed_seconds": end["monotonic"] - start["monotonic"],
                "request_payload_bytes": sum(x["payload_bytes"] for x in events),
                "echo_payload_bytes": len(small) * SMALL[1], "ack_bytes": len(large) * 17,
                "upload_ack": latency(large), "small_echo": latency(small),
                "checkpoints": checkpoints, "window": rss,
                "events": raw_file(directory / (label + "-events.json"), events)}

    result = {"mode": "capacity-transition", "pids": pids, "initial_processes": first,
              "levels": [0, *levels, 0], "stages": []}
    burst = [SMALL] * args.small_requests
    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=WORKERS) as pool:
            result["initial"] = window("initial")
            initial = result["initial"]["rss_median_kib"]["server"]
            for count in levels:
                check()
                ramp = []
                while len(sessions) < count:
                    batch = min(WORKERS, count - len(sessions))
                    ramp.extend(pool.map(connect, range(batch)))
                # Re-prime all established sessions, including those retained from 64.
                ramp.extend(pool.map(lambda session: session.exchange(*LARGE), sessions))
                stage = {"sessions": count, "ramp": raw_file(directory / f"{count}-ramp.json", ramp),
                         "target_ready": aux.target_count(target, count)}
                stage["large"] = phase("large", [LARGE] * args.cycles)
                stage["small"] = phase("small", burst * args.cycles)
                stage["alternating"] = phase("alternating", ([LARGE] + burst) * args.cycles)
                # The next phase's first wave verifies its predecessor's idle window.
                # Only the final window needs an extra echo, outside the measured work.
                stage["post_window_echo"] = raw_file(directory / f"{count}-post.json",
                                                     aux.alive(pool, sessions))
                stage["target_end"] = aux.target_count(target, count)
                large, small, alternating = (stage[k] for k in ("large", "small", "alternating"))
                for key in ("request_payload_bytes", "echo_payload_bytes", "ack_bytes"):
                    if large[key] + small[key] != alternating[key]:
                        raise RuntimeError("unequal_verified_traffic")
                stage["grouped_server_cpu_seconds"] = (large["cpu_seconds"]["server"]
                                                       + small["cpu_seconds"]["server"])
                stage["alternating_server_cpu_seconds"] = alternating["cpu_seconds"]["server"]
                stage["server_rss_drop_after_small_kib"] = (
                    large["window"]["rss_median_kib"]["server"] -
                    small["window"]["rss_median_kib"]["server"])
                for part in (large, small, alternating):
                    rss = part["window"]["rss_median_kib"]["server"]
                    part["server_delta_kib_per_connection"] = (rss - initial) / count
                result["stages"].append(stage)
    finally:
        # No connection worker can still append a session after the executor joins.
        for session in sessions:
            session.close()
        sessions.clear()
    result["closed"] = window("closed")
    result["server_close_residual_kib"] = result["closed"]["rss_median_kib"]["server"] - initial
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--cycles", type=int, default=8)
    parser.add_argument("--small-requests", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=1800)
    args = parser.parse_args()
    if not sys.platform.startswith("linux"):
        parser.error("Linux required")
    if not (1 <= args.cycles <= 32 and 3 <= args.small_requests <= 8 and 60 <= args.timeout <= 7200):
        parser.error("cycles 1..32, small-requests 3..8, timeout 60..7200")
    os.umask(0o077)
    root = args.directory.resolve(strict=True)
    output = root / "capacity-transition"
    output.mkdir()
    results, cleanup, errors, panels = [], [], [], []
    base = target = interrupted = None
    label = "setup"
    deadline = time.monotonic() + args.timeout

    def interrupt(number, _frame):
        nonlocal interrupted
        interrupted = number

    def check():
        if interrupted is not None:
            raise InterruptedError("signal_received")
        if time.monotonic() >= deadline:
            raise TimeoutError("experiment_deadline")

    def spawn(argv, cwd, stdout, stderr):
        check()
        child = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.DEVNULL,
                                 stdout=stdout, stderr=stderr, start_new_session=True)
        base.CHILDREN.append(child)
        return child

    def stop(child):
        # Keep the other child and panel teardown reachable even on a cleanup error.
        try:
            early = child.poll() is not None
            outcome = groups.stop_group(child)
            cleanup.append(dict(outcome, pid=child.pid, returncode=child.poll(), early_exit=early))
            if child.returncode is None or outcome["remaining_live_pids"]:
                errors.append("group_not_reaped")
            else:
                base.CHILDREN.remove(child)
                if early:
                    errors.append("unexpected_early_exit")
                if outcome["kill_sent"]:
                    errors.append("forced_child_kill")
                elif child.returncode not in (0, -signal.SIGTERM):
                    errors.append("unexpected_child_status")
        except Exception as exc:
            errors.append("stop_" + type(exc).__name__)

    def panel(*params):
        service = aux.ManagedPanelServer(*params)
        panels.append(service)
        return service

    def workload(directory, _binaries, socks, _address, pids, _duration):
        host, port = socks.rsplit(":", 1)
        if host != "127.0.0.1":
            raise ValueError("socks_not_loopback")
        return measure(base, directory, (host, int(port)), target, pids, levels, args, check)

    status = {"state": "running", "completed": 0, "label": label}
    groups.write_json(output / "status.json", status)
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(number, interrupt)
    try:
        manifest = aux.verified_manifest(root)
        spec = importlib.util.spec_from_file_location("transition_runner", manifest["runner"]["path"])
        base = importlib.util.module_from_spec(spec)
        sys.dont_write_bytecode = True
        spec.loader.exec_module(base)
        base.spawn, base.stop, base.workload = spawn, stop, workload
        base.http = types.SimpleNamespace(server=types.SimpleNamespace(ThreadingHTTPServer=panel))
        scripts = [Path(f).resolve() for f in (__file__, aux.__file__, groups.__file__)]
        base.dump(output / "manifest.json", {
            **manifest, "scripts": {f.name: digest(f) for f in scripts},
            "cycles": args.cycles, "small_requests": args.small_requests,
            "timeout_seconds": args.timeout, "workers": WORKERS, "clock_ticks_per_second": base.HZ,
            "window_seconds": WINDOW, "sample_interval_seconds": INTERVAL,
            "large_payload_bytes": LARGE[1], "small_payload_bytes": SMALL[1]})
        target = aux.Target()
        for levels in ((64, 256), (64,)):
            for round_number in (1, 2, 3):
                order = ("before", "after") if round_number % 2 else ("after", "before")
                for version in order:
                    check()
                    label = f"vmess-{levels[-1]}-{round_number}-{version}"
                    status["label"] = label
                    base.dump(output / "status.json", status)
                    if aux.verified_manifest(root) != manifest:
                        raise RuntimeError("input_changed")
                    binaries = {"soo": manifest[version]["path"], "mihomo": manifest["mihomo"]["path"]}
                    result = base.run_case(output, binaries, "vmess", "soo", label, 0,
                                           "%s:%d" % target.server_address, os.getpid())
                    check()
                    if errors or base.CHILDREN or panels[-1].serve_thread.is_alive() or target.errors:
                        raise RuntimeError("case_cleanup_or_target_failed")
                    result.update(valid=True, version=version, round=round_number,
                                  server_sha256=manifest[version]["sha256"], cleanup=cleanup[-2:])
                    base.dump(output / label / "result.json", result)
                    results.append(result)
                    status["completed"] = len(results)
                    base.dump(output / "results.json", results)
        if aux.verified_manifest(root) != manifest:
            raise RuntimeError("input_changed")
    except BaseException as exc:
        status.update(state="failed", error_type=type(exc).__name__)
        # Keep only fixed local error codes, never arbitrary exception text.
        if isinstance(exc, (RuntimeError, ValueError)) and str(exc).isascii() and str(exc).isidentifier():
            status["error_code"] = str(exc)
    finally:
        for child in reversed(list(getattr(base, "CHILDREN", []))):
            stop(child)
        for service in panels:
            try:
                if service.fileno() >= 0:
                    thread = getattr(service, "serve_thread", None)
                    if thread and thread.is_alive():
                        service.shutdown()
                    service.server_close()
            except Exception as exc:
                errors.append("panel_" + type(exc).__name__)
        if target is not None:
            try:
                target.close()
                if target.errors or target.sockets:
                    errors.append("target_failed")
            except Exception as exc:
                errors.append("target_" + type(exc).__name__)
        if any(thread is not threading.main_thread() for thread in threading.enumerate()):
            errors.append("thread_not_joined")
        groups.write_json(output / "target-errors.json", target.errors if target else [])
        if errors:
            status.update(state="cleanup_failed", cleanup_errors=errors)
        if interrupted is not None or time.monotonic() >= deadline:
            status.update(signal=interrupted, timed_out=time.monotonic() >= deadline)
            if status["state"] == "running":
                status["state"] = "failed"
        status["cleanup"] = cleanup
        if status["state"] == "running":
            status["state"] = "complete" if len(results) == 12 and len(cleanup) == 24 else "failed"
        groups.write_json(output / "status.json", status)
    print(json.dumps({key: status[key] for key in ("state", "completed", "label")}))
    return 0 if status["state"] == "complete" else 1


if __name__ == "__main__":
    sys.exit(main())
