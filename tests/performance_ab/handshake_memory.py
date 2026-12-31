"""Linux handshake memory comparison against soo or soga. See handshake_memory.md."""
import argparse
import concurrent.futures
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import select
import signal
import socket
import stat
import statistics
import subprocess
import sys
import threading
import time
import types

import auxiliary as aux
import run_test_bundle as groups


LOOPBACK = "127.0.0.1"
LEVELS = (0, 64, 256, 0)
WINDOW = 2
INTERVAL = 0.25
BURST_INTERVAL = 0.005
WORKERS = 64
HANDSHAKE_TIMEOUT = 10  # src/config/flat.rs defaults, left unchanged in run.py
HOLD_LIMIT = 8
MAX_CONNECTIONS = 4096


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def require(condition, code):
    if not condition:
        raise RuntimeError(code)


def trial_binaries(manifest, version, before_implementation):
    if before_implementation == "soga":
        require(manifest["before"]["sha256"] != manifest["after"]["sha256"], "same_binary_different_roles")
    implementation = before_implementation if version == "before" else "soo"
    return implementation, {implementation: manifest[version]["path"], "mihomo": manifest["mihomo"]["path"]}


def verify_trial(directory, binaries, implementation, protocol, pids, port, socks):
    """Verify run_case's real launch role before driving either memory workload."""
    config = json.loads((directory / "client.json").read_bytes())
    proxy = config["proxies"][0]
    require(proxy["server"] == LOOPBACK and proxy["port"] == port and proxy["type"] == protocol
            and socks == f"{LOOPBACK}:{config['mixed-port']}", "proxy_mismatch")
    options = dict(line.split("=", 1) for line in (directory / "server.conf").read_text().splitlines())
    require(options["listen"] == LOOPBACK and options["proxy_protocol"] == "false"
            and options["server_type"] == {"vmess": "v2ray", "ssr": "ssr"}[protocol],
            "server_options_changed")
    if implementation == "soo":
        require(options["soo_allow_http_loopback"] == "true"
                and options["soo_state_database"] == str(directory / "traffic.sqlite3")
                and "soo_handshake_timeout_secs" not in options and "soo_max_connections" not in options,
                "soo_options_changed")
    else:
        limits = ("user_conn_limit", "user_tcp_limit", "user_speed_limit", "node_speed_limit")
        require(implementation == "soga" and "soo_state_database" not in options
                and "soo_allow_http_loopback" not in options and all(options[key] == "0" for key in limits),
                "soga_options_changed")
    for role, path in (("server", binaries[implementation]), ("mihomo", binaries["mihomo"])):
        require(Path(f"/proc/{pids[role]}/exe").samefile(path), "binary_identity_mismatch")
    return config["mixed-port"]


