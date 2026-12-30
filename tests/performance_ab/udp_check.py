"""Linux VMess UDP interoperability check; no performance measurements.

Run: python3 udp_check.py DIRECTORY
DIRECTORY/manifest.json must contain soo, mihomo and runner entries, each with
an absolute path and sha256. runner is run.py with the vmess_cipher/vmess_padding
run_case options. Only its synthetic loopback panel and isolated child processes
are used. Results go to a new udp-functional directory; an existing one is refused.
"""
import argparse
import hashlib
import importlib.util
import inspect
import json
import os
import pathlib
import select
import signal
import socket
import struct
import sys
import threading
import time

TIMEOUT = 10
SIZES = (1, 1200, 8192)
CIPHERS = ("aes-128-gcm", "chacha20-poly1305")


def dump(path, value):
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(value, indent=2), encoding="utf-8")
    temporary.replace(path)


def identity(path):
    path = path.resolve(strict=True)
    digest = hashlib.sha256()
    with path.open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return {"path": str(path), "sha256": digest.hexdigest()}


def exact(sock, count):
    output = bytearray()
    while len(output) < count:
        data = sock.recv(count - len(output))
        if not data:
            raise RuntimeError("unexpected_eof")
        output.extend(data)
    return bytes(output)


def endpoint(address):
    return b"\x01" + socket.inet_aton(address[0]) + struct.pack("!H", address[1])


def read_endpoint(sock):
    kind = exact(sock, 1)[0]
    if kind == 1:
        host = socket.inet_ntop(socket.AF_INET, exact(sock, 4))
    elif kind == 4:
        host = socket.inet_ntop(socket.AF_INET6, exact(sock, 16))
    else:
        raise RuntimeError("literal_relay_address_required")
    return host, struct.unpack("!H", exact(sock, 2))[0]


def associate(address):
    control = socket.create_connection(address, timeout=TIMEOUT)
    try:
        control.sendall(b"\x05\x01\x00")
        if exact(control, 2) != b"\x05\x00":
            raise RuntimeError("socks_auth_reply")
        control.sendall(b"\x05\x03\x00" + endpoint(("127.0.0.1", 0)))
        if exact(control, 3) != b"\x05\x00\x00":
            raise RuntimeError("socks_associate_reply")
        host, port = read_endpoint(control)
        if host in ("0.0.0.0", "::"):
            host = address[0]
        if host != "127.0.0.1" or port == 0:
            raise RuntimeError("loopback_ipv4_relay_required")
        return control, (host, port)
    except BaseException:
        control.close()
        raise


def association_alive(control):
    if select.select([control], [], [], 0)[0]:
        if not control.recv(1, socket.MSG_PEEK):
            raise RuntimeError("socks_association_closed")
        raise RuntimeError("unexpected_association_data")


class Echo:
    def __init__(self):
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.bind(("127.0.0.1", 0))
        self.socket.settimeout(0.1)
        self.address = self.socket.getsockname()
        self.stopping = threading.Event()
        self.received = []
        self.errors = []
        self.thread = threading.Thread(target=self.run, name="udp-loopback-echo", daemon=True)
        self.thread.start()

    def run(self):
        try:
            while not self.stopping.is_set():
                try:
                    data, peer = self.socket.recvfrom(65535)
                except socket.timeout:
                    continue
                if peer[0] != "127.0.0.1":
                    raise RuntimeError("non_loopback_echo_source")
                if self.socket.sendto(data, peer) != len(data):
                    raise RuntimeError("echo_short_send")
                self.received.append({"sequence": data[0] if data else None, "bytes": len(data)})
        except Exception as error:
            self.errors.append(type(error).__name__)

    def close(self):
        self.stopping.set()
        self.thread.join(timeout=2)
        self.socket.close()
        if self.thread.is_alive():
            self.thread.join(timeout=1)
        if self.thread.is_alive():
            raise RuntimeError("echo_thread_not_stopped")


def check_packets(socks, target, case_index):
    rows = [{"sequence": case_index * len(SIZES) + index + 1,
             "payload_bytes": size, "pass": False, "attempted": False}
            for index, size in enumerate(SIZES)]
    result = {"kind": "udp_functional", "packets": rows, "valid": False}
    try:
        control, relay = associate(socks)
        with control, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as udp:
            udp.bind(("127.0.0.1", 0))
            udp.settimeout(TIMEOUT)
            udp.connect(relay)
            header = b"\x00\x00\x00" + endpoint(target)
            for row in rows:
                sequence, size = row["sequence"], row["payload_bytes"]
                payload = bytes([sequence]) + bytes((index * 17 + sequence) % 256
                                                    for index in range(size - 1))
                packet = header + payload
                row["attempted"] = True
                started = time.monotonic()
                try:
                    association_alive(control)
                    if udp.send(packet) != len(packet):
                        raise RuntimeError("udp_short_send")
                    response, peer = udp.recvfrom(65535)
                    row["received_packet_bytes"] = len(response)
                    row["relay_source_matches"] = peer == relay
                    if not row["relay_source_matches"]:
                        raise RuntimeError("udp_relay_source_mismatch")
                    # This checks RSV, FRAG, ATYP, the full destination and every byte.
                    if response != packet:
                        raise RuntimeError("udp_response_mismatch")
                    association_alive(control)
                    row["pass"] = True
                except Exception as error:
                    row.update(error_type=type(error).__name__, error=str(error))
                row["elapsed_ms"] = (time.monotonic() - started) * 1000
        result["valid"] = all(row["pass"] for row in rows)
    except Exception as error:
        result.update(error_type=type(error).__name__, error=str(error))
    return result


