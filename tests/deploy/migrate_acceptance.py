#!/usr/bin/env python3
"""Root-only Linux systemd acceptance of the public migration CLI. See migrate_acceptance.md."""

import argparse
from contextlib import closing
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import secrets
import signal
import socket
import stat
import subprocess
import sys
import threading
import time
from urllib.parse import urlsplit

HOST = "127.0.0.1"
UNITS = Path("/etc/systemd/system")
ROOT = Path("/var/lib/soo-migrate")
PROPS = ("Id", "MainPID", "InvocationID", "ActiveState", "SubState", "UnitFileState",
         "FragmentPath", "DropInPaths", "NRestarts", "ControlGroup")
STOP = threading.Event()
PANEL_PORTS = set()
DEFAULT_AUXILIARY = {"b": Path("/etc/soga/blockList"), "w": Path("/etc/soga/whiteList"),
                     "r": Path("/etc/soga/routes.toml"), "d": Path("/etc/soga/dns.yml")}


class Failure(Exception):
    pass


def require(ok, reason):
    if not ok:
        raise Failure(reason)


def reason(exc):
    return str(exc) if isinstance(exc, Failure) else type(exc).__name__


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def default_auxiliary_identity():
    records = {}
    for flag, path in DEFAULT_AUXILIARY.items():
        for parent in path.parents:
            info = parent.lstat()
            require(stat.S_ISDIR(info.st_mode) and info.st_uid == 0 and not info.st_mode & 0o022,
                    "default_auxiliary_parent_untrusted")
        descriptor = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(descriptor, "rb") as handle:
            info = os.fstat(handle.fileno())
            require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == info.st_gid == 0
                    and stat.S_IMODE(info.st_mode) == 0o644 and info.st_size <= 4 * 1024 * 1024,
                    "default_auxiliary_untrusted")
            data = handle.read(4 * 1024 * 1024 + 1)
            after = os.fstat(handle.fileno())
            require(len(data) == info.st_size and os.path.samestat(info, path.lstat())
                    and all(getattr(after, key) == getattr(info, key) for key in
                            ("st_dev", "st_ino", "st_size", "st_mtime_ns", "st_ctime_ns", "st_mode",
                             "st_uid", "st_gid", "st_nlink")), "default_auxiliary_changed_during_read")
        text = data.decode("utf-8").replace("\r\n", "\n")
        require(all(char in "\t\n" or (ord(char) >= 32 and not 127 <= ord(char) <= 159
                    and char not in "\u2028\u2029") for char in text)
                and all(not line.strip(" \t") or line.lstrip(" \t").startswith("#") for line in text.split("\n")),
                "default_auxiliary_active_or_invalid")
        records[flag] = {"path": str(path), "sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data),
                         "mode": stat.S_IMODE(info.st_mode), "uid": info.st_uid, "gid": info.st_gid,
                         "device": info.st_dev, "inode": info.st_ino}
    return records


def load(path):
    spec = importlib.util.spec_from_file_location(path.stem, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def command(*args, timeout=20):
    proc = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, timeout=timeout)
    require(proc.returncode == 0, args[0] + "_failed")
    return proc.stdout.decode()


def state(unit):
    raw = command("systemctl", "show", "--all", "--property=" + ",".join(PROPS), unit)
    values = dict(line.split("=", 1) for line in raw.splitlines() if "=" in line)
    require(values["Id"] == unit and not values["DropInPaths"], "unit_override")
    return values


def stopped(props):
    if (props["MainPID"] != "0" or props["ActiveState"] not in ("inactive", "failed")
            or props["UnitFileState"] != "disabled"):
        return False
    group = props["ControlGroup"]
    if not group:
        return True
    require(group.startswith("/") and ".." not in Path(group).parts, "invalid_cgroup")
    directory = Path("/sys/fs/cgroup") / group.lstrip("/")
    for path in directory.rglob("cgroup.procs"):
        try:
            if path.read_text().split():
                return False
        except FileNotFoundError:
            continue
    return True


def source_guard(allowed):
    # Catch unmanaged processes as well as unexpected systemd instances. Never report their argv.
    raw = command("systemctl", "list-units", "--type=service", "--state=running", "--no-legend",
                  "--plain", "--no-pager", "soga.service", "soga@*.service")
    require({line.split()[0] for line in raw.splitlines() if line.strip()} == set(allowed),
            "unexpected_running_source_units")
    pids = {state(unit)["MainPID"] for unit in allowed}
    seen = set()
    for path in Path("/proc").iterdir():
        if not path.name.isdigit():
            continue
        try:
            executable = os.readlink(path / "exe")
        except (FileNotFoundError, ProcessLookupError):
            continue
        if Path(executable.removesuffix(" (deleted)")).name == "soga":
            seen.add(path.name)
    require(seen == pids, "unexpected_running_soga_processes")


