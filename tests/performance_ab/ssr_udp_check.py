"""Linux SSR native UDP runtime and traffic check. See ssr_udp_check.md."""
import argparse
import contextlib
import errno
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import sqlite3
import subprocess
import sys
import threading
import time
import types
import urllib.parse

import auxiliary as aux
import run_test_bundle as groups
import udp_check as udp


HOST = "127.0.0.1"
LABEL = "ssr-native-udp"
SIZES = (1, 1200, 8192)
USER = 7
TRAFFIC = "/mod_mu/users/traffic"


def require(condition, code):
    if not condition:
        raise RuntimeError(code)


def failure(exc):
    result = {"error_type": type(exc).__name__}
    if isinstance(exc, RuntimeError) and str(exc).isascii() and str(exc).isidentifier():
        result["error_code"] = str(exc)
    return result


def inputs(root):
    manifest = groups.decode_json((root / "manifest.json").read_bytes())
    require(set(manifest) == {"soo", "mihomo", "runner"}, "manifest_roles")
    verified = {}
    for name, item in manifest.items():
        path = Path(item["path"])
        require(set(item) == {"path", "sha256"} and path.is_absolute() and path.is_file(), "manifest_entry")
        verified[name] = udp.identity(path)
        require(verified[name]["sha256"] == item["sha256"], "manifest_digest")
        if name != "runner":
            with path.open("rb") as handle:
                require(handle.read(4) == b"\x7fELF", "expected_linux_elf")
    require(len({row["sha256"] for row in verified.values()}) == 3, "duplicate_artifact")
    scripts = (__file__, aux.__file__, groups.__file__, udp.__file__)
    return {**verified, "scripts": {Path(f).name: udp.identity(Path(f)) for f in scripts}}


def journal(path):
    # Never open with create/write permissions, including during HTTP delivery.
    with contextlib.closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True, timeout=1)) as db:
        db.execute("BEGIN")
        states = dict(db.execute("SELECT state, COUNT(*) FROM batches GROUP BY state"))
        sending = db.execute("SELECT b.id,t.user_id,t.u,t.d FROM batches b "
                             "JOIN traffic t ON t.batch_id=b.id WHERE b.state='sending' "
                             "ORDER BY b.id,t.user_id").fetchall()
        return {"states": states, "sending": sending,
                "traffic_rows": db.execute("SELECT COUNT(*) FROM traffic").fetchone()[0],
                "inode": path.stat().st_ino}


def accounting_panel(base, database, reports):
    class Panel(base.Panel):
        def do_POST(self):
            parsed = urllib.parse.urlsplit(self.path)
            if parsed.path != TRAFFIC:
                return super().do_POST()
            event = {"received_monotonic": time.monotonic(), "responded": False}
            reports.append(event)
            try:
                query = urllib.parse.parse_qs(parsed.query)
                require(query == {"key": [base.KEY], "node_id": ["42"]}, "traffic_query")
                length = int(self.headers["Content-Length"])
                require(0 < length <= 4 * 1024 * 1024 and self.headers.get_content_type() == "application/json",
                        "traffic_headers")
                body = self.rfile.read(length)
                require(len(body) == length, "traffic_short_body")
                event.update(body_sha256=hashlib.sha256(body).hexdigest(), body_bytes=length)
                report = groups.decode_json(body)
                rows = report["data"]
                require(set(report) == {"data"} and isinstance(rows, list) and len(rows) <= 1, "traffic_shape")
                for row in rows:
                    require(set(row) == {"user_id", "u", "d"} and
                            all(type(v) is int and v >= 0 for v in row.values()), "traffic_row")
                event["data"] = rows
                event["body_json"] = body.decode("utf-8")
                event["journal"] = journal(database)
                sending = event["journal"]["sending"]
                if rows:
                    row = rows[0]
                    require(row["user_id"] == USER, "wrong_billed_user")
                    require(len(sending) == 1 and sending[0][1:] == (USER, row["u"], row["d"]),
                            "sending_mismatch")
                    event["batch_id"] = sending[0][0]
                else:
                    require(not sending, "unexpected_sending")
                # The original run.py panel still handles authentication, logging and ACK.
                stream = self.rfile
                try:
                    self.rfile = io.BytesIO(body)
                    super().do_POST()
                    event["responded"] = True
                finally:
                    self.rfile = stream
            except Exception as exc:
                event.update(failure(exc))
                self.close_connection = True
                self.send_error(400)

    return Panel


