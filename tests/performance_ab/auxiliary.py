"""Linux-only auxiliary acceptance; never part of the throughput A/B aggregate.

    python3 auxiliary.py memory DIRECTORY
    python3 auxiliary.py ratelimit DIRECTORY
    python3 auxiliary.py self-test

DIRECTORY/manifest.json must contain before, after, mihomo and runner, each with
an absolute path and SHA256. runner is the reviewed performance_ab/run.py. Both
server binaries are soo release builds. The runner starts fresh isolated services
with synthetic identities; it does not stop or change installed services.
Memory runs both protocols for three alternating before/after rounds (12 trials).
Ratelimit runs both protocols once before/after (4 trials); each trial checks
16 x 64KiB uploads, 100 P32 and 100 combined P32/U16KiB requests on an absolute
250ms schedule, with an independent unlimited user probing throughout.
Outputs are DIRECTORY/memory or DIRECTORY/ratelimit; use a new directory when
repeating the same mode. The --timeout bound defaults to 1800 seconds per mode.

The private target retains the P/U + big-endian u32 length envelope, but every
payload begins with u64 connection ID and u64 sequence. P echoes the complete
validated payload; U validates every byte and ACKs with b'A' + the 16-byte ID.
This differs from load.go's fixed-pattern/one-byte ACK and cannot be combined
with its throughput results. Only loopback addresses are used.
"""
import argparse
import concurrent.futures
import contextlib
import hashlib
import http.server
import importlib.util
import itertools
import json
import os
import pathlib
import signal
import socket
import socketserver
import statistics
import struct
import sys
import threading
import time
import types
import urllib.parse


HEADER = struct.Struct("!cI")
IDENTITY = struct.Struct("!QQ")
PATTERN = bytes((i * 31 + 17) & 255 for i in range(256))
IDS = itertools.count(1)
IO_TIMEOUT = 5.0
UNLIMITED_UUID = "22334455-6677-4889-99aa-bbccddeeff00"
UNLIMITED_PASSWORD = "aux-unlimited-fixture"


def exact(sock, count):
    data = bytearray()
    while len(data) < count:
        chunk = sock.recv(count - len(data))
        if not chunk:
            raise EOFError("peer_closed_before_complete_response")
        data.extend(chunk)
    return bytes(data)