def exclusive(port, pid, udp=False):
    lines = command("ss", "-H", "-lnup" if udp else "-lntp", "sport", "=", ":" + str(port)).splitlines()
    return bool(lines) and pid != "0" and all(
        set(re.findall(r"pid=(\d+),", line)) == {pid} and HOST + ":" + str(port) in line
        for line in lines)


def sync_events(invocation, pid):
    require(re.fullmatch("[0-9a-f]{32}", invocation), "invocation_id")
    raw = command("journalctl", "_SYSTEMD_INVOCATION_ID=" + invocation, "_PID=" + pid,
                  "--no-pager", "--all", "-o", "json")
    events = []
    for line in raw.splitlines():
        try:
            fields = json.loads(json.loads(line)["MESSAGE"])["fields"]
            event = fields["event"]
        except (KeyError, TypeError, ValueError):
            continue
        if event in ("listening", "panel_sync_ok"):
            require(fields.get("node_id") == 42, "node_mismatch")
            events.append(event)
    require(events[:2] == ["listening", "panel_sync_ok"], "listening_or_first_sync_missing")
    return events


def settings(base, protocol, panel):
    common = dict(type="sspanel-uim", api="webapi", server_type="v2ray" if protocol == "vmess" else "ssr",
                  node_id="42", webapi_url=f"http://{HOST}:{panel.server_port}", webapi_key=base.KEY,
                  listen=HOST, check_interval="2", submit_interval="60", tcp_timeout="120", udp_timeout="2",
                  proxy_protocol="false", udp_proxy_protocol="false", force_proxy_protocol="false",
                  redis_ip_limit_enable="false", redis_speed_limit_enable="false", redis_tcp_limit_enable="false",
                  ban_private_ip="false", ssr_cid_limit="false")
    old = dict(common, user_conn_limit="0", user_tcp_limit="0", user_speed_limit="0", node_speed_limit="0",
               forbidden_bit_torrent="false", domain_sniff="", sniff_redirect="false", detect_packet="false",
               random_interval_range="0", auto_update="false", geo_update_enable="false",
               submit_alive_ip_min_traffic="0", submit_traffic_min_traffic="0", access_log_enable="false",
               log_file_dir="false", log_level="info")
    return old, dict(common, soo_allow_http_loopback="true", soo_soga_route_compatibility="true")


def client_config(base, protocol, port, socks):
    proxy = {"name": "test", "type": protocol, "server": HOST, "port": port, "udp": True}
    if protocol == "vmess":
        proxy.update(uuid=base.UUID, alterId=0, cipher="aes-128-gcm", network="tcp")
        proxy.update({"packet-encoding": "", "global-padding": False, "authenticated-length": False})
    else:
        proxy.update(cipher="chacha20-ietf", password="local-carrier-fixture",
                     protocol="auth_aes128_sha1", obfs="tls1.2_ticket_auth")
        proxy["protocol-param"] = "7:local-user-fixture"
    return {"mixed-port": socks, "allow-lan": False, "bind-address": HOST, "mode": "rule",
            "log-level": "warning", "ipv6": False, "proxies": [proxy], "rules": ["MATCH,test"]}


def tcp_probe(case, peer, label):
    base, aux = case.base, case.aux
    directory = peer.directory / label
    directory.mkdir()
    socks = base.port()
    config = directory / "client.json"
    base.dump(config, client_config(base, peer.protocol, peer.port, socks))
    probe_offset = len(case.record["probes"])
    evidence = {"probe": label, "protocol": peer.protocol, "echoes": []}
    case.record["probes"].append(evidence)
    with (directory / "mihomo.log").open("xb") as log:
        child = base.start_mihomo(str(case.args.mihomo), directory, config, log, socks)
        try:
            evidence["pid"] = child.pid
            with closing(aux.Session((HOST, socks), case.target.server_address)) as session:
                for size in (32, 65536):
                    evidence["echoes"].append(session.exchange(b"P", size))
                evidence["target"] = aux.target_count(case.target, 1)
                require(session.identity in case.target.identities and child.poll() is None, "probe_identity")
            if case.network is not None:
                case.network.probe(peer, label, socks, child)
        finally:
            base.stop(child)
            child.stdin.close()
            for probe in case.record["probes"][probe_offset:]:
                probe["returncode"] = child.returncode
    require(child.returncode == 0, "mihomo_exit")
    aux.target_count(case.target, 0)


