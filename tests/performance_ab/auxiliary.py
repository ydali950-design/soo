"""Linux-only auxiliary acceptance; never part of the throughput A/B aggregate.

    python3 auxiliary.py memory DIRECTORY
    python3 auxiliary.py self-test

DIRECTORY/manifest.json must contain before, after, mihomo and runner, each with
an absolute path and SHA256. runner is the reviewed performance_ab/run.py. Both
server binaries are soo release builds. The runner starts fresh isolated services
with synthetic identities; it does not stop or change installed services.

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


HEADER = struct.Struct("!cI")
IDENTITY = struct.Struct("!QQ")
PATTERN = bytes((i * 31 + 17) & 255 for i in range(256))
IDS = itertools.count(1)
IO_TIMEOUT = 5.0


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
        now = time.monotonic()
        idle_gap = now - self.last_command
        if idle_gap >= 12:
            raise RuntimeError("session_keepalive_gap")
        message, body = self.frame(kind, size)
        self.last_command = now
        self.sock.sendall(message)
        expected = body if kind == b"P" else b"A" + body[:16]
        if exact(self.sock, len(expected)) != expected:
            raise ValueError("response_identity_or_payload")
        return {"connection": self.identity, "sequence": self.sequence,
                "kind": kind.decode(), "payload_bytes": size,
                "sent_monotonic": now, "ack_monotonic": time.monotonic(),
                "idle_gap_seconds": idle_gap}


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
    parser.add_argument("mode", choices=("memory", "self-test"))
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
    spec.loader.exec_module(base)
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
            for round_number in range(1, 4):
                order = ("before", "after") if round_number % 2 else ("after", "before")
                for version in order:
                    label = f"{protocol}-{round_number}-{version}"
                    base.dump(output / "status.json", {"state": "running", "label": label})
                    binaries = {"soo": manifest[version]["path"], "mihomo": manifest["mihomo"]["path"]}

                    def workload(directory, _binaries, socks, _target, pids, _duration):
                        host, port = socks.rsplit(":", 1)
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
        assert not target.errors
    finally:
        target.close()
    assert not target.sockets and not target.thread.is_alive()
    print("auxiliary self-test passed: sequenced P/U, ACK, memory stages, cleanup")


if __name__ == "__main__":
    main()
