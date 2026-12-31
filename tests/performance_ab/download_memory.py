"""Linux soo download working-set comparison. See download_memory.md."""
import argparse
import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import select
import signal
import statistics
import subprocess
import sys
import threading
import time
import types

import auxiliary as aux
import handshake_memory as handshake
import run_test_bundle as groups
from handshake_memory import LOOPBACK, digest, require


LARGE, SMALL = 65536, 32
WORKERS, SMALL_WAVES = 16, 3
WINDOW, INTERVAL = 5, 0.25
COMMAND_LIMIT = 10


def drive(socks_port, target_port):
    """Keep clients in a separate process, with one command outstanding at a time."""
    sessions = []

    def close():
        for session in sessions:
            if session is not None:
                session.close()
        sessions.clear()

    def exchange(slot):
        started = time.monotonic()
        session = sessions[slot]
        row = {"slot": slot, "started_monotonic": started}
        try:
            if session is None:
                session = aux.Session((LOOPBACK, socks_port), (LOOPBACK, target_port))
                sessions[slot] = session
                row["socks_ready_monotonic"] = time.monotonic()
            row.update(session.exchange(b"P", size))
        except Exception as exc:
            row.update(connection=session.identity if session else None,
                       error_type=type(exc).__name__, failed_monotonic=time.monotonic())
        return row

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=WORKERS) as pool:
            os.write(1, b"R")
            for line in sys.stdin:
                name, count, size = json.loads(line)
                first = len(sessions) if count > len(sessions) else 0
                rows = []
                if not count:
                    close()
                else:
                    sessions.extend([None] * (count - len(sessions)))
                    for start in range(first, count, WORKERS):
                        batch = list(pool.map(exchange, range(start, min(start + WORKERS, count))))
                        rows.extend(batch)
                        if any("error_type" in item for item in batch):
                            break
                # End the CPU interval before encoding the full event list.
                os.write(1, b"K")
                require(sys.stdin.readline() == "write\n", "missing_write_barrier")
                groups.write_json(Path(f"{name}-events.json"), rows)
                os.write(1, b"W")
    finally:
        close()