class Interrupted(BaseException):
    """Do not let a packet error handler consume the whole-run deadline."""


def interrupted(*_):
    raise Interrupted("functional_check_interrupted")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=pathlib.Path)
    args = parser.parse_args()
    if sys.platform != "linux":
        parser.error("the acceptance runner requires Linux")
    root = args.directory.resolve(strict=True)
    output = root / "udp-functional"
    output.mkdir()
    dump(output / "script-identity.json", identity(pathlib.Path(__file__)))
    result = {"kind": "udp_functional", "state": "running", "valid": False,
              "planned_packets": len(CIPHERS) * 2 * len(SIZES), "cases": []}
    dump(output / "status.json", result)
    runner = echo = None
    cleanup_errors = []
    previous_handlers = {name: signal.signal(name, interrupted)
                         for name in (signal.SIGINT, signal.SIGTERM, signal.SIGALRM)}
    signal.alarm(420)
    try:
        manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
        binaries, verified = {}, {}
        for name in ("soo", "mihomo", "runner"):
            entry = manifest[name]
            path = pathlib.Path(entry["path"])
            if not path.is_absolute():
                raise ValueError("manifest_path_must_be_absolute:" + name)
            verified[name] = identity(path)
            if verified[name]["sha256"] != entry["sha256"]:
                raise ValueError("manifest_sha256_mismatch:" + name)
            binaries[name] = verified[name]["path"]
        dump(output / "verified-manifest.json", verified)
        # Avoid writing __pycache__ next to the supplied, independently hashed runner.
        sys.dont_write_bytecode = True
        spec = importlib.util.spec_from_file_location("udp_acceptance_runner", binaries["runner"])
        runner = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(runner)
        parameters = inspect.signature(runner.run_case).parameters
        if "vmess_cipher" not in parameters or "vmess_padding" not in parameters:
            raise RuntimeError("runner_missing_vmess_fixture_options")
        echo = Echo()
        for case_index, (cipher, padding) in enumerate((cipher, padding)
                                                      for cipher in CIPHERS for padding in (False, True)):
            def workload(directory, binaries, socks, target, pids, duration):
                host, port = socks.rsplit(":", 1)
                if host != "127.0.0.1":
                    raise RuntimeError("loopback_socks_required")
                checked = check_packets((host, int(port)), echo.address, case_index)
                checked["client_config_sha256"] = identity(directory / "client.json")["sha256"]
                return checked

            runner.workload = workload
            label = f"vmess-{cipher}-padding-{str(padding).lower()}"
            checked = runner.run_case(output, binaries, "vmess", "soo", label, 0,
                                      f"127.0.0.1:{echo.address[1]}", os.getpid(),
                                      vmess_cipher=cipher, vmess_padding=padding)
            result["cases"].append(checked)
            dump(output / "status.json", result)
    except (Exception, Interrupted) as error:
        result.update(error_type=type(error).__name__, error=str(error))
    finally:
        # The work deadline has ended; repeated stop signals must not skip children.
        # runner.stop retains its per-child 15s TERM + 5s KILL wait bounds.
        for name in previous_handlers:
            signal.signal(name, signal.SIG_IGN)
        signal.alarm(0)
        if runner is not None:
            for child in reversed(getattr(runner, "CHILDREN", [])):
                try:
                    runner.stop(child)
                    if child.poll() is None:
                        raise RuntimeError("child_still_running")
                    if child.stdin:
                        child.stdin.close()
                except Exception as error:
                    cleanup_errors.append(type(error).__name__)
        if echo is not None:
            try:
                echo.close()
            except Exception as error:
                cleanup_errors.append(type(error).__name__)
            result.update(echo_packets=echo.received, echo_errors=echo.errors)
        for name, handler in previous_handlers.items():
            signal.signal(name, handler)
    result["cleanup_errors"] = cleanup_errors
    result["passed_packets"] = sum(row["pass"] for case in result["cases"] for row in case["packets"])
    expected = [{"sequence": case * len(SIZES) + index + 1, "bytes": size}
                for case in range(len(CIPHERS) * 2) for index, size in enumerate(SIZES)]
    result["valid"] = ("error_type" not in result and not cleanup_errors and not result.get("echo_errors")
                       and len(result["cases"]) == len(CIPHERS) * 2
                       and all(case["valid"] for case in result["cases"])
                       and result["passed_packets"] == result["planned_packets"]
                       and result.get("echo_packets") == expected)
    result["state"] = "complete" if result["valid"] else "failed"
    dump(output / "result.json", result)
    dump(output / "status.json", result)
    print(json.dumps({"state": result["state"], "passed_packets": result["passed_packets"],
                      "planned_packets": result["planned_packets"], "cleanup_errors": cleanup_errors}))
    return 0 if result["valid"] else 1


if __name__ == "__main__":
    sys.exit(main())