def drive():
    """An independent client process. A one-byte reply commits each evidence file."""
    opened, sessions = [], []
    lock = threading.Lock()
    info = json.loads(sys.stdin.readline())
    server, socks, target = [(LOOPBACK, info[key]) for key in ("server", "socks", "target")]
    # Only partial initial reads: no complete SSR header or VMess auth ID.
    prefix = {"ssr": b"\x16\x03\x01\x00", "vmess": bytes(4)}[info["protocol"]]

    def close():
        for sock, _ in opened:
            sock.close()
        opened.clear()
        for session in sessions:
            session.close()
        sessions.clear()

    def connect(index):
        started = time.monotonic()
        session = None
        try:
            session = aux.Session(socks, target)
            ready = time.monotonic()
            with lock:
                sessions.append(session)
            return dict(session.exchange(), started_monotonic=started, socks_ready_monotonic=ready)
        except Exception as exc:
            return {"error_type": type(exc).__name__, "attempt": index,
                    "connection": session.identity if session else None, "started_monotonic": started,
                    "failed_monotonic": time.monotonic()}

    def ping(session):
        started = time.monotonic()
        try:
            return session.exchange()
        except Exception as exc:
            return {"error_type": type(exc).__name__, "connection": session.identity,
                    "started_monotonic": started, "failed_monotonic": time.monotonic()}

    try:
        with concurrent.futures.ThreadPoolExecutor(max_workers=WORKERS) as pool:
            for index, text in enumerate(sys.stdin):
                action, count = json.loads(text)
                rows = []
                try:
                    if count == 0:
                        close()
                    elif action == "first-read":
                        while len(opened) < count:
                            sock = socket.create_connection(server, timeout=aux.IO_TIMEOUT)
                            opened.append([sock, 0])
                            sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                        for entry in opened:
                            sock, pos = entry
                            require(pos < len(prefix), "prefix_exhausted")
                            sock.sendall(prefix[pos:pos + 1])
                            entry[1] += 1
                            rows.append({"port": sock.getsockname()[1], "inode": os.fstat(sock.fileno()).st_ino,
                                         "sent_bytes": pos + 1, "sent_monotonic": time.monotonic()})
                    elif action == "burst":
                        rows.extend(pool.map(connect, range(count - len(sessions))))
                    elif action == "ping":
                        rows.extend(pool.map(ping, sessions))
                    else:
                        raise RuntimeError("unknown_driver_action")
                finally:
                    groups.write_json(Path(f"driver-{index}.json"), rows)
                if any("error_type" in row for row in rows):
                    raise RuntimeError("driver_operation_failed")
                os.write(1, b"K")
    finally:
        close()


def socket_fds(pid):
    result = {}
    for fd in Path(f"/proc/{pid}/fd").iterdir():
        try:
            item = fd.stat()
        except FileNotFoundError:
            continue
        if stat.S_ISSOCK(item.st_mode):
            result[item.st_ino] = int(fd.name)
    return result


def tcp_snapshot(pids, port, peer_role):
    # /proc/net/tcp is namespace-wide. Require both endpoints to be open FDs
    # in the expected processes; the listener and backlog alone never qualify.
    server, peer = (socket_fds(pids[role]) for role in ("server", peer_role))
    address = int.from_bytes(socket.inet_aton(LOOPBACK), sys.byteorder)
    listener, accepted, clients = None, {}, {}
    for line in Path("/proc/net/tcp").read_text().splitlines()[1:]:
        columns = line.split()
        src, dst = (tuple(int(x, 16) for x in field.split(":")) for field in columns[1:3])
        if (address, port) not in (src, dst):
            continue
        state = int(columns[3], 16)
        tx, rx = (int(x, 16) for x in columns[4].split(":"))
        inode = int(columns[9])
        if src == (address, port) and state == 0x0A:
            if inode not in server or rx or listener is not None:
                return None
            listener = {"inode": inode, "fd": server[inode], "backlog": rx}
            continue
        if state != 0x01:
            if inode in (server if src == (address, port) else peer):
                return None
            continue
        if tx or rx or src[0] != address or dst[0] != address:
            return None
        if src == (address, port):
            holder, table, key = server, accepted, dst[1]
        else:
            holder, table, key = peer, clients, src[1]
        if inode not in holder or key in table:
            return None
        table[key] = {"fd": holder[inode], "inode": inode, "tx": tx, "rx": rx}
    if listener is None or accepted.keys() != clients.keys():
        return None
    return {"listener": listener, "peer_role": peer_role, "address": LOOPBACK, "server_port": port,
            "established": [{"port": key, "server": accepted[key], "peer": clients[key]}
                            for key in sorted(accepted)]}


def prove(pids, port, mode, count, sent, check):
    deadline = time.monotonic() + 2
    previous = previous_time = None
    while time.monotonic() < deadline:
        check()
        current = tcp_snapshot(pids, port, "driver" if mode == "first-read" else "mihomo")
        if current and len(current["established"]) == count:
            if mode == "first-read":
                peers = {row["port"]: row["peer"]["inode"] for row in current["established"]}
                require(len(sent) == count and peers == {r["port"]: r["inode"] for r in sent},
                        "driver_peers_mismatch")
            # Confirm empty RX again after the first empty client TX observation.
            if current == previous:
                checked = time.monotonic()
                encoded = json.dumps(previous, sort_keys=True, separators=(",", ":")).encode()
                return dict(current, first_check_monotonic=previous_time, checked_monotonic=checked,
                            first_check_sha256=hashlib.sha256(encoded).hexdigest())
        previous = current
        previous_time = time.monotonic()
        time.sleep(0.01)
    raise RuntimeError("accepted_socket_evidence_missing")