def latency(rows, start="sent_monotonic"):
    ms = sorted((row["ack_monotonic"] - row[start]) * 1000 for row in rows)
    return {"count": len(ms), "p50_ms": ms[(len(ms) - 1) // 2],
            "p95_ms": ms[(len(ms) - 1) * 95 // 100], "max_ms": ms[-1]}


def measure(base, directory, driver, pids, port, target, check):
    pids = dict(pids, driver=driver.pid)
    require(len(set(pids.values())) == 4, "distinct_processes_required")
    starts = {k: base.process(pid)["start_ticks"] for k, pid in pids.items()}
    ledger, commands, windows = {}, [], []
    result = {"mode": "download-memory", "pids": pids, "start_ticks": starts,
              "commands": commands, "windows": windows, "stages": []}
    listener, retained = None, []

    def wait(marker, deadline):
        while time.monotonic() < deadline:
            check()
            if select.select([driver.stdout], [], [], 0.05)[0]:
                require(driver.stdout.read(1) == marker, "driver_failed")
                require(time.monotonic() < deadline, "driver_deadline")
                return
        raise TimeoutError("driver_deadline")

    def verify(items):
        require(all(items[k]["start_ticks"] == v for k, v in starts.items()), "process_identity_changed")

    def snapshot():
        check()
        begin = time.monotonic()
        processes = {k: base.process(pid) for k, pid in pids.items()}
        verify(processes)
        return {"sample_monotonic": begin, "end_monotonic": time.monotonic(), "processes": processes}

    def cpu(first, last):
        values = {k: last["processes"][k]["cpu_seconds"] - first["processes"][k]["cpu_seconds"]
                  for k in pids}
        require(min(values.values()) >= 0, "cpu_counter_reversed")
        return values

    def request(name, count, size):
        command = {"name": name, "sessions": count, "payload_bytes": size, "start": snapshot()}
        commands.append(command)
        deadline = time.monotonic() + COMMAND_LIMIT
        driver.stdin.write((json.dumps([name, count, size]) + "\n").encode())
        driver.stdin.flush()
        wait(b"K", deadline)
        end = command["end"] = snapshot()
        driver.stdin.write(b"write\n")
        driver.stdin.flush()
        command["cpu_seconds"] = cpu(command["start"], end)
        wait(b"W", deadline)
        path = directory / f"{name}-events.json"
        rows = json.loads(path.read_bytes())
        command.update(file=path.name, sha256=digest(path), events=len(rows),
                       failures=sum("error_type" in row for row in rows))
        require(not command["failures"], "echo_failed")
        new = count > len(ledger)
        first = len(ledger) if new else 0
        require([row["slot"] for row in rows] == list(range(first, count)), "incomplete_wave")
        for row in rows:
            slot, identity = row["slot"], row["connection"]
            if new:
                require(row["started_monotonic"] <= row["socks_ready_monotonic"] <= row["sent_monotonic"],
                        "invalid_connect_times")
                ledger[slot] = (identity, 0)
            expected, prior = ledger[slot]
            require(identity == expected and row["sequence"] == prior + 1
                    and row["kind"] == "P" and row["payload_bytes"] == size
                    and command["start"]["end_monotonic"] <= row["started_monotonic"]
                    <= row["sent_monotonic"] <= row["ack_monotonic"] <= end["sample_monotonic"],
                    "invalid_echo")
            ledger[slot] = (identity, prior + 1)
        require(len({item[0] for item in ledger.values()}) == len(ledger), "duplicate_identity")
        if rows:
            command["echo"] = latency(rows)
            command["echo_payload_bytes"] = len(rows) * size
            if new:
                command["connect_first_echo"] = latency(rows, "started_monotonic")
        return rows

    def checkpoint(count):
        nonlocal listener, retained
        sockets = handshake.prove(pids, port, "burst", count, [], check)
        if listener is None:
            listener = sockets["listener"]
        require(sockets["listener"] == listener, "listener_changed")
        if count:
            require(all(item in sockets["established"] for item in retained), "connection_changed")
        retained = sockets["established"]
        live = aux.target_count(target, count)
        with target.lock:
            require(target.identities == {item[0] for item in ledger.values()}, "target_identity_mismatch")
        return {"sockets": sockets, "target": live}

    def window(name, count):
        before = checkpoint(count)
        points = aux.sample_stage(base, pids, WINDOW, INTERVAL)
        path = directory / f"{name}-window.json"
        evidence = {"before": before, "samples": points, "after": None}
        groups.write_json(path, evidence)
        evidence["after"] = checkpoint(count)
        completed = path.with_suffix(".json.tmp")
        groups.write_json(completed, evidence)
        completed.replace(path)
        check()
        require(len(points) == WINDOW / INTERVAL, "incomplete_window")
        for row in points:
            verify(row["processes"])
            require(0 <= row["sample_monotonic"] - row["planned_monotonic"] < INTERVAL, "late_sample")
        rss = {k: statistics.median(item["processes"][k]["rss_kib"] for item in points) for k in pids}
        entry = {"name": name, "sessions": count, "file": path.name, "sha256": digest(path),
                 "samples": len(points), "rss_median_kib": rss}
        windows.append(entry)
        entry["server_delta_kib"] = rss["server"] - windows[0]["rss_median_kib"]["server"]
        if count:
            entry["server_delta_kib_per_connection"] = entry["server_delta_kib"] / count
        return rss["server"]

    try:
        wait(b"R", time.monotonic() + COMMAND_LIMIT)
        initial = result["initial"] = snapshot()
        baseline = window("initial", 0)
        for count in (64, 256):
            request(f"{count}-first", count, LARGE)
            request(f"{count}-large", count, LARGE)
            large = window(f"{count}-large", count)
            small = []
            for wave in range(1, SMALL_WAVES + 1):
                small.extend(request(f"{count}-small-{wave}", count, SMALL))
            small_rss = window(f"{count}-small", count)
            request(f"{count}-alive", count, SMALL)
            result["stages"].append({"sessions": count, "small_echo": latency(small),
                                     "server_rss_drop_after_small_kib": large - small_rss})
        request("close", 0, 0)
        result["server_close_residual_kib"] = window("closed", 0) - baseline
        final = result["final"] = snapshot()
        result["cpu_seconds"] = cpu(initial, final)
        return result
    finally:
        base.dump(directory / "progress.json", result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--timeout", type=int, default=900)
    args = parser.parse_args()
    if sys.platform != "linux" or not 60 <= args.timeout <= 7200:
        parser.error("Linux and timeout 60..7200 seconds required")
    os.umask(0o077)
    root = args.directory.resolve(strict=True)
    output = root / "download-memory"
    output.mkdir()
    deadline, interrupted = time.monotonic() + args.timeout, None
    base = target = None
    results, cleanup, errors, panels = [], [], [], []
    status = {"state": "running", "completed": 0, "label": "setup"}

    def interrupt(number, _frame):
        nonlocal interrupted
        interrupted = number

    def check():
        if interrupted is not None or time.monotonic() >= deadline:
            raise TimeoutError("interrupted_or_deadline")

    def spawn(argv, cwd, stdout, stderr, stdin=subprocess.DEVNULL):
        check()
        child = subprocess.Popen(argv, cwd=cwd, stdin=stdin, stdout=stdout, stderr=stderr,
                                 start_new_session=True)
        base.CHILDREN.append(child)
        return child

    def stop(child, *, finished=False):
        try:
            early = child.poll() is not None
            if finished and early:
                outcome = {"term_sent": False, "kill_sent": False,
                           "remaining_live_pids": groups.live_group(child.pid)}
            else:
                outcome = groups.stop_group(child)
            cleanup.append(dict(outcome, pid=child.pid, returncode=child.poll(), already_exited=early))
            if child.returncode is None or outcome["remaining_live_pids"]:
                errors.append("group_not_reaped")
            else:
                base.CHILDREN.remove(child)
                if outcome["kill_sent"] or child.returncode not in (0, -signal.SIGTERM):
                    errors.append("unexpected_child_status")
                if early != finished:
                    errors.append("unexpected_exit_order")
        except Exception as exc:
            errors.append("stop_" + type(exc).__name__)

    def panel(*params):
        service = aux.ManagedPanelServer(*params)
        panels.append(service)
        return service

    def workload(directory, binaries, socks, address, pids, _duration):
        config = json.loads((directory / "client.json").read_bytes())
        proxy = config["proxies"][0]
        port = panels[-1].proxy_port
        require(proxy["server"] == LOOPBACK and proxy["port"] == port and proxy["type"] == protocol
                and socks == f"{LOOPBACK}:{config['mixed-port']}"
                and address == f"{LOOPBACK}:{target.server_address[1]}", "proxy_mismatch")
        options = dict(line.split("=", 1) for line in (directory / "server.conf").read_text().splitlines())
        require(options["listen"] == LOOPBACK and options["proxy_protocol"] == "false", "server_options")
        for role, path in (("server", binaries["soo"]), ("mihomo", binaries["mihomo"])):
            require(Path(f"/proc/{pids[role]}/exe").samefile(path), "binary_identity_mismatch")
        with (directory / "driver.log").open("wb") as log:
            driver = spawn([sys.executable, "-B", str(Path(__file__).resolve()), "--drive",
                            str(config["mixed-port"]), str(target.server_address[1])],
                           directory, subprocess.PIPE, log, stdin=subprocess.PIPE)
            finished = False
            try:
                result = measure(base, directory, driver, pids, port, target, check)
                driver.stdin.close()
                require(driver.wait(timeout=5) == 0, "driver_exit_status")
                finished = True
                result["client_config_sha256"] = digest(directory / "client.json")
                return result
            finally:
                stop(driver, finished=finished)
                driver.stdin.close()
                driver.stdout.close()

    def hashes():
        scripts = (__file__, aux.__file__, groups.__file__, handshake.__file__)
        return {Path(f).name: digest(f) for f in scripts}

    groups.write_json(output / "status.json", status)
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(number, interrupt)
    try:
        manifest = aux.verified_manifest(root)
        scripts = hashes()
        spec = importlib.util.spec_from_file_location("download_runner", manifest["runner"]["path"])
        base = importlib.util.module_from_spec(spec)
        sys.dont_write_bytecode = True
        spec.loader.exec_module(base)
        base.spawn, base.stop, base.workload = spawn, stop, workload
        base.http = types.SimpleNamespace(server=types.SimpleNamespace(ThreadingHTTPServer=panel))
        base.dump(output / "manifest.json", {
            **manifest, "scripts": scripts, "workers": WORKERS, "clock_ticks_per_second": base.HZ,
            "timeout_seconds": args.timeout, "command_limit_seconds": COMMAND_LIMIT,
            "window_seconds": WINDOW, "sample_interval_seconds": INTERVAL, "small_waves": SMALL_WAVES,
            "large_payload_bytes": LARGE, "small_payload_bytes": SMALL})
        for protocol in ("vmess", "ssr"):
            for number in (1, 2, 3):
                order = ("after", "before") if number == 2 else ("before", "after")
                for version in order:
                    check()
                    label = f"{protocol}-{number}-{version}"
                    status["label"] = label
                    base.dump(output / "status.json", status)
                    require(aux.verified_manifest(root) == manifest and hashes() == scripts, "input_changed")
                    binaries = {"soo": manifest[version]["path"], "mihomo": manifest["mihomo"]["path"]}
                    target = aux.Target()
                    result = base.run_case(output, binaries, protocol, "soo", label, 0,
                                           "%s:%d" % target.server_address, os.getpid())
                    target.close()
                    base.dump(output / label / "target-errors.json", target.errors)
                    require(not (target.errors or target.sockets or errors or base.CHILDREN
                                 or panels[-1].serve_thread.is_alive()), "trial_cleanup_failed")
                    target = None
                    check()
                    result.update(valid=True, version=version, round=number,
                                  server_sha256=manifest[version]["sha256"], cleanup=cleanup[-3:])
                    base.dump(output / label / "result.json", result)
                    results.append(result)
                    status["completed"] = len(results)
                    base.dump(output / "results.json", results)
        require(aux.verified_manifest(root) == manifest and hashes() == scripts, "input_changed")
    except BaseException as exc:
        status.update(state="failed", error_type=type(exc).__name__)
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
                groups.write_json(output / "target-errors.json", target.errors)
                if target.errors or target.sockets:
                    errors.append("target_failed")
            except Exception as exc:
                errors.append("target_" + type(exc).__name__)
        if any(t is not threading.main_thread() for t in threading.enumerate()):
            errors.append("thread_not_joined")
        if errors:
            status.update(state="cleanup_failed", cleanup_errors=errors)
        if interrupted is not None or time.monotonic() >= deadline:
            status.update(signal=interrupted, timed_out=time.monotonic() >= deadline)
            if status["state"] == "running":
                status["state"] = "failed"
        status["cleanup"] = cleanup
        if status["state"] == "running":
            status["state"] = "complete" if len(results) == 12 and len(cleanup) == 36 else "failed"
        groups.write_json(output / "status.json", status)
    print(json.dumps({key: status[key] for key in ("state", "completed", "label")}))
    return 0 if status["state"] == "complete" else 1


if __name__ == "__main__":
    if sys.argv[1:2] == ["--drive"]:
        drive(int(sys.argv[2]), int(sys.argv[3]))
    else:
        sys.exit(main())