def verify_reports(case, result):
    events = [groups.decode_json(line)["fields"] for line in (case / "server.log").read_bytes().splitlines()]
    names = [event["event"] for event in events]
    ack = [event["batch_id"] for event in events if event["event"] == "traffic_acknowledged"]
    reports = result["reports"]
    totals = {key: sum(row[key] for report in reports for row in report.get("data", [])) for key in ("u", "d")}
    final = journal(case / "traffic.sqlite3")
    result.update(server_events=names, acknowledged_batch_ids=ack, totals=totals, final_journal=final)
    require(names.count("listening") == names.count("stopped") == 1 and
            not set(names).intersection({"traffic_requires_reconciliation", "empty_traffic_report_failed",
                                         "command_failed"}), "daemon_events")
    requests = groups.decode_json((case / "panel-requests.json").read_bytes())
    received = [r["body_bytes"] for r in requests if r["method"] == "POST" and r["path"] == TRAFFIC]
    require(all(r["responded"] and r["journal"]["inode"] == final["inode"] for r in reports)
            and received == [r["body_bytes"] for r in reports], "panel_delivery")
    billed = [r["batch_id"] for r in reports if r["data"]]
    require(billed and billed == ack and len(set(ack)) == len(ack), "traffic_ack_mismatch")
    require(totals == {"u": sum(SIZES), "d": sum(SIZES)}, "traffic_totals")
    require(not final["states"] and final["traffic_rows"] == 0, "journal_not_empty")


def listeners(port, pid):
    # Query only the synthetic server port. Never retain unrelated process listings.
    result = {"port": port, "pid": pid}
    for name, flag in (("tcp", "-lntp"), ("udp", "-lnup")):
        lines = subprocess.run(["ss", "-H", flag, "sport", "=", ":" + str(port)], check=True,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                               timeout=3, text=True).stdout.splitlines()
        if pid is None:
            require(not lines, "listener_not_released")
        else:
            require(lines and all(f"{HOST}:{port}" in line.split() and
                                  set(re.findall(r"pid=(\d+),", line)) == {str(pid)}
                                  for line in lines), "listener_owner")
        result[name] = lines
    return result