class Peer:
    def __init__(self, case, label, protocol):
        self.case = case
        self.protocol = protocol
        self.name = f"soo-migrate-test-{case.nonce}-{label}"
        self.old = f"soga@{self.name}.service"
        self.new = f"soo@{self.name}.service"
        self.enabled = "enabled" if label == "a" else "disabled"
        self.directory = case.directory / label
        self.directory.mkdir()
        self.source = self.directory / "soga.conf"
        self.config = self.directory / "soo.conf"
        self.installed = Path("/etc/soo") / self.name / "soo.conf"
        self.owned = None
        self.panel = None
        self.files = {}
        self.ledger = None
        self.prepared = None

    def setup(self, environment=None, *, after_nss_lookup=False, default_auxiliary=False, network_fixture=None):
        for p in (UNITS / self.old, UNITS / self.new, self.installed.parent):
            require(not os.path.lexists(p), "fixture_name_collision")

        class Handler(self.case.base.Panel):
            def do_GET(handler):
                if urlsplit(handler.path).path == "/mod_mu/nodes/42/info" and self is self.case.peers[1]:
                    if self.case.fault(handler):
                        return
                super().do_GET()

        self.panel = self.case.aux.ManagedPanelServer((HOST, 0), Handler)
        self.panel.case, self.panel.requests = self.protocol, []
        threading.Thread(target=self.panel.serve_forever, name=self.name).start()
        require(self.panel.server_port not in PANEL_PORTS, "duplicate_panel_port")
        PANEL_PORTS.add(self.panel.server_port)
        with socket.socket() as tcp, socket.socket(type=socket.SOCK_DGRAM) as udp:
            tcp.bind((HOST, 0))
            self.port = tcp.getsockname()[1]
            udp.bind((HOST, self.port))
        self.panel.proxy_port = self.port
        old, new = settings(self.case.base, self.protocol, self.panel)
        if network_fixture is not None:
            require(not default_auxiliary, "network_requires_private_auxiliary")
            old.update(network_fixture.settings)
            new.update(network_fixture.settings)
        for path, cfg in ((self.source, old), (self.config, new)):
            path.write_text("".join(f"{k}={v}\n" for k, v in cfg.items()))
        scope = hashlib.sha256((new["webapi_url"] + "\n42").encode()).hexdigest()
        self.ledger = Path("/var/lib/soo") / f"traffic-{scope}.db"
        require(not os.path.lexists(self.ledger) and not os.path.lexists(str(self.ledger) + ".lock"),
                "ledger_collision")
        unit = UNITS / self.old
        self.files = {"soga.conf": self.source, "unit": unit, "soga": self.case.args.soga}
        argv = [str(self.case.args.soga), "-c", str(self.source)]
        if default_auxiliary:
            self.default_auxiliary_records = default_auxiliary_identity()
        for flag, filename in (("b", "blockList"), ("w", "whiteList"), ("r", "routes.toml"), ("d", "dns.yml")):
            if default_auxiliary:
                path = DEFAULT_AUXILIARY[flag]
            else:
                path = self.directory / filename
                with path.open("xb") as handle:
                    handle.write(network_fixture.files.get(flag, b"") if network_fixture is not None else b"")
                argv.extend(["-" + flag, str(path)])
            self.files["aux-" + flag] = path
        # These are fixture-owned simple assignments, never an arbitrary unit fragment.
        assignments = []
        for key, value in (environment or {}).items():
            require(re.fullmatch(r"[A-Za-z_][A-Za-z_0-9]*", key)
                    and re.fullmatch(r"[a-zA-Z0-9_./+=-]*", value), "invalid_fixture_environment")
            assignments.append(f"Environment={key}={value}\n")
        content = ("[Unit]\nDescription=Isolated soo migration test source\n"
                   + ("After=network.target nss-lookup.target\n" if after_nss_lookup else "") +
                   "[Service]\nType=simple\nUser=root\nGroup=root\nKillMode=control-group\n"
                   f"{''.join(assignments)}"
                   f"WorkingDirectory={self.directory}\nExecStart={' '.join(argv)}\n"
                   "Restart=no\nTimeoutStopSec=120\nUMask=0077\n[Install]\nWantedBy=multi-user.target\n")
        with unit.open("x") as out:
            out.write(content)
        self.owned = digest(unit)
        self.original = {key: digest(path) for key, path in self.files.items()}
        command("systemctl", "daemon-reload")
        require(state(self.old)["FragmentPath"] == str(unit) and state(self.old)["MainPID"] == "0",
                "unexpected_source_definition")
        if self.enabled == "enabled":
            command("systemctl", "enable", self.old)
        command("systemctl", "start", self.old)
        deadline = time.monotonic() + 45
        while time.monotonic() < deadline:
            props = state(self.old)
            if self.owns_port(props["MainPID"]):
                return
            require(props["ActiveState"] != "failed" and not STOP.is_set(), "source_start_failed")
            time.sleep(.2)
        raise Failure("source_listen_timeout")

    def owns_port(self, pid):
        return exclusive(self.port, pid) and (self.protocol != "ssr" or exclusive(self.port, pid, True))

    def snapshot(self, migrated):
        unit = self.new if migrated else self.old
        current = state(unit)
        pid = current["MainPID"]
        require(current["ActiveState"] == "active" and current["SubState"] == "running"
                and current["UnitFileState"] == ("enabled" if migrated else self.enabled)
                and current["FragmentPath"] == str(UNITS / unit) and current["NRestarts"] == "0",
                "service_state")
        binary = self.case.release if migrated else self.case.args.soga
        require(os.readlink("/proc/" + pid + "/exe") == str(binary) and self.owns_port(pid), "listener_owner")
        if migrated:
            require(digest(binary) == self.case.binary_sha and digest(self.config) == digest(self.installed),
                    "target_files_changed")
            self.check_resources(installed=True)
            sync_events(current["InvocationID"], pid)
        other = self.old if migrated else self.new
        if (UNITS / other).exists():
            require(stopped(state(other)), "peer_still_active")
        require(state(unit) == current, "service_changed_during_probe")
        return dict(current, tcp_port=self.port, udp_port=self.port if self.protocol == "ssr" else None)

    def bind_prepared(self, tx, plan):
        items = [item for item in plan["instances"] if item["instance"] == self.name]
        require(len(items) == 1 and plan["transaction_id"] == tx.name, "prepared_instance_identity")
        item = items[0]
        require(item["source"]["unit"] == self.old and item["target_unit"] == self.new
                and item["target_config"] == str(self.installed)
                and item["target_directory"] == str(self.installed.parent)
                and item["source"]["config"]["sha256"] == self.original["soga.conf"],
                "prepared_source_or_target_identity")
        frozen = tx / "inputs" / self.name / "soo.conf"
        require(digest(frozen) == item["target_config_sha256"], "prepared_config_digest")
        expected = {"soo_routes": "routes.toml", "soo_dns_rules": "dns.yml",
                    "soo_geosite": "geosite.dat", "soo_geoip": "geoip.dat"}
        copied = item["copied_files"]
        require(len({row["field"] for row in copied}) == len(copied)
                and all(expected.get(row["field"]) == row["filename"] for row in copied),
                "prepared_resource_names")
        original = Path(item["input_config"]["path"])
        require(digest(original) == item["input_config"]["sha256"], "prepared_input_digest")

        def fields(path):
            values = {}
            for line in path.read_text().splitlines():
                if line.strip() and not line.lstrip().startswith("#"):
                    key, value = line.split("=", 1)
                    require(key.strip() not in values, "prepared_duplicate_field")
                    values[key.strip()] = value.strip()
            return values

        preserved = fields(original)
        preserved["soo_soga_route_compatibility"] = "true"
        preserved.update({row["field"]: row["filename"] for row in copied})
        require(fields(frozen) == preserved, "prepared_configuration_not_preserved")
        identity = {"config": str(frozen), "sha256": item["target_config_sha256"],
                    "files": copied, "gid": plan["account"]["gid"]}
        require(self.prepared is None or self.prepared == identity, "prepared_identity_changed")
        self.prepared, self.config = identity, frozen
        self.check_resources()

    def check_resources(self, *, installed=False):
        require(self.prepared is not None and digest(self.config) == self.prepared["sha256"],
                "frozen_configuration_changed")
        paths = [(self.config.parent, 0o600, 0)]
        if installed:
            paths.append((self.installed.parent, 0o640, self.prepared["gid"]))
        for row in self.prepared["files"]:
            for directory, mode, gid in paths:
                path = directory / row["filename"]
                info = path.lstat()
                require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_uid == 0
                        and info.st_gid == gid and stat.S_IMODE(info.st_mode) == mode
                        and info.st_size == row["file"]["bytes"] and digest(path) == row["file"]["sha256"],
                        "network_resource_changed")

    def backup_check(self):
        backup = self.case.tx / "backups" / self.name
        self.check_inputs()
        require(self.original == {key: digest(backup / key) for key in self.files}, "backup_mismatch")
        require(backup.stat().st_mode & 0o777 == 0o700, "backup_permissions")
        return self.original

    def check_inputs(self, override=None):
        expected = self.original | (override or {})
        require(expected == {key: digest(path) for key, path in self.files.items()}, "source_modified")
        if hasattr(self, "default_auxiliary_records"):
            require(default_auxiliary_identity() == self.default_auxiliary_records,
                    "default_auxiliary_identity_changed")

    def stop_unit(self, migrated):
        unit = self.new if migrated else self.old
        path = UNITS / unit
        if migrated:
            if not self.case.tx or not path.exists():
                return
            expected = digest(self.case.tx / "inputs" / self.name / "soo.service")
        else:
            if not self.owned:
                return
            expected = self.owned
        require(not path.is_symlink() and digest(path) == expected, "cleanup_ownership")
        command("systemctl", "daemon-reload")
        props = state(unit)
        require(props["FragmentPath"] == str(path), "cleanup_foreign_fragment")
        if props["MainPID"] != "0" or props["ActiveState"] not in ("inactive", "failed"):
            command("systemctl", "stop", unit, timeout=150)
        if props["UnitFileState"] == "enabled":
            command("systemctl", "disable", unit)
        props = state(unit)
        require(stopped(props), "cleanup_service")
        self.case.record["stopped"][unit] = props
        if not migrated:
            require(not path.is_symlink() and digest(path) == self.owned, "source_changed_at_cleanup")
            path.unlink()

    def close_panel(self):
        if self.panel:
            self.panel.shutdown()
            self.panel.server_close()
            self.case.base.dump(self.directory / "requests.json", self.panel.requests)


