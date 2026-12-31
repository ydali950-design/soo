"""Isolated loopback benchmark, using supplied Linux binaries and synthetic users.

Invocation: python3 run.py DIRECTORY --duration 30 --rounds 3
The directory must already contain mihomo and load, and a manifest with absolute
soo/soga paths and SHA256 values. Existing services are never stopped or changed.
"""
import argparse
import hashlib
import http.server
import json
import os
import pathlib
import signal
import socket
import statistics
import subprocess
import threading
import time
import urllib.parse

UUID = "00112233-4455-4677-8899-aabbccddeeff"
KEY = "synthetic-runtime-key"
HZ = os.sysconf("SC_CLK_TCK")
CHILDREN = []
MIHOMO_READY = b"soo-test-mihomo-post-up-v1\n"
# The Linux post-up shell inherits the client's private cwd. No path is
# interpolated into shell text or exported through the Python process.
MIHOMO_POST_UP = (
    "umask 077; set -C; export SOO_TEST_MIHOMO_READY_FILE=./post-up.ready; "
    "printf '%s\\n' 'soo-test-mihomo-post-up-v1' > \"$SOO_TEST_MIHOMO_READY_FILE\""
)


def dump(path, data):
    temp = path.with_suffix(path.suffix + ".tmp")
    temp.write_text(json.dumps(data, indent=2))
    temp.replace(path)


def stop(child):
    if child.poll() is None:
        child.terminate()
        try:
            child.wait(timeout=15)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)


def spawn(args, cwd, stdout, stderr):
    child = subprocess.Popen(args, cwd=cwd, stdin=subprocess.PIPE,
                             stdout=stdout, stderr=stderr, text=True)
    CHILDREN.append(child)
    return child


def port():
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def process(pid):
    # proc_pid_stat(5): fields 14/15 CPU ticks, 22 process start time.
    raw = pathlib.Path(f"/proc/{pid}/stat").read_text()
    fields = raw[raw.rfind(")") + 2:].split()
    status = dict(line.split(":", 1) for line in
                  pathlib.Path(f"/proc/{pid}/status").read_text().splitlines())
    return {"cpu_seconds": (int(fields[11]) + int(fields[12])) / HZ,
            "start_ticks": int(fields[19]),
            "rss_kib": int(status["VmRSS"].split()[0])}


def host_cpu():
    return list(map(int, pathlib.Path("/proc/stat").read_text().splitlines()[0].split()[1:9]))


class Meter:
    def __init__(self, pids):
        self.pids = pids
        self.rows = []
        self.finished = threading.Event()
        self.error = None
        self.first = {name: process(pid) for name, pid in pids.items()}
        self.host = host_cpu()
        self.started = time.monotonic()
        self.thread = threading.Thread(target=self.sample, daemon=True)
        self.thread.start()

    def sample(self):
        try:
            while not self.finished.is_set():
                self.rows.append({"elapsed": time.monotonic() - self.started,
                                  "processes": {n: process(p) for n, p in self.pids.items()}})
                self.finished.wait(0.25)
        except Exception as error:
            self.error = type(error).__name__

    def finish(self):
        self.finished.set()
        self.thread.join()
        if self.error:
            raise RuntimeError("meter_" + self.error)
        finished = time.monotonic()
        elapsed = finished - self.started
        last = {n: process(p) for n, p in self.pids.items()}
        cpu = host_cpu()
        total = sum(cpu) - sum(self.host)
        result = {"elapsed_seconds": elapsed, "sample_count": len(self.rows),
                  "endpoints": {"started_monotonic": self.started,
                                "finished_monotonic": finished,
                                "processes_first": self.first, "processes_last": last,
                                "host_first": self.host, "host_last": cpu,
                                "pids": self.pids, "clock_ticks_per_second": HZ},
                  "host_steal_percent": 100 * (cpu[7] - self.host[7]) / total if total else 0,
                  "host_idle_percent": 100 * (cpu[3] - self.host[3]) / total if total else 0,
                  "processes": {}}
        for name in self.pids:
            assert last[name]["start_ticks"] == self.first[name]["start_ticks"]
            seconds = last[name]["cpu_seconds"] - self.first[name]["cpu_seconds"]
            rss = [row["processes"][name]["rss_kib"] for row in self.rows]
            result["processes"][name] = {"cpu_seconds": seconds, "cpu_percent_one_core": seconds / elapsed * 100,
                                         "rss_mean_mib": statistics.mean(rss) / 1024,
                                         "rss_peak_sampled_mib": max(rss) / 1024}
        return result, self.rows