def payload(identity, sequence, size):
    if size < IDENTITY.size or size > 65536:
        raise ValueError("payload_size")
    count = size - IDENTITY.size
    return IDENTITY.pack(identity, sequence) + (PATTERN * ((count + 255) // 256))[:count]


class Target(socketserver.ThreadingTCPServer):
    allow_reuse_address = False
    request_queue_size = 64
    daemon_threads = False
    block_on_close = True

    def __init__(self, *, socks=False):
        self.socks = socks
        self.lock = threading.Lock()
        self.sockets = set()
        self.identities = set()
        self.errors = []
        self.closing = threading.Event()
        super().__init__(("127.0.0.1", 0), TargetHandler)
        self.thread = threading.Thread(target=self.serve_forever, name="aux-target")
        self.thread.start()

    def close(self):
        self.closing.set()
        self.shutdown()
        self.thread.join(timeout=5)
        with self.lock:
            sockets = list(self.sockets)
        for sock in sockets:
            with contextlib.suppress(OSError):
                sock.shutdown(socket.SHUT_RDWR)
            sock.close()
        self.server_close()
        if self.thread.is_alive():
            raise RuntimeError("target_thread_not_stopped")


class TargetHandler(socketserver.BaseRequestHandler):
    def handle(self):
        target, sock = self.server, self.request
        with target.lock:
            target.sockets.add(sock)
        sock.settimeout(IO_TIMEOUT)
        identity, sequence = None, 0
        try:
            # Synthetic self-test endpoint only; production uses independent Mihomo.
            if target.socks:
                if exact(sock, 3) != b"\x05\x01\x00":
                    raise ValueError("socks_greeting")
                sock.sendall(b"\x05\x00")
                if exact(sock, 4) != b"\x05\x01\x00\x01":
                    raise ValueError("socks_connect")
                exact(sock, 6)
                sock.sendall(b"\x05\x00\x00\x01\x7f\x00\x00\x01\x00\x00")
            while not target.closing.is_set():
                # Idle connections must be refreshed in less than 15 seconds.
                sock.settimeout(15)
                first = sock.recv(1)
                if not first:
                    return
                sock.settimeout(IO_TIMEOUT)
                kind, size = HEADER.unpack(first + exact(sock, 4))
                if kind not in (b"P", b"U") or not 16 <= size <= 65536:
                    raise ValueError("target_frame")
                body = exact(sock, size)
                incoming, current = IDENTITY.unpack(body[:16])
                if identity is None:
                    with target.lock:
                        if incoming in target.identities:
                            raise ValueError("duplicate_connection_identity")
                        target.identities.add(incoming)
                    identity = incoming
                if incoming != identity or current != sequence + 1:
                    raise ValueError("target_sequence")
                if body != payload(incoming, current, size):
                    raise ValueError("target_payload")
                sequence = current
                sock.sendall(body if kind == b"P" else b"A" + body[:16])
        except Exception as error:
            if not target.closing.is_set():
                with target.lock:
                    target.errors.append({"identity": identity, "sequence": sequence,
                                          "error": type(error).__name__ + ":" + str(error)})
        finally:
            with target.lock:
                target.sockets.discard(sock)


class Session:
    def __init__(self, socks, target):
        self.sock = None
        self.identity = next(IDS)
        self.sequence = 0
        self.last_command = time.monotonic()
        try:
            self.sock = socket.create_connection(socks, timeout=IO_TIMEOUT)
            self.sock.settimeout(IO_TIMEOUT)
            self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
            self.sock.sendall(b"\x05\x01\x00")
            if exact(self.sock, 2) != b"\x05\x00":
                raise ValueError("socks_method")
            self.sock.sendall(b"\x05\x01\x00\x01" + socket.inet_aton(target[0]) + struct.pack("!H", target[1]))
            reply = exact(self.sock, 4)
            if reply[:3] != b"\x05\x00\x00":
                raise ValueError("socks_reply")
            sizes = {1: 4, 4: 16}
            count = exact(self.sock, 1)[0] if reply[3] == 3 else sizes.get(reply[3])
            if count is None:
                raise ValueError("socks_address")
            exact(self.sock, count + 2)
        except BaseException:
            self.close()
            raise

    def close(self):
        if self.sock is not None:
            with contextlib.suppress(OSError):
                self.sock.shutdown(socket.SHUT_RDWR)
            self.sock.close()
            self.sock = None

    def frame(self, kind, size):
        self.sequence += 1
        body = payload(self.identity, self.sequence, size)
        return HEADER.pack(kind, size) + body, body

    def exchange(self, kind=b"P", size=32):
        message, body = self.frame(kind, size)
        sent = time.monotonic()
        idle_gap = sent - self.last_command
        if idle_gap >= 12:
            raise RuntimeError("session_keepalive_gap")
        self.last_command = sent
        self.sock.sendall(message)
        expected = body if kind == b"P" else b"A" + body[:16]
        if exact(self.sock, len(expected)) != expected:
            raise ValueError("response_identity_or_payload")
        return {"connection": self.identity, "sequence": self.sequence,
                "kind": kind.decode(), "payload_bytes": size,
                "sent_monotonic": sent, "ack_monotonic": time.monotonic(),
                "idle_gap_seconds": idle_gap}

    def probe(self, planned, upload=False):
        time.sleep(max(0, planned - time.monotonic()))
        started = time.monotonic()
        if started - self.last_command >= 12:
            raise RuntimeError("session_keepalive_gap")
        message, echoed = self.frame(b"P", 32)
        ping_sequence = self.sequence
        uploaded = None
        if upload:
            frame, uploaded = self.frame(b"U", 16 * 1024)
            message += frame
        # The combined experiment deliberately puts P32 and U16KiB in one write.
        sent = time.monotonic()
        self.last_command = sent
        self.sock.sendall(message)
        send_complete = time.monotonic()
        if exact(self.sock, 32) != echoed:
            raise ValueError("probe_echo")
        echo_time = time.monotonic()
        if uploaded is not None and exact(self.sock, 17) != b"A" + uploaded[:16]:
            raise ValueError("probe_upload_ack")
        return {"connection": self.identity, "ping_sequence": ping_sequence,
                "upload_sequence": self.sequence if upload else None,
                "mode": "P32+U16KiB" if upload else "P32",
                "planned_monotonic": planned, "operation_start_monotonic": started,
                "sent_monotonic": sent, "send_complete_monotonic": send_complete,
                "echo_monotonic": echo_time,
                "upload_ack_monotonic": time.monotonic() if upload else None,
                "late_ms": (sent - planned) * 1000,
                "echo_latency_ms": (echo_time - sent) * 1000,
                "operation_latency_ms": (echo_time - started) * 1000,
                "scheduled_echo_latency_ms": (echo_time - planned) * 1000}


def alive(pool, sessions):
    return list(pool.map(lambda session: session.exchange(), sessions))


def target_count(target, expected):
    deadline = time.monotonic() + IO_TIMEOUT
    while True:
        with target.lock:
            actual, errors = len(target.sockets), len(target.errors)
        if errors:
            raise RuntimeError("target_validation_failed")
        if actual == expected:
            return {"expected": expected, "actual": actual, "checked_monotonic": time.monotonic()}
        if time.monotonic() >= deadline:
            raise RuntimeError(f"target_live_count:{actual}:expected:{expected}")
        time.sleep(0.01)


def sample_stage(base, pids, seconds, interval):
    start = time.monotonic()
    rows, slot = [], 0
    while slot * interval < seconds:
        deadline = start + slot * interval
        time.sleep(max(0, deadline - time.monotonic()))
        rows.append({"planned_monotonic": deadline, "sample_monotonic": time.monotonic(),
                     "processes": {name: base.process(pid) for name, pid in pids.items()}})
        slot += 1
    time.sleep(max(0, start + seconds - time.monotonic()))
    for name in pids:
        if len({row["processes"][name]["start_ticks"] for row in rows}) != 1:
            raise RuntimeError("process_identity_changed")
    return rows


def memory_workload(base, directory, socks, target, pids, *, target_state, counts=(0, 64, 256, 0),
                    stage_seconds=5.0, sample_seconds=0.25):
    sessions, stages, operations = [], [], []
    lock = threading.Lock()
    pool = concurrent.futures.ThreadPoolExecutor(max_workers=16, thread_name_prefix="aux-session")

    def connect(_):
        session = Session(socks, target)
        with lock:
            sessions.append(session)
        return session.exchange(b"U", 32 * 1024)

    try:
        for index, count in enumerate(counts):
            if count == 0:
                for session in sessions:
                    session.close()
                sessions.clear()
            while len(sessions) < count:
                operations.extend(alive(pool, sessions))
                operations.extend(pool.map(connect, range(min(16, count - len(sessions)))))
            before = alive(pool, sessions)
            target_before = target_count(target_state, count)
            rows = sample_stage(base, pids, stage_seconds, sample_seconds)
            after = alive(pool, sessions)
            target_after = target_count(target_state, count)
            base.dump(directory / f"memory-stage-{index}-samples.json", rows)
            stage = {"sessions": count, "live_before": before, "live_after": after,
                     "target_before": target_before, "target_after": target_after,
                     "window_seconds": stage_seconds, "sample_interval_seconds": sample_seconds,
                     "sample_count": len(rows), "rss_median_kib": {
                         name: statistics.median(row["processes"][name]["rss_kib"] for row in rows)
                         for name in pids}}
            stages.append(stage)
            base.dump(directory / "memory-progress.json", {"stages": stages, "operations": operations})
        baseline = stages[0]["rss_median_kib"]["server"]
        for stage in stages[1:-1]:
            stage["server_delta_kib_per_connection"] = (
                stage["rss_median_kib"]["server"] - baseline) / stage["sessions"]
        return {"mode": "memory", "valid": True, "stages": stages, "operations": operations,
                "server_close_residual_kib": stages[-1]["rss_median_kib"]["server"] - baseline,
                "note": "RSS includes allocator retention; this is not an allocation-leak proof."}
    finally:
        for session in sessions:
            session.close()
        pool.shutdown(wait=True, cancel_futures=True)
        # A worker may finish connecting while cancellation closes earlier sockets.
        for session in sessions:
            session.close()


def rate_users(protocol, uuid, proxy_port):
    # Exact UIM fields from the reviewed run.py Panel. Only ordinary user 7 is capped.
    user = {"id": 7, "email": "benchmark@example.invalid", "passwd": "local-user-fixture", "uuid": uuid,
            "u": 0, "d": 0, "port": 1025, "method": "rc4-md5", "node_speedlimit": 1,
            "node_connector": 0, "protocol": "origin", "protocol_param": "", "obfs": "plain",
            "obfs_param": "", "forbidden_ip": "", "forbidden_port": "", "disconnect_ip": "", "is_multi_user": 0}
    users = [user, dict(user, id=8, email="aux-unlimited@example.invalid", passwd=UNLIMITED_PASSWORD,
                        uuid=UNLIMITED_UUID, port=1026, node_speedlimit=0)]
    if protocol == "ssr":
        users.append(dict(user, id=900001, is_multi_user=2, passwd="local-carrier-fixture",
                          uuid="11223344-5566-4778-8899-aabbccddeeff", port=proxy_port,
                          node_speedlimit=0, method="chacha20-ietf",
                          protocol="auth_aes128_sha1", obfs="tls1.2_ticket_auth"))
    return users


def rate_panel(base):
    class Panel(base.Panel):
        def do_GET(self):
            parsed = urllib.parse.urlsplit(self.path)
            if parsed.path != "/mod_mu/users":
                return super().do_GET()
            query = urllib.parse.parse_qs(parsed.query)
            length = int(self.headers.get("Content-Length", "0"))
            if not 0 <= length <= 4 * 1024 * 1024:
                self.send_error(413)
                return
            body = self.rfile.read(length)
            self.server.requests.append({"method": self.command, "path": parsed.path,
                                         "query_keys": sorted(query), "body_bytes": len(body),
                                         "content_type": self.headers.get("Content-Type")})
            if query.get("key") != [base.KEY]:
                self.send_error(403)
                return
            encoded = json.dumps({"ret": 1, "data": rate_users(
                self.server.case, base.UUID, self.server.proxy_port)}).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(encoded)))
            self.end_headers()
            self.wfile.write(encoded)
    return Panel