class Scenario:
    def __init__(self, args, base, aux, name, record):
        self.args, self.base, self.aux = args, base, aux
        self.target = None
        self.network = None
        self.directory = args.directory / name
        self.directory.mkdir()
        self.nonce = secrets.token_hex(6)
        self.name = name
        self.record = record
        self.record.update(nonce=self.nonce, commands=[], snapshots={}, probes=[], stopped={}, cleanup_errors=[])
        self.binary_sha = digest(args.soo)
        self.release = Path("/opt/soo/releases") / self.binary_sha / "soo"
        self.tx = self.plan = self.child = None
        self.peers = [Peer(self, "a", "vmess"), Peer(self, "b", "ssr")]
        self.inject = False
        self.mapping = self.directory / "mapping.json"

    def fault(self, handler):
        # Only interfere with the second *new* service's initial node GET.
        if not self.inject:
            return False
        first, second = self.peers
        if not (UNITS / second.new).exists():
            return False
        try:
            if state(second.old)["MainPID"] != "0":
                return False
            new = state(second.new)
            if new["MainPID"] == "0":
                return False
            first_up = first.snapshot(True)
            require(os.readlink("/proc/" + new["MainPID"] + "/exe") == str(self.release),
                    "fault_target_not_new")
            fault = {"first_ready": first_up, "second_starting": new, "at_ns": time.monotonic_ns()}
            self.record["fault"] = fault
            self.record["ledger_before_rollback"] = self.ledgers()
            self.inject = False
            if self.name == "interrupt":
                require(self.child is not None and self.child.poll() is None, "cli_exited_before_signal")
                self.child.send_signal(signal.SIGTERM)
                fault["signal"] = "SIGTERM"
                return False
            handler.send_error(503)
            fault["status"] = 503
            return True
        except Exception as exc:
            self.record["injection_error"] = reason(exc)
            self.inject = False
            return False

    def cli(self, label, action, *params, reject=None):
        require(not STOP.is_set(), "runner_interrupted")
        entry = {"case": label, "action": action, "started_ns": time.monotonic_ns(), "valid": False}
        self.record["commands"].append(entry)
        self.base.dump(self.directory / "attempt.json", self.record)
        argv = [sys.executable, "-B", str(self.args.script), action, *map(str, params)]
        with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
            self.child = child
            try:
                out, err = child.communicate(timeout=480)
            except subprocess.TimeoutExpired:
                child.terminate()
                child.communicate(timeout=360)
                raise Failure("migration_timeout") from None
            finally:
                self.child = None
        entry.update(exit=child.returncode, finished_ns=time.monotonic_ns(), stderr_bytes=len(err),
                     stdout_sha256=hashlib.sha256(out).hexdigest(), stderr_sha256=hashlib.sha256(err).hexdigest())
        # Root-private files retain even malformed replies; never echo them to the runner log.
        for stream, data in (("stdout", out), ("stderr", err)):
            with (self.directory / f"cli-{label}.{stream}").open("xb") as saved:
                saved.write(data)
        self.base.dump(self.directory / "attempt.json", self.record)
        require(len(out.splitlines()) == 1 and self.base.KEY.encode() not in out + err, "cli_output")
        obj = json.loads(out)
        entry.update(state=obj.get("state"), reason=obj.get("reason"))
        self.base.dump(self.directory / "attempt.json", self.record)
        require(obj["schema_version"] == 1 and obj["action"] == action, "cli_identity")
        if reject:
            require(child.returncode == 1 and obj["state"] == "failed" and entry.get("reason") == reject,
                    "wrong_failure_category")
        else:
            expected = {"inspect": "inspected", "prepare": "prepared", "apply": "applied", "rollback": "rolled_back"}
            require(child.returncode == 0 and obj["state"] == expected[action], "cli_failed")
        entry["valid"] = True
        self.base.dump(self.directory / "attempt.json", self.record)
        return obj

    def snapshot(self, key, migrated=False, echo=False):
        source_guard([] if migrated else [peer.old for peer in self.peers])
        values = {}
        for peer in self.peers:
            current = peer.snapshot(migrated)
            if echo:
                tcp_probe(self, peer, key)
                require(current == peer.snapshot(migrated), "changed_during_traffic")
            values[peer.name] = current
        self.record["snapshots"][key] = values
        return values

    def prepare(self, label, reject=None, mapping=None, sha=None):
        source_guard([peer.old for peer in self.peers])
        obj = self.cli(label, "prepare", "--binary", self.args.soo, "--sha256", sha or self.binary_sha,
                       "--mapping", mapping or self.mapping, reject=reject)
        require(self.snapshot(label) == self.record["snapshots"]["before"], "prepare_changed_source")
        if reject:
            return
        tx = Path(obj["transaction"])
        require(tx.parent == ROOT and re.fullmatch("[0-9a-f]{32}", tx.name) and tx.resolve(strict=True) == tx
                and tx.stat().st_mode & 0o777 == 0o700, "transaction_identity")
        self.tx, self.plan = tx, obj["plan_sha256"]
        require(obj["instances"] == 2 and digest(tx / "plan.json") == self.plan, "plan_identity")
        plan = json.loads((tx / "plan.json").read_bytes())
        for peer in self.peers:
            peer.bind_prepared(tx, plan)
        self.record.update(transaction=str(tx), plan_sha256=self.plan,
                           backups={p.name: p.backup_check() for p in self.peers})
        require(all(not p.installed.exists() and not (UNITS / p.new).exists() and not p.ledger.exists()
                    for p in self.peers), "prepare_activated")

    def transition(self, label, action, reject=None):
        result = self.cli(label, action, "--transaction", self.tx, "--plan-sha256", self.plan, reject=reject)
        if not reject:
            require(result["transaction"] == str(self.tx) and result["plan_sha256"] == self.plan, "wrong_plan")
        require(digest(self.tx / "plan.json") == self.plan, "plan_modified")
        tx_state = json.loads((self.tx / "state.json").read_bytes())
        self.record["commands"][-1]["transaction_state"] = tx_state["state"]
        return tx_state

    def negatives(self, rows):
        for name, subset, error in (
            ("omitted", rows[:1], "mapping_must_cover_all_running_soga"),
            ("relative", [dict(rows[0], config="soo.conf"), rows[1]], "path_invalid"),
        ):
            path = self.directory / (name + ".json")
            self.base.dump(path, {"schema_version": 1, "instances": subset})
            self.prepare(name, error, mapping=path)
        self.prepare("sha", "binary_sha256_mismatch", sha="0" * 64)
        second = self.peers[1]
        aux = second.files["aux-b"]
        second.check_inputs()
        aux.write_bytes(b"example.invalid\n")
        expected = {"aux-b": digest(aux)}
        try:
            self.prepare("nonempty", "source_auxiliary_file_nonempty")
        finally:
            second.check_inputs(expected)
            aux.write_bytes(b"")
        second.check_inputs()
        # Reserve a private target name. No live unit or existing file is replaced.
        collision = UNITS / self.peers[1].new
        sentinel = (b"[Unit]\nDescription=Reserved test target\n[Service]\nExecStart=/usr/bin/false\n"
                    b"[Install]\nWantedBy=multi-user.target\n")
        with collision.open("xb") as out:
            out.write(sentinel)
        try:
            command("systemctl", "daemon-reload")
            self.prepare("occupied", "target_path_already_exists")
        finally:
            require(not collision.is_symlink() and collision.read_bytes() == sentinel, "sentinel_changed")
            collision.unlink()
            command("systemctl", "daemon-reload")

    def ledgers(self):
        result = {}
        for peer in self.peers:
            require(peer.ledger.is_file() and not peer.ledger.is_symlink(), "ledger_missing")
            st = peer.ledger.stat()
            result[peer.name] = {"device": st.st_dev, "inode": st.st_ino}
        require(len({(v["device"], v["inode"]) for v in result.values()}) == 2, "ledger_shared")
        return result

    def release_identity(self):
        st = self.release.lstat()
        require(self.release.is_file() and not self.release.is_symlink() and st.st_uid == st.st_gid == 0
                and st.st_mode & 0o7777 == 0o755 and digest(self.release) == self.binary_sha, "release_identity")
        return {"device": st.st_dev, "inode": st.st_ino, "mtime_ns": st.st_mtime_ns, "sha256": self.binary_sha}

    def partial_rollback(self, running):
        # The original file is inactive. Keep its descriptor open so even the
        # repair cannot replace its inode or overwrite a substituted file.
        first, second = self.peers
        first.backup_check()
        with first.source.open("r+b") as source:
            st = os.fstat(source.fileno())
            original = source.read()
            require(os.path.samestat(st, first.source.lstat()) and st.st_nlink == 1
                    and hashlib.sha256(original).hexdigest() == first.original["soga.conf"],
                    "source_identity_before_drift")
            extra = b"# test partial rollback\n"
            source.write(extra)
            source.flush()
            changed = hashlib.sha256(original + extra).hexdigest()
            self.record["drift"] = {"device": st.st_dev, "inode": st.st_ino, "changed_sha256": changed}
            try:
                failed = self.transition("partial_rollback", "rollback", "rollback_incomplete")
                self.base.dump(self.directory / "partial-state.json", failed)
                self.record["partial_errors"] = failed["rollback_errors"]
                require(failed["state"] == "rollback_failed"
                        and failed["rollback_errors"] == [{"instance": first.name, "reason": "frozen_file_changed"}]
                        and not failed["instances"][first.name]["restored"]
                        and failed["instances"][second.name]["restored"], "wrong_partial_failure")
                source_guard([second.old])
                partial = {first.name: first.snapshot(True), second.name: second.snapshot(False)}
                self.record["snapshots"]["partial"] = partial
                require(partial[first.name] == running[first.name]
                        and self.ledgers() == self.record["ledger_before_rollback"], "partial_identity")
                for peer in self.peers:
                    tcp_probe(self, peer, "partial")
                    require(peer.snapshot(peer is first) == partial[peer.name], "partial_service_changed")
            finally:
                require(os.path.samestat(st, first.source.lstat()) and digest(first.source) == changed,
                        "drifted_source_replaced")
                source.truncate(len(original))
                source.flush()
            require(os.path.samestat(st, first.source.lstat()), "repair_replaced_source")
        first.backup_check()

    def exercise(self):
        source_guard([])
        if self.release.exists():
            self.record["release_before"] = self.release_identity()
        elif self.name in ("interrupt", "success", "retry_rollback"):
            raise Failure("previous_release_missing")
        self.target = self.aux.Target()
        for peer in self.peers:
            peer.setup()
        before = self.snapshot("before", echo=True)
        template = self.directory / "inspect.json"
        inspected = self.cli("inspect", "inspect", "--output", template)
        rows = [{"source_unit": p.old, "instance": None, "config": None, "environment_file": None}
                for p in self.peers]
        require(inspected["mapping"] == json.loads(template.read_bytes()) == {"schema_version": 1, "instances": rows}
                and inspected["sources"] == [{"source_unit": p.old, "source_config": str(p.source)}
                                             for p in self.peers], "inspect_inventory")
        for entry, peer in zip(rows, self.peers):
            entry.update(instance=peer.name, config=str(peer.config))
        self.base.dump(self.mapping, {"schema_version": 1, "instances": rows})
        if self.name == "preflight":
            self.negatives(rows)
        self.prepare("prepare")
        if self.name == "preflight":
            source = self.peers[1].source
            original = source.read_bytes()
            source.write_bytes(original + b"# changed after prepare\n")
            expected = {"soga.conf": digest(source)}
            try:
                state_value = self.transition("source_drift", "apply", "sources_changed_since_prepare")
                require(state_value["state"] == "prepared" and self.snapshot("source_drift") == before,
                        "drift_changed_source")
            finally:
                self.peers[1].check_inputs(expected)
                source.write_bytes(original)
            for peer in self.peers:
                peer.backup_check()
            require(all(not (UNITS / p.new).exists() and not p.installed.exists()
                        and not p.ledger.exists() for p in self.peers), "drift_installed_target")
            return

        if self.name in ("success", "retry_rollback"):
            self.transition("apply", "apply")
            running = self.snapshot("migrated", migrated=True, echo=True)
            self.record["ledger_before_rollback"] = self.ledgers()
            if self.name == "retry_rollback":
                self.partial_rollback(running)
            else:
                self.transition("repeat_apply", "apply", "apply_requires_prepared_state")
                require(self.snapshot("repeat_apply", migrated=True) == running, "repeat_changed_target")
            restored = self.transition("rollback", "rollback")
        else:
            self.inject = True
            restored = self.transition(self.name, "apply", "apply_failed_rolled_back")
            require("fault" in self.record and "injection_error" not in self.record, "fault_not_observed")
            self.record["failed_apply_reason"] = restored["failure"]
            if self.name == "interrupt":
                require(restored["failure"] == "signal_interrupted", "signal_not_handled")
            else:
                require(self.record["fault"].get("status") == 503
                        and "readiness" not in restored["instances"][self.peers[1].name],
                        "http_fault_not_observed_during_start")
        require(restored["state"] == "rolled_back" and not restored["rollback_errors"], "incomplete_rollback")
        order = [v["instance"] for v in restored["events"] if v["action"] == "restart_original_service"]
        require(order == [p.name for p in reversed(self.peers)], "not_reverse_rollback")
        self.record["restore_order"] = order
        after = self.snapshot("restored", echo=True)
        if self.name == "retry_rollback":
            second = self.peers[1].name
            require(after[second] == self.record["snapshots"]["partial"][second], "retry_restarted_second")
            state_hash = digest(self.tx / "state.json")
            rejected = self.transition("repeat_rollback", "rollback", "rollback_state_invalid")
            require(rejected == restored and digest(self.tx / "state.json") == state_hash
                    and self.snapshot("repeat_rollback") == after, "repeat_changed_restored_state")
        for peer in self.peers:
            peer.backup_check()
            require(restored["instances"][peer.name]["restored"], "missing_restore_record")
            require(after[peer.name]["InvocationID"] != before[peer.name]["InvocationID"], "not_restarted")
            require(peer.installed.is_file() and digest(peer.installed) == digest(peer.config)
                    and digest(UNITS / peer.new) == digest(self.tx / "inputs" / peer.name / "soo.service"),
                    "retained_target_changed")
            peer.check_resources(installed=True)
        self.record["ledger_after_rollback"] = self.ledgers()
        require(self.record["ledger_after_rollback"] == self.record["ledger_before_rollback"], "ledger_replaced")
        self.record["release_after"] = self.release_identity()
        if "release_before" in self.record:
            require(self.record["release_before"] == self.record["release_after"], "release_replaced")

    def cleanup(self):
        def attempt(key, operation):
            try:
                operation()
            except Exception as exc:
                self.record["cleanup_errors"].append({"operation": key, "error": reason(exc)})

        self.inject = False
        for peer in reversed(self.peers):
            attempt(peer.new, lambda: peer.stop_unit(True))
            attempt(peer.old, lambda: peer.stop_unit(False))
            attempt(peer.name + "-panel", peer.close_panel)
        if any(peer.owned for peer in self.peers):
            attempt("reload", lambda: command("systemctl", "daemon-reload"))
        if self.target is not None:
            attempt("target", self.target.close)
            self.record["target_errors"] = len(self.target.errors)
        if self.network is not None:
            attempt("network", self.network.close)
        for child in self.base.CHILDREN:
            if child.poll() is None:
                attempt("client", lambda: self.base.stop(child))
        attempt("sources", lambda: source_guard([]))

    def run(self):
        try:
            self.exercise()
        except Exception as exc:
            self.record["error"] = reason(exc)
        finally:
            self.cleanup()
            ok = ("error" not in self.record and not self.record["cleanup_errors"]
                  and self.record.get("target_errors") == 0 and not STOP.is_set())
            self.record.update(valid=ok, finished_ns=time.monotonic_ns())
            self.base.dump(self.directory / "result.json", self.record)
        require(self.record["valid"], self.name + "_failed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("script", "soo", "soga", "mihomo", "runner", "auxiliary", "directory"):
        parser.add_argument("--" + key, type=Path, required=True)
    args = parser.parse_args()
    require(sys.platform == "linux" and os.geteuid() == 0, "linux_root_required")
    os.umask(0o077)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lambda *_: STOP.set())
    hashes = {}
    for name, path in vars(args).items():
        require(path.is_absolute() and re.fullmatch(r"/[a-zA-Z0-9_./@:+-]+", str(path)) and ".." not in path.parts,
                "absolute_path_required")
        for directory in path.parents:
            st = directory.lstat()
            require(directory.is_dir() and not directory.is_symlink() and st.st_uid == 0
                    and not st.st_mode & 0o022, "trusted_parent_required")
        if name == "directory":
            continue
        require(path.is_file() and not path.is_symlink() and path.stat().st_uid == 0
                and not path.stat().st_mode & 0o022, "trusted_input_required")
        if name in ("soo", "soga", "mihomo"):
            with path.open("rb") as inp:
                require(inp.read(4) == b"\x7fELF" and os.access(path, os.X_OK), "linux_binary_required")
        hashes[name] = digest(path)
    require(args.soga.name == "soga" and len(set(hashes.values())) == len(hashes), "input_identity")
    args.directory.mkdir()
    result = {"schema_version": 1, "input_sha256": hashes, "runner_sha256": digest(Path(__file__)),
              "started_ns": time.monotonic_ns(), "cases": [], "state": "running", "valid": False}
    status = args.directory / "status.json"
    base, aux = load(args.runner), load(args.auxiliary)
    try:
        for name in ("preflight", "cold_failure", "interrupt", "success", "retry_rollback"):
            record = {"name": name, "started_ns": time.monotonic_ns(), "valid": False}
            result["cases"].append(record)
            base.dump(status, result)
            Scenario(args, base, aux, name, record).run()
            if name in ("interrupt", "success", "retry_rollback"):
                require(result["cases"][-2]["release_after"] == record["release_before"],
                        "release_changed_between_runs")
            base.dump(status, result)
        require(all(digest(getattr(args, k)) == v for k, v in hashes.items()), "input_changed")
        result.update(valid=True, state="complete")
    except Exception as exc:
        result.update(error=reason(exc), state="failed")
    result["finished_ns"] = time.monotonic_ns()
    base.dump(status, result)
    print(json.dumps({"state": result["state"], "valid": result["valid"], "cases": len(result["cases"]),
                      "status_sha256": digest(status)}))
    return 0 if result["valid"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(json.dumps({"state": "failed", "valid": False, "error": reason(exc)}))
        sys.exit(1)