class Panel(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def handle_request(self):
        server = self.server
        parsed = urllib.parse.urlsplit(self.path)
        query = urllib.parse.parse_qs(parsed.query)
        length = int(self.headers.get("Content-Length", "0"))
        if length > 4 * 1024 * 1024:
            self.send_error(413)
            return
        body = self.rfile.read(length)
        server.requests.append({"method": self.command, "path": parsed.path,
                                "query_keys": sorted(query), "body_bytes": len(body),
                                "content_type": self.headers.get("Content-Type")})
        if query.get("key") != [KEY]:
            self.send_error(403)
            return
        path = parsed.path
        if self.command == "GET" and path == "/mod_mu/nodes/42/info":
            data = {"node_group": 0, "node_class": 0, "node_speedlimit": 0, "traffic_rate": 1,
                    "mu_only": -1 if server.case == "vmess" else 1,
                    "sort": 11 if server.case == "vmess" else 0, "type": "ss-panel-v3-mod_Uim",
                    "server": f"127.0.0.1;{server.proxy_port};0;tcp;;server=127.0.0.1" if server.case == "vmess" else "127.0.0.1"}
        elif self.command == "GET" and path == "/mod_mu/users":
            user = {"id": 7, "email": "benchmark@example.invalid", "passwd": "local-user-fixture", "uuid": UUID,
                    "u": 0, "d": 0, "port": 1025, "method": "rc4-md5", "node_speedlimit": 0,
                    "node_connector": 0, "protocol": "origin", "protocol_param": "", "obfs": "plain",
                    "obfs_param": "", "forbidden_ip": "", "forbidden_port": "", "disconnect_ip": "", "is_multi_user": 0}
            data = [user]
            if server.case == "ssr":
                data.append(dict(user, id=900001, is_multi_user=2, passwd="local-carrier-fixture",
                                 uuid="11223344-5566-4778-8899-aabbccddeeff", port=server.proxy_port,
                                 method="chacha20-ietf", protocol="auth_aes128_sha1", obfs="tls1.2_ticket_auth"))
        elif self.command == "GET" and path in ("/mod_mu/func/detect_rules", "/mod_mu/func/relay_rules",
                                                "/mod_mu/func/block_ip", "/mod_mu/func/unblock_ip"):
            data = []
        elif self.command == "GET" and path == "/mod_mu/func/ping":
            data = "pong"
        elif self.command == "POST" and path in ("/mod_mu/nodes/42/info", "/mod_mu/users/traffic", "/mod_mu/users/aliveip"):
            data = "ok"
        else:
            self.send_error(404)
            return
        encoded = json.dumps({"ret": 1, "data": data}).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    do_GET = handle_request
    do_POST = handle_request


def wait_port(child, number):
    deadline = time.monotonic() + 25
    while time.monotonic() < deadline:
        if child.poll() is not None:
            raise RuntimeError("process_exited_before_ready")
        try:
            with socket.create_connection(("127.0.0.1", number), timeout=0.2):
                return
        except OSError:
            time.sleep(0.1)
    raise RuntimeError("readiness_timeout")


def marker_state(marker):
    try:
        with marker.open("rb") as handle:
            content = handle.read(len(MIHOMO_READY) + 1)
    except FileNotFoundError:
        return "missing"
    if content == MIHOMO_READY:
        return "complete"
    if not content:
        return "empty"
    return "partial" if MIHOMO_READY.startswith(content) else "invalid"


def wait_mihomo(child, marker, number, report):
    # One shared budget, including the TCP probes. Never combine successes
    # from different polls or accept a connection completed past the deadline.
    start = time.monotonic_ns()
    deadline = start + 25_000_000_000
    report.update(wait_started_ns=start, deadline_ns=deadline, polls=[])
    while time.monotonic_ns() < deadline:
        report["stage"] = "poll_before"
        if child.poll() is not None:
            raise RuntimeError("process_exited_before_ready")
        report["stage"] = "post_up"
        row = {"post_up": marker_state(marker), "post_up_checked_ns": time.monotonic_ns()}
        report["polls"].append(row)
        report["stage"] = "mixed_tcp"
        with socket.socket() as probe:
            remaining = (deadline - time.monotonic_ns()) / 1e9
            if remaining <= 0:
                break
            probe.settimeout(min(0.2, remaining))
            row["tcp_errno"] = probe.connect_ex(("127.0.0.1", number))
            row["tcp_checked_ns"] = time.monotonic_ns()
        report["stage"] = "poll_after"
        if child.poll() is not None:
            raise RuntimeError("process_exited_before_ready")
        checked = time.monotonic_ns()
        row["alive_checked_ns"] = checked
        if checked >= deadline:
            break
        if row["post_up"] == "complete" and row["tcp_errno"] == 0:
            report.update(stage="ready", ready_ns=checked)
            return
        report["stage"] = "wait"
        time.sleep(min(0.1, (deadline - checked) / 1e9))
    raise RuntimeError("readiness_timeout")


def start_mihomo(binary, directory, config, log, number):
    marker = directory / "post-up.ready"
    path = directory / "mihomo-readiness.json"
    report = {"stage": "preflight", "started_ns": time.monotonic_ns(), "mixed_port": number}
    child = None
    try:
        if os.path.lexists(marker):
            raise RuntimeError("stale_post_up_marker")
        report["stage"] = "spawn"
        child = spawn([binary, "-d", str(directory), "-f", str(config), "-post-up", MIHOMO_POST_UP],
                      directory, log, log)
        report["pid"] = child.pid
        wait_mihomo(child, marker, number, report)
        dump(path, report)
        if child.poll() is not None:
            report["stage"] = "before_workload"
            raise RuntimeError("process_exited_before_ready")
        return child
    except BaseException as error:
        if str(error) in ("readiness_timeout", "process_exited_before_ready", "stale_post_up_marker"):
            report["reason"] = str(error)
        report.update(failed_ns=time.monotonic_ns(), error_type=type(error).__name__,
                      errno=getattr(error, "errno", None), returncode=child.returncode if child else None)
        try:
            dump(path, report)
        finally:
            # The caller's finally owns the process only after a successful return.
            if child is not None:
                stop(child)
        raise


def workload(directory, binaries, socks, target, pids, duration):
    result = {"phases": []}
    with (directory / "load.stderr").open("w") as error:
        child = spawn([binaries["load"], "-socks", socks, "-target", target,
                       "-duration", str(duration) + "s", "-warm", "3s", "-workers", "8"],
                      directory, subprocess.PIPE, error)
        # Keep the load process alive until final sampling completes.
        meter = None
        resources = None
        timeout_fired = threading.Event()
        def deadline():
            timeout_fired.set()
            stop(child)
        timer = threading.Timer(duration * 2 + 120, deadline)
        timer.daemon = True
        timer.start()
        try:
            for line in child.stdout:
                row = json.loads(line)
                if row["event"] == "start":
                    meter = Meter(dict(pids, load=child.pid))
                    child.stdin.write("\n")
                    child.stdin.flush()
                elif row["event"] == "measurement_end":
                    metrics, samples = meter.finish()
                    resources = metrics
                    dump(directory / (row["direction"] + "-samples.json"), samples)
                    child.stdin.write("\n")
                    child.stdin.flush()
                elif row["event"] == "finish":
                    row["resources"] = resources
                    result["phases"].append(row)
                    if not row["valid"]:
                        dump(directory / "result.json", result)
                        raise RuntimeError("invalid_load_sample")
                    child.stdin.write("\n")
                    child.stdin.flush()
                elif row["event"] == "idle_latency":
                    result["idle_latency"] = row
                elif row["event"] == "warmup":
                    result.setdefault("warmup", []).append(row)
                dump(directory / "result.json", result)
            code = child.wait(timeout=10)
        finally:
            timer.cancel()
            if meter:
                meter.finished.set()
                meter.thread.join(timeout=2)
            stop(child)
        if timeout_fired.is_set():
            raise RuntimeError("load_deadline")
        if code:
            raise RuntimeError("load_failed")
        if len(result["phases"]) != 2:
            raise RuntimeError("missing_phase")
        if not all(row["valid"] for row in result["phases"]):
            raise RuntimeError("invalid_load_sample")
        if result["idle_latency"]["connect_first_echo_ms"]["failures"]:
            raise RuntimeError("invalid_idle_latency")
    return result


def run_case(root, binaries, case, implementation, label, duration, target, target_pid,
             *, vmess_cipher="aes-128-gcm", vmess_padding=False):
    if vmess_cipher not in ("aes-128-gcm", "chacha20-poly1305") or not isinstance(vmess_padding, bool):
        raise ValueError("invalid_vmess_fixture_options")
    directory = root / label
    directory.mkdir()
    number = port()
    socks_port = port()
    panel = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Panel)
    panel.case, panel.proxy_port, panel.requests = case, number, []
    threading.Thread(target=panel.serve_forever, daemon=True).start()
    common = {"type": "sspanel-uim", "api": "webapi", "server_type": "v2ray" if case == "vmess" else "ssr",
              "node_id": "42", "webapi_url": f"http://127.0.0.1:{panel.server_port}", "webapi_key": KEY,
              "listen": "127.0.0.1", "check_interval": "60", "submit_interval": "60", "tcp_timeout": "120", "udp_timeout": "2",
              "proxy_protocol": "false", "udp_proxy_protocol": "false", "force_proxy_protocol": "false",
              "redis_ip_limit_enable": "false", "redis_speed_limit_enable": "false", "redis_tcp_limit_enable": "false",
              "ban_private_ip": "false", "ssr_cid_limit": "false"}
    if implementation == "soo":
        common.update(soo_allow_http_loopback="true", soo_state_database=str(directory / "traffic.sqlite3"))
    else:
        common.update(user_conn_limit="0", user_tcp_limit="0", user_speed_limit="0", node_speed_limit="0",
                      forbidden_bit_torrent="false", domain_sniff="", sniff_redirect="false", detect_packet="false",
                      random_interval_range="0", auto_update="false", geo_update_enable="false",
                      submit_alive_ip_min_traffic="0", submit_traffic_min_traffic="0", access_log_enable="false",
                      log_file_dir="false", log_level="info")
    conf = directory / "server.conf"
    conf.write_text("".join(f"{k}={v}\n" for k, v in common.items()))
    empty = directory / "empty.txt"
    empty.write_text("")
    args = [binaries[implementation], "run", "-c", str(conf)] if implementation == "soo" else [
        binaries[implementation], "-c", str(conf), "-b", str(empty), "-w", str(empty), "-r", str(empty), "-d", str(empty)]
    server = client = None
    try:
        with (directory / "server.log").open("w") as server_log, (directory / "client.log").open("w") as client_log:
            server = spawn(args, directory, server_log, server_log)
            wait_port(server, number)
            proxy = {"name": "test", "type": case, "server": "127.0.0.1", "port": number, "udp": True}
            if case == "vmess":
                proxy.update(uuid=UUID, alterId=0, cipher=vmess_cipher, network="tcp")
                proxy.update({"packet-encoding": "", "global-padding": vmess_padding, "authenticated-length": False})
            else:
                proxy.update(cipher="chacha20-ietf", password="local-carrier-fixture", protocol="auth_aes128_sha1", obfs="tls1.2_ticket_auth")
                proxy["protocol-param"] = "7:local-user-fixture"
            config = {"mixed-port": socks_port, "allow-lan": False, "bind-address": "127.0.0.1", "mode": "rule",
                      "log-level": "warning", "ipv6": False, "proxies": [proxy], "rules": ["MATCH,test"]}
            client_conf = directory / "client.json"
            client_conf.write_text(json.dumps(config))
            client = start_mihomo(binaries["mihomo"], directory, client_conf, client_log, socks_port)
            result = workload(directory, binaries, f"127.0.0.1:{socks_port}", target,
                              {"server": server.pid, "mihomo": client.pid, "target": target_pid}, duration)
            result.update(protocol=case, implementation=implementation, label=label,
                          server_pid=server.pid, server_config_sha256=hashlib.sha256(conf.read_bytes()).hexdigest())
            if case == "vmess":
                result.update(vmess_cipher=vmess_cipher, vmess_padding=vmess_padding)
            dump(directory / "result.json", result)
            return result
    finally:
        if client:
            stop(client)
        if server:
            stop(server)
        dump(directory / "panel-requests.json", panel.requests)
        panel.shutdown()
        panel.server_close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("directory", type=pathlib.Path)
    parser.add_argument("--duration", type=int, default=30)
    parser.add_argument("--rounds", type=int, default=3)
    args = parser.parse_args()
    root = args.directory.resolve()
    manifest = json.loads((root / "manifest.json").read_text())
    binaries = {}
    for name, item in manifest.items():
        path = pathlib.Path(item["path"])
        assert hashlib.sha256(path.read_bytes()).hexdigest() == item["sha256"]
        binaries[name] = str(path)
    results = []
    with (root / "target.stderr").open("w") as error:
        target = spawn([binaries["load"], "-mode", "target"], root, subprocess.PIPE, error)
        address = json.loads(target.stdout.readline())["address"]
        direct = root / "direct"
        direct.mkdir()
        workload(direct, binaries, "", address, {"target": target.pid}, args.duration)
        for case in ("vmess", "ssr"):
            for i in range(args.rounds):
                order = ("soga", "soo") if i % 2 == 0 else ("soo", "soga")
                for implementation in order:
                    label = f"{case}-{i + 1}-{implementation}"
                    dump(root / "status.json", {"state": "running", "label": label, "completed": len(results)})
                    result = run_case(root, binaries, case, implementation, label, args.duration, address, target.pid)
                    results.append(result)
                    dump(root / "results.json", results)
        dump(root / "status.json", {"state": "complete", "completed": len(results)})


if __name__ == "__main__":
    def interrupted(*_):
        raise RuntimeError("interrupted")
    signal.signal(signal.SIGTERM, interrupted)
    try:
        main()
    except Exception as error:
        import sys
        dump(pathlib.Path(sys.argv[1]) / "status.json",
             {"state": "failed", "error_type": type(error).__name__, "error": str(error)})
        raise
    finally:
        cleanup_errors = []
        for child in reversed(CHILDREN):
            try:
                stop(child)
            except Exception as error:
                cleanup_errors.append(type(error).__name__)
        if cleanup_errors:
            raise RuntimeError("cleanup_failed:" + ",".join(cleanup_errors))