def latency_summary(rows):
    values = sorted(row["echo_latency_ms"] for row in rows)
    return {"count": len(values), "p50_ms": values[(len(values) - 1) * 50 // 100] if values else None,
            "p95_ms": values[(len(values) - 1) * 95 // 100] if values else None,
            "max_ms": max(values) if values else None,
            "max_late_ms": max((row["late_ms"] for row in rows), default=None)}


def rate_sessions(base, directory, limited_socks, unlimited_socks, target, *,
                  capacity_blocks=16, probe_count=100, interval=0.25):
    sessions, capacity, probes, control, errors = [], [], [], [], []
    stop = threading.Event()
    worker = None

    def companion(session):
        origin, slot = time.monotonic(), 0
        try:
            while not stop.is_set():
                planned = origin + slot * interval
                if stop.wait(max(0, planned - time.monotonic())):
                    break
                control.append(session.probe(planned))
                slot += 1
        except Exception as error:
            errors.append({"phase": "unlimited", "error": type(error).__name__ + ":" + str(error)})

    try:
        limited = Session(limited_socks, target.server_address)
        sessions.append(limited)
        unlimited = Session(unlimited_socks, target.server_address)
        sessions.append(unlimited)
        worker = threading.Thread(target=companion, args=(unlimited,), name="aux-unlimited-probes")
        worker.start()
        for _ in range(capacity_blocks):
            capacity.append(limited.exchange(b"U", 65536))
        target_count(target, 2)
        capacity_seconds = capacity[-1]["ack_monotonic"] - capacity[0]["sent_monotonic"]
        origin = time.monotonic() + interval
        for slot in range(2 * probe_count):
            if errors:
                raise RuntimeError("unlimited_probe_failed")
            probes.append(limited.probe(origin + slot * interval, upload=slot >= probe_count))
        stop.set()
        worker.join(timeout=IO_TIMEOUT + 1)
        if worker.is_alive():
            raise RuntimeError("unlimited_probe_thread_timeout")
        if errors or not control:
            raise RuntimeError("unlimited_probe_failed")
        target_count(target, 2)
        business = capacity_blocks * 65536
        capacity_start = capacity[0]["sent_monotonic"]
        capacity_end = capacity[-1]["ack_monotonic"]
        boundary = origin + probe_count * interval
        unlimited_capacity = [row for row in control
                              if capacity_start <= row["sent_monotonic"] <= capacity_end]
        unlimited_solo = [row for row in control if origin <= row["sent_monotonic"] < boundary]
        unlimited_combined = [row for row in control if row["sent_monotonic"] >= boundary]
        isolation = {"capacity": bool(unlimited_capacity), "P32": bool(unlimited_solo),
                     "P32_U16KiB": bool(unlimited_combined)}
        # U has a 5-byte request header and a 17-byte sequenced ACK per block.
        return {"mode": "ratelimit", "valid": True, "capacity": capacity,
                "capacity_seconds": capacity_seconds, "capacity_business_bytes": business,
                "expected_payload_seconds_at_1_mbps": business / 125000,
                "expected_with_command_and_ack_seconds": (business + capacity_blocks * 22) / 125000,
                "measured_business_mbps": business * 8 / capacity_seconds / 1_000_000,
                "capacity_elapsed_over_payload_theory": capacity_seconds / (business / 125000),
                "probes": probes, "unlimited_probes": control, "errors": errors,
                "schedule_interval_seconds": interval,
                "limited_P32": latency_summary(probes[:probe_count]),
                "limited_P32_U16KiB": latency_summary(probes[probe_count:]),
                "unlimited_P32": latency_summary(control),
                "unlimited_during_capacity": latency_summary(unlimited_capacity),
                "unlimited_during_P32": latency_summary(unlimited_solo),
                "unlimited_during_P32_U16KiB": latency_summary(unlimited_combined),
                "parallel_isolation_evidence": isolation,
                "missing_parallel_evidence_phases": [name for name, present in isolation.items() if not present],
                "note": "valid means complete verified data, not a latency/performance verdict; inspect capacity ratio."}
    except BaseException as error:
        errors.append({"phase": "limited_or_setup", "error": type(error).__name__ + ":" + str(error)})
        raise
    finally:
        stop.set()
        if worker is not None:
            worker.join(timeout=IO_TIMEOUT + 1)
        for session in sessions:
            session.close()
        if worker is not None and worker.is_alive():
            worker.join(timeout=IO_TIMEOUT + 1)
            if worker.is_alive():
                raise RuntimeError("unlimited_probe_thread_not_stopped")
        base.dump(directory / "ratelimit-raw.json", {"capacity": capacity, "probes": probes,
                                                   "unlimited_probes": control, "errors": errors})
        target_count(target, 0)


def rate_workload(base, directory, binaries, limited_socks, target):
    config = json.loads((directory / "client.json").read_text())
    proxy = config["proxies"][0]
    if proxy["type"] == "vmess":
        proxy["uuid"] = UNLIMITED_UUID
    elif proxy["type"] == "ssr":
        proxy["protocol-param"] = "8:" + UNLIMITED_PASSWORD
    else:
        raise ValueError("unexpected_proxy_type")
    number = base.port()
    config["mixed-port"] = number
    secondary = directory / "unlimited-client"
    secondary.mkdir()
    client_conf = secondary / "client.json"
    client_conf.write_text(json.dumps(config))
    base.dump(directory / "limits.json", {"node_node_speedlimit": 0, "ordinary_user_7_node_speedlimit": 1,
                                         "ordinary_user_8_node_speedlimit": 0, "carrier_node_speedlimit": 0,
                                         "rate_bytes_per_second": 125000})
    child = None
    with (secondary / "client.log").open("w") as log:
        try:
            child = base.spawn([binaries["mihomo"], "-d", str(secondary), "-f", str(client_conf)],
                               secondary, log, log)
            base.wait_port(child, number)
            result = rate_sessions(base, directory, limited_socks, ("127.0.0.1", number), target)
            result["unlimited_mihomo_pid"] = child.pid
            return result
        finally:
            if child is not None:
                base.stop(child)


class ManagedPanelServer(http.server.ThreadingHTTPServer):
    daemon_threads = False

    def get_request(self):
        sock, address = super().get_request()
        sock.settimeout(IO_TIMEOUT)
        return sock, address

    def serve_forever(self, *args, **kwargs):
        self.serve_thread = threading.current_thread()
        return super().serve_forever(*args, **kwargs)

    def server_close(self):
        super().server_close()
        thread = getattr(self, "serve_thread", None)
        if thread is not None and thread is not threading.current_thread():
            thread.join(timeout=5)
            if thread.is_alive():
                raise RuntimeError("panel_thread_not_stopped")


def verified_manifest(directory):
    manifest = json.loads((directory / "manifest.json").read_text())
    required = {"before", "after", "mihomo", "runner"}
    if set(manifest) != required:
        raise ValueError("manifest_requires_exactly_before_after_mihomo_runner")
    for name, item in manifest.items():
        path = pathlib.Path(item["path"])
        if not path.is_absolute() or not path.is_file():
            raise ValueError("manifest_absolute_file_required:" + name)
        actual = hashlib.sha256(path.read_bytes()).hexdigest()
        if actual != item["sha256"]:
            raise ValueError("manifest_hash_mismatch:" + name)
    return manifest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("memory", "ratelimit", "self-test"))
    parser.add_argument("directory", type=pathlib.Path, nargs="?")
    parser.add_argument("--timeout", type=int, default=1800)
    args = parser.parse_args()
    if args.mode == "self-test":
        self_test()
        return
    if not sys.platform.startswith("linux"):
        parser.error("real acceptance requires Linux")
    if args.directory is None or not 60 <= args.timeout <= 7200:
        parser.error("directory and a timeout of 60..7200 seconds are required")
    root = args.directory.resolve()
    manifest = verified_manifest(root)
    spec = importlib.util.spec_from_file_location("aux_reviewed_runner", manifest["runner"]["path"])
    base = importlib.util.module_from_spec(spec)
    previous_bytecode = sys.dont_write_bytecode
    try:
        sys.dont_write_bytecode = True
        spec.loader.exec_module(base)
    finally:
        sys.dont_write_bytecode = previous_bytecode
    original_stop = base.stop

    def stop(child):
        try:
            original_stop(child)
        finally:
            for stream in (child.stdin, child.stdout, child.stderr):
                if stream is not None:
                    stream.close()

    base.stop = stop
    output = root / args.mode
    output.mkdir()
    base.dump(output / "manifest.json", dict(manifest, auxiliary={
        "path": str(pathlib.Path(__file__).resolve()),
        "sha256": hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest()}))
    base.http = types.SimpleNamespace(server=types.SimpleNamespace(ThreadingHTTPServer=ManagedPanelServer))
    if args.mode == "ratelimit":
        base.Panel = rate_panel(base)
    target = None
    results = []

    def interrupted(*_):
        raise TimeoutError("auxiliary_interrupted_or_deadline")

    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    signal.signal(signal.SIGALRM, interrupted)
    signal.alarm(args.timeout)
    try:
        target = Target()
        for protocol in ("vmess", "ssr"):
            rounds = 3 if args.mode == "memory" else 1
            for round_number in range(1, rounds + 1):
                order = ("before", "after") if round_number % 2 else ("after", "before")
                for version in order:
                    label = f"{protocol}-{round_number}-{version}"
                    base.dump(output / "status.json", {"state": "running", "label": label})
                    binaries = {"soo": manifest[version]["path"], "mihomo": manifest["mihomo"]["path"]}

                    def workload(directory, _binaries, socks, _target, pids, _duration):
                        host, port = socks.rsplit(":", 1)
                        if args.mode == "ratelimit":
                            return rate_workload(base, directory, _binaries, (host, int(port)), target)
                        return memory_workload(base, directory, (host, int(port)), target.server_address, pids,
                                               target_state=target)

                    base.workload = workload
                    result = base.run_case(output, binaries, protocol, "soo", label, 0,
                                           "%s:%d" % target.server_address, os.getpid())
                    if target.errors:
                        raise RuntimeError("target_validation_failed")
                    result.update(version=version, round=round_number, server_sha256=manifest[version]["sha256"])
                    base.dump(output / label / "result.json", result)
                    results.append(result)
                    base.dump(output / "results.json", results)
    except BaseException as error:
        base.dump(output / "status.json", {"state": "failed", "completed": len(results),
                                           "error": type(error).__name__ + ":" + str(error)})
        raise
    finally:
        signal.alarm(0)
        cleanup_errors = []
        for child in reversed(base.CHILDREN):
            try:
                base.stop(child)
            except Exception as error:
                cleanup_errors.append(type(error).__name__)
        if target is not None:
            try:
                target.close()
                if target.errors:
                    cleanup_errors.append("target_validation_failed")
            except Exception as error:
                cleanup_errors.append(type(error).__name__)
            finally:
                base.dump(output / "target-errors.json", target.errors)
        if cleanup_errors:
            base.dump(output / "status.json", {"state": "cleanup_failed", "errors": cleanup_errors})
            raise RuntimeError("cleanup_failed:" + ",".join(cleanup_errors))
    base.dump(output / "status.json", {"state": "complete", "completed": len(results)})


def self_test():
    """No product binary, remote host, process spawn or on-disk output."""
    target = Target(socks=True)
    try:
        session = Session(target.server_address, target.server_address)
        try:
            for kind, size in ((b"P", 32), (b"U", 32768), (b"U", 65536)):
                result = session.exchange(kind, size)
                assert result["kind"] == kind.decode() and result["payload_bytes"] == size
        finally:
            session.close()
        fake = types.SimpleNamespace(
            dump=lambda *_: None,
            process=lambda _: {"start_ticks": 1, "rss_kib": 1024, "cpu_seconds": 0})
        result = memory_workload(fake, pathlib.Path("unused"), target.server_address,
                                 target.server_address, {"server": 1}, target_state=target, counts=(0, 2, 4, 0),
                                 stage_seconds=0.06, sample_seconds=0.02)
        assert [stage["sessions"] for stage in result["stages"]] == [0, 2, 4, 0]
        assert all(stage["sample_count"] == 3 for stage in result["stages"])
        assert result["server_close_residual_kib"] == 0
        rate = rate_sessions(fake, pathlib.Path("unused"), target.server_address,
                             target.server_address, target, capacity_blocks=2, probe_count=4, interval=0.02)
        assert len(rate["capacity"]) == 2 and len(rate["probes"]) == 8
        assert rate["limited_P32"]["count"] == rate["limited_P32_U16KiB"]["count"] == 4
        assert rate["unlimited_P32"]["count"] >= 4
        times = [row["planned_monotonic"] for row in rate["probes"]]
        assert all(abs(times[i + 1] - times[i] - 0.02) < 1e-6 for i in range(len(times) - 1))
        users = rate_users("ssr", "00112233-4455-4677-8899-aabbccddeeff", 20111)
        assert {user["id"]: user["node_speedlimit"] for user in users} == {7: 1, 8: 0, 900001: 0}
        assert len({user["uuid"] for user in users}) == 3
        assert not target.errors
    finally:
        target.close()
    assert not target.sockets and not target.thread.is_alive()
    print("auxiliary self-test passed: sequenced P/U, ACK, memory, absolute probes, user fixtures, cleanup")


if __name__ == "__main__":
    main()