def packets(socks, echo, rows, check):
    control, relay = udp.associate(socks)
    with control, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as client:
        client.bind((HOST, 0))
        client.connect(relay)
        header = b"\x00\x00\x00" + udp.endpoint(echo.getsockname())
        for row in rows:
            check()
            sequence, size = row["sequence"], row["payload_bytes"]
            payload = bytes([sequence]) + bytes((i * 17 + sequence) % 256 for i in range(size - 1))
            packet = header + payload
            start = time.monotonic()
            row.update(relay=relay, target=echo.getsockname(), started_monotonic=start,
                       payload_sha256=hashlib.sha256(payload).hexdigest(),
                       packet_sha256=hashlib.sha256(packet).hexdigest())
            try:
                udp.association_alive(control)
                client.settimeout(udp.TIMEOUT)
                row["attempted"] = True
                require(client.send(packet) == len(packet), "short_send")
                echo.settimeout(udp.TIMEOUT)
                data, peer = echo.recvfrom(65535)
                row.update(target_peer=peer, target_bytes=len(data),
                           target_sha256=hashlib.sha256(data).hexdigest())
                require(peer[0] == HOST and data == payload, "target_payload_mismatch")
                require(echo.sendto(data, peer) == size, "short_echo")
                client.settimeout(max(0, start + udp.TIMEOUT - time.monotonic()))
                response, source = client.recvfrom(65535)
                row.update(response_source=source, response_bytes=len(response),
                           response_sha256=hashlib.sha256(response).hexdigest())
                require(source == relay and response == packet, "response_mismatch")
                udp.association_alive(control)
                require(time.monotonic() - start < udp.TIMEOUT, "packet_deadline")
                row["passed"] = True
            except Exception as exc:
                row.update(failure(exc))
            row["finished_monotonic"] = time.monotonic()
        require(not select.select([client, echo], [], [], 0.05)[0], "unexpected_extra_datagram")
        udp.association_alive(control)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--timeout", type=int, default=120)
    args = parser.parse_args()
    if sys.platform != "linux" or not 30 <= args.timeout <= 600:
        parser.error("Linux and timeout 30..600 seconds required")
    os.umask(0o077)
    root = args.directory.resolve(strict=True)
    output = root / "ssr-udp-functional"
    output.mkdir()
    case = output / LABEL
    deadline, interrupted = time.monotonic() + args.timeout, None
    errors, reports, cleanup, reservations = [], [], [], []
    roles = {}
    rows = [{"sequence": i, "payload_bytes": size, "attempted": False, "passed": False}
            for i, size in enumerate(SIZES, 1)]
    result = {"state": "running", "valid": False, "timeout_seconds": args.timeout, "packets": rows,
              "reports": reports, "expected_bytes_each_direction": sum(SIZES), "cleanup": cleanup}
    base = panel = None

    def interrupt(number, _frame):
        nonlocal interrupted
        interrupted = number

    def check():
        if interrupted is not None or time.monotonic() >= deadline:
            raise TimeoutError("interrupted_or_deadline")

    def port():
        # run_case asks for the server and the mixed port, in that order.
        # Reserve both transports until immediately before each corresponding spawn.
        for _ in range(8):
            check()
            with contextlib.ExitStack() as held:
                tcp = held.enter_context(socket.socket(socket.AF_INET, socket.SOCK_STREAM))
                tcp.bind((HOST, 0))
                datagram = held.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
                try:
                    datagram.bind(tcp.getsockname())
                except OSError as exc:
                    if exc.errno == errno.EADDRINUSE:
                        continue
                    raise
                reservations.append(held.pop_all())
                return tcp.getsockname()[1]
        raise RuntimeError("dual_port_unavailable")

    def make_panel(*params):
        nonlocal panel
        panel = aux.ManagedPanelServer(*params)
        return panel

    def spawn(argv, cwd, stdout, stderr):
        check()
        role = "soo" if argv[0] == binaries["soo"] else "mihomo"
        require(argv[0] == binaries[role] and cwd == case, "unexpected_launch")
        reservations.pop(0).close()
        child = subprocess.Popen(argv, cwd=cwd, stdin=subprocess.DEVNULL,
                                 stdout=stdout, stderr=stderr, start_new_session=True)
        base.CHILDREN.append(child)
        roles[child.pid] = role
        return child

    def stop(child):
        # Give soo's bounded final traffic submission time to finish before escalation.
        role = roles[child.pid]
        item = {"role": role, "pid": child.pid, "term_sent": False}
        cleanup.append(item)
        try:
            if child.poll() is None:
                os.killpg(child.pid, signal.SIGTERM)
                item["term_sent"] = True
                try:
                    child.wait(timeout=25 if role == "soo" else 5)
                except subprocess.TimeoutExpired:
                    errors.append("graceful_stop_timeout")
            else:
                errors.append("unexpected_early_exit")
            if child.poll() is None or groups.live_group(child.pid):
                item["escalation"] = groups.stop_group(child)
                errors.append("cleanup_escalation")
            item.update(returncode=child.poll(), remaining_live_pids=groups.live_group(child.pid))
            if child.returncode is None or item["remaining_live_pids"]:
                errors.append("group_not_reaped")
            else:
                base.CHILDREN.remove(child)
                if child.returncode not in ((0,) if role == "soo" else (0, -signal.SIGTERM)):
                    errors.append("unexpected_exit_status")
        except Exception as exc:
            errors.append("stop_" + type(exc).__name__)

    def workload(directory, _binaries, socks, address, pids, _duration):
        check()
        config = groups.decode_json((directory / "client.json").read_bytes())
        options = dict(line.split("=", 1) for line in (directory / "server.conf").read_text().splitlines())
        proxy, = config["proxies"]
        port = panel.proxy_port
        require(directory == case and address == f"{HOST}:{echo.getsockname()[1]}"
                and options["server_type"] == "ssr" and options["listen"] == HOST
                and options["udp_proxy_protocol"] == "false" and options["submit_interval"] == "60"
                and options["soo_state_database"] == str(case / "traffic.sqlite3")
                and options["webapi_url"] == f"http://{HOST}:{panel.server_port}", "server_config")
        require(socks == f"{HOST}:{config['mixed-port']}" and config["bind-address"] == HOST
                and config["allow-lan"] is False and config["rules"] == ["MATCH,test"]
                and proxy["name"] == "test" and proxy["type"] == "ssr" and proxy["udp"] is True
                and proxy["server"] == HOST and proxy["port"] == port
                and proxy["cipher"] == "chacha20-ietf" and proxy["protocol"] == "auth_aes128_sha1"
                and proxy["obfs"] == "tls1.2_ticket_auth" and proxy["protocol-param"] == "7:local-user-fixture",
                "client_config")

        def snapshot():
            data = {"listeners": listeners(port, pids["server"]), "processes": {}}
            for name, binary in (("server", "soo"), ("mihomo", "mihomo")):
                pid = pids[name]
                exe = Path(f"/proc/{pid}/exe")
                require(roles[pid] == binary and exe.samefile(binaries[binary]), "executable_identity")
                data["processes"][name] = {"pid": pid, "start_ticks": base.process(pid)["start_ticks"],
                                           "sha256": groups.file_sha(exe)}
                require(data["processes"][name]["sha256"] == verified[binary]["sha256"], "live_digest")
            return data

        result["before"] = snapshot()
        udp.dump(output / "status.json", result)
        try:
            packets((HOST, config["mixed-port"]), echo, rows, check)
        finally:
            result["after"] = snapshot()
            udp.dump(output / "status.json", result)
        require(result["before"]["processes"] == result["after"]["processes"], "process_replaced")
        return {"client_config_sha256": groups.file_sha(directory / "client.json"), "packets": rows}

    udp.dump(output / "status.json", result)
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, interrupt)
    try:
        verified = inputs(root)
        udp.dump(output / "verified-manifest.json", verified)
        binaries = {name: verified[name]["path"] for name in ("soo", "mihomo")}
        sys.dont_write_bytecode = True
        spec = importlib.util.spec_from_file_location("ssr_udp_runner", verified["runner"]["path"])
        base = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(base)
        base.port, base.spawn, base.stop, base.workload = port, spawn, stop, workload
        base.Panel = accounting_panel(base, case / "traffic.sqlite3", reports)
        base.http = types.SimpleNamespace(server=types.SimpleNamespace(ThreadingHTTPServer=make_panel))
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as echo:
            echo.bind((HOST, 0))
            trial = base.run_case(output, binaries, "ssr", "soo", LABEL, 0,
                                  f"{HOST}:{echo.getsockname()[1]}", os.getpid())
        require(trial["protocol"] == "ssr" and trial["implementation"] == "soo", "case_identity")
        result["released"] = listeners(panel.proxy_port, None)
        verify_reports(case, result)
        require(inputs(root) == verified, "input_changed")
        require(all(r["passed"] for r in rows), "packet_check_failed")
        check()
    except BaseException as exc:
        result.update(state="failed", **failure(exc))
    finally:
        for child in reversed(list(getattr(base, "CHILDREN", []))):
            stop(child)
        for held in reservations:
            held.close()
        if panel is not None and panel.fileno() >= 0:
            try:
                thread = getattr(panel, "serve_thread", None)
                if thread and thread.is_alive():
                    panel.shutdown()
                panel.server_close()
            except Exception as exc:
                errors.append("panel_" + type(exc).__name__)
        if any(t is not threading.main_thread() for t in threading.enumerate()):
            errors.append("thread_not_joined")
        if errors:
            result.update(state="cleanup_failed", cleanup_errors=errors)
        if interrupted is not None or time.monotonic() >= deadline:
            result.update(signal=interrupted, timed_out=time.monotonic() >= deadline)
            if result["state"] == "running":
                result["state"] = "failed"
        if result["state"] == "running":
            result["state"] = "complete" if [item["role"] for item in cleanup] == ["mihomo", "soo"] else "failed"
        result["valid"] = result["state"] == "complete"
        result["passed_packets"] = sum(row["passed"] for row in rows)
        result["artifacts"] = {p.name: groups.file_sha(p) for p in case.glob("*") if p.is_file() and
                               p.name in {"result.json", "server.conf", "client.json", "server.log",
                                          "client.log", "panel-requests.json", "traffic.sqlite3"}}
        udp.dump(output / "result.json", result)
        udp.dump(output / "status.json", result)
    print(json.dumps({key: result[key] for key in ("state", "valid", "passed_packets")}))
    return 0 if result["valid"] else 1


if __name__ == "__main__":
    sys.exit(main())