def measure(base, directory, driver, pids, mode, port, target, check):
    pids = dict(pids, driver=driver.pid)
    require(len(set(pids.values())) == 4, "distinct_processes_required")
    starts = {name: base.process(pid)["start_ticks"] for name, pid in pids.items()}
    stages, commands, identities, first_ids = [], [], set(), set()
    active_since = None

    def sample():
        check()
        begin = time.monotonic()
        processes = {name: base.process(pid) for name, pid in pids.items()}
        for name, item in processes.items():
            require(item["start_ticks"] == starts[name], "process_identity_changed")
        return {"sample_monotonic": begin, "end_monotonic": time.monotonic(), "processes": processes}

    def request(action, count):
        path = directory / f"driver-{len(commands)}.json"
        started = time.monotonic()
        command = {"action": action, "count": count, "file": path.name, "started_monotonic": started}
        commands.append(command)
        driver.stdin.write((json.dumps([action, count]) + "\n").encode())
        driver.stdin.flush()
        timed = action == "burst" and count > 0
        observations = []
        try:
            next_sample = started
            while True:
                check()
                now = time.monotonic()
                require(now - started < HOLD_LIMIT, "driver_deadline")
                if timed and now >= next_sample:
                    observations.append(sample())
                    next_sample = now + BURST_INTERVAL
                delay = max(0, next_sample - time.monotonic()) if timed else 0.05
                if select.select([driver.stdout], [], [], delay)[0]:
                    require(driver.stdout.read(1) == b"K", "driver_failed")
                    require(time.monotonic() - started < HOLD_LIMIT, "driver_deadline")
                    break
        finally:
            command["finished_monotonic"] = time.monotonic()
            if timed:
                groups.write_json(directory / f"burst-{count}.json", observations)
        rows = json.loads(path.read_bytes())
        command.update(sha256=digest(path), events=len(rows))
        return rows, observations

    def checkpoint(count, sent):
        sockets = prove(pids, port, mode, count, sent, check)
        live = aux.target_count(target, count if mode == "burst" else 0)
        with target.lock:
            require(target.identities == identities, "target_identity_mismatch")
        return {"sockets": sockets, "target": live, "processes": sample()}

    initial = sample()
    result = {"mode": mode, "pids": pids, "start_ticks": starts, "initial": initial,
              "stages": stages, "commands": commands}
    try:
        for index, count in enumerate(LEVELS):
            check()
            stage = {"sessions": count}
            stages.append(stage)
            if count and active_since is None:
                active_since = time.monotonic()
            first, samples = request(mode, count)
            if mode == "burst" and count:
                path = directory / f"burst-{count}.json"
                previous = len(identities)
                identities.update(row["connection"] for row in first)
                require(len(first) == count - previous and len(identities) == count, "burst_count")
                require(all(x["sequence"] == 1 and x["kind"] == "P" and x["payload_bytes"] == 32
                            and x["started_monotonic"] <= x["socks_ready_monotonic"]
                            <= x["sent_monotonic"] <= x["ack_monotonic"]
                            and x["ack_monotonic"] - x["started_monotonic"] < HANDSHAKE_TIMEOUT
                            for x in first), "first_echo_incomplete")
                edges = sorted((row[key], delta) for row in first for key, delta in
                               [("started_monotonic", 1), ("ack_monotonic", -1)])
                peak = active = 0
                for _, delta in edges:
                    active += delta
                    peak = max(peak, active)
                overlap = [sum(r["started_monotonic"] <= point["sample_monotonic"]
                               and point["end_monotonic"] <= r["ack_monotonic"] for r in first)
                           for point in samples]
                busy = [point for point, n in zip(samples, overlap) if n > 0]
                require(max(overlap, default=0) >= 2, "no_concurrent_burst_evidence")
                stage["burst"] = {"file": path.name, "sha256": digest(path), "samples": len(samples),
                                  "peak_client_in_flight": peak, "in_flight_samples": len(busy),
                                  "in_flight_by_sample": overlap, "max_sampled_in_flight": max(overlap),
                                  "max_sample_gap_seconds": max(
                                      (b["sample_monotonic"] - a["sample_monotonic"]
                                       for a, b in zip(samples, samples[1:])), default=None),
                                  "peak_sampled_server_rss_kib": max(
                                      p["processes"]["server"]["rss_kib"] for p in busy)}
            before = stage["before"] = checkpoint(count, first)
            if index == 2:
                old = stages[1]["after"]["sockets"]["established"]
                require(all(r in before["sockets"]["established"] for r in old), "first_wave_lost")
                if mode == "first-read":
                    first_ids = {r["port"] for r in old}
            if index == 3 and mode == "first-read":
                stage["closed_after_seconds"] = time.monotonic() - active_since
                require(stage["closed_after_seconds"] < HANDSHAKE_TIMEOUT, "handshake_timeout")
            window = aux.sample_stage(base, pids, WINDOW, INTERVAL)
            path = directory / f"window-{index}.json"
            groups.write_json(path, window)
            require(len(window) == WINDOW / INTERVAL and all(
                0 <= point["sample_monotonic"] - point["planned_monotonic"] < INTERVAL
                and all(point["processes"][key]["start_ticks"] == start for key, start in starts.items())
                for point in window), "invalid_window")
            stage.update(file=path.name, sha256=digest(path), samples=len(window),
                         rss_median_kib={k: statistics.median(p["processes"][k]["rss_kib"] for p in window)
                                         for k in pids},
                         rss_peak_sampled_kib={k: max(p["processes"][k]["rss_kib"] for p in window)
                                               for k in pids})
            last, _ = request("ping" if mode == "burst" else mode, count)
            if mode == "burst" and count:
                require(len(last) == count and {r["connection"] for r in last} == identities
                        and all(r["kind"] == "P" and r["payload_bytes"] == 32
                                and r["sequence"] == (3 if r["connection"] in first_ids else 2)
                                for r in last), "post_echo_mismatch")
                if index == 1:
                    first_ids = identities.copy()
            if mode == "first-read" and count:
                for offset, rows in ((1, first), (2, last)):
                    require(all(row["sent_bytes"] == offset + (2 if row["port"] in first_ids else 0)
                                for row in rows), "partial_header_progress")
            after = stage["after"] = checkpoint(count, last)
            require(before["sockets"]["listener"] == after["sockets"]["listener"]
                    == stages[0]["before"]["sockets"]["listener"], "listener_changed")
            require(before["sockets"]["established"] == after["sockets"]["established"],
                    "accepted_socket_changed")
            if count and mode == "first-read":
                stage["held_seconds"] = time.monotonic() - active_since
                require(stage["held_seconds"] < HOLD_LIMIT, "first_read_hold_limit")
            rss = stage["rss_median_kib"]["server"]
            delta = rss - stages[0]["rss_median_kib"]["server"]
            stage["server_delta_kib"] = delta
            if count:
                stage["server_delta_kib_per_connection"] = delta / count
        result["final"] = sample()
        result["cpu_seconds"] = {k: result["final"]["processes"][k]["cpu_seconds"]
                                 - initial["processes"][k]["cpu_seconds"] for k in pids}
        return result
    finally:
        base.dump(directory / "progress.json", result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--before-implementation", choices=("soo", "soga"), default="soo")
    parser.add_argument("--timeout", type=int, default=900)
    args = parser.parse_args()
    if sys.platform != "linux" or not 60 <= args.timeout <= 7200:
        parser.error("Linux and timeout 60..7200 seconds required")
    os.umask(0o077)
    root = args.directory.resolve(strict=True)
    output = root / "handshake-memory"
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

    def stop(child, *, normal_driver_exit=False):
        try:
            early = child.poll() is not None
            if normal_driver_exit and early:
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
                if early != normal_driver_exit:
                    errors.append("unexpected_exit_order")
        except Exception as exc:
            errors.append("stop_" + type(exc).__name__)

    def panel(*params):
        service = aux.ManagedPanelServer(*params)
        panels.append(service)
        return service

    def workload(directory, binaries, socks, _address, pids, _duration):
        port = panels[-1].proxy_port
        socks_port = verify_trial(directory, binaries, implementation, protocol, pids, port, socks)
        with (directory / "driver.log").open("wb") as log:
            driver = spawn([sys.executable, "-B", str(Path(__file__).resolve()), "--drive"],
                           directory, subprocess.PIPE, log, stdin=subprocess.PIPE)
            finished = False
            try:
                driver.stdin.write((json.dumps({"protocol": protocol, "server": port,
                                                "socks": socks_port,
                                                "target": target.server_address[1]}) + "\n").encode())
                driver.stdin.flush()
                result = measure(base, directory, driver, pids, mode, port, target, check)
                driver.stdin.close()
                require(driver.wait(timeout=5) == 0, "driver_exit_status")
                finished = True
                result["client_config_sha256"] = digest(directory / "client.json")
                return result
            finally:
                stop(driver, normal_driver_exit=finished)
                driver.stdin.close()
                driver.stdout.close()

    groups.write_json(output / "status.json", status)
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(number, interrupt)
    try:
        manifest = aux.verified_manifest(root)
        spec = importlib.util.spec_from_file_location("handshake_runner", manifest["runner"]["path"])
        base = importlib.util.module_from_spec(spec)
        sys.dont_write_bytecode = True
        spec.loader.exec_module(base)
        base.spawn, base.stop, base.workload = spawn, stop, workload
        base.http = types.SimpleNamespace(server=types.SimpleNamespace(ThreadingHTTPServer=panel))
        scripts = [Path(f).resolve() for f in (__file__, aux.__file__, groups.__file__)]
        base.dump(output / "manifest.json", {
            **manifest, "scripts": {f.name: digest(f) for f in scripts}, "levels": LEVELS,
            "before_implementation": args.before_implementation, "after_implementation": "soo",
            "workers": WORKERS, "clock_ticks_per_second": base.HZ, "timeout_seconds": args.timeout,
            "defaults_implementation": "soo",
            "handshake_timeout_seconds": HANDSHAKE_TIMEOUT, "max_connections": MAX_CONNECTIONS,
            "hold_limit_seconds": HOLD_LIMIT, "window_seconds": WINDOW,
            "sample_interval_seconds": INTERVAL, "burst_interval_seconds": BURST_INTERVAL})
        for mode in ("first-read", "burst"):
            for protocol in ("vmess", "ssr"):
                for number in (1, 2, 3):
                    order = ("after", "before") if number == 2 else ("before", "after")
                    for version in order:
                        check()
                        label = f"{mode}-{protocol}-{number}-{version}"
                        status["label"] = label
                        base.dump(output / "status.json", status)
                        require(aux.verified_manifest(root) == manifest, "input_changed")
                        implementation, binaries = trial_binaries(manifest, version, args.before_implementation)
                        target = aux.Target()
                        result = base.run_case(output, binaries, protocol, implementation, label, 0,
                                               "%s:%d" % target.server_address, os.getpid())
                        require(result["implementation"] == implementation, "implementation_mismatch")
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
        require(aux.verified_manifest(root) == manifest, "input_changed")
        recorded = json.loads((output / "manifest.json").read_bytes())
        require(recorded["scripts"] == {f.name: digest(f) for f in scripts}, "script_changed")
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
            status["state"] = "complete" if len(results) == 24 and len(cleanup) == 72 else "failed"
        groups.write_json(output / "status.json", status)
    print(json.dumps({key: status[key] for key in ("state", "completed", "label")}))
    return 0 if status["state"] == "complete" else 1


if __name__ == "__main__":
    if sys.argv[1:] == ["--drive"]:
        drive()
    else:
        sys.exit(main())
