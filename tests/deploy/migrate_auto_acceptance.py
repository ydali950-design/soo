#!/usr/bin/env python3
"""Real systemd, soga, soo and Mihomo acceptance of the packaged auto CLI on a test host."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess
import sys
import time


AUTO = "soo-migrate-auto.py"
RUNS = Path("/var/lib/soo-migrate-auto")
METADATA = ("MEMORY_PRESSURE_WATCH", "MEMORY_PRESSURE_WRITE", "MIGRATION_TEST_MACHINE_METADATA")
DECLARATION_CASES = ("environment_declaration_drift", "environment_declaration_removed")
PREPARE_CASES = ("prepare_only", "deferred_file_features")
NORMAL_CASES = ("normal_defaults_success", "normal_defaults_failure")
NETWORK_CASES = ("network_files_success", "network_files_cold_failure")
FAILURE_CASES = ("cold_failure", "normal_defaults_failure", "network_files_cold_failure")
CASES = ("bad_package", "deferred_file_features", "incompatible_ssr", "cold_failure", "success", "prepare_only",
         "environment_override", "environment_bt", *DECLARATION_CASES, *NORMAL_CASES, *NETWORK_CASES)
DEFERRED_ACTIONS = {"forbidden_bit_torrent": "disable_bt_filter"}
RUNTIME_ACTIONS = {"random_interval_range": "use_fixed_intervals", "log_file_dir": "use_systemd_journal",
                   "vmess_auth_mode": "require_aead_clients",
                   "domain_sniff": "omit_inactive_sniffing"}


def expected_deferred(case, peer=None):
    active = (case.name in ("deferred_file_features", *NORMAL_CASES)
              or (case.name == "environment_bt" and (peer is None or peer.protocol == "ssr")))
    return [{"field": field, "action": DEFERRED_ACTIONS[field]} for field in sorted(DEFERRED_ACTIONS)] if active else []


def expected_runtime(peer=None):
    return [{"field": field, "action": RUNTIME_ACTIONS[field]} for field in sorted(RUNTIME_ACTIONS)
            if peer is None or peer.protocol == "vmess" or field != "vmess_auth_mode"]


def normal_settings(old, expected):
    # Synthetic panel, identity and limits stay local. Only the documented
    # defaults under test are omitted; no production license or credentials.
    for key in ("vmess_auth_mode", "domain_sniff", "random_interval_range", "ssr_cid_limit",
                "redis_ip_limit_enable"):
        old.pop(key, None)
    for key in ("ssr_cid_limit", "redis_ip_limit_enable"):
        expected.pop(key)
    preserved = dict(check_interval="60", submit_interval="60", submit_alive_ip_min_traffic="30", proxy_protocol="true",
                     redis_enable="false", redis_addr="127.0.0.1:6379",
                     redis_db="0", redis_password="", conn_limit_expiry="60")
    old.update(preserved)
    expected.update(preserved)
    expected.update(default_dns="", dns_cache_time="10", dns_strategy="ipv4_first", user_tcp_limit="0",
                    geo_update_enable="false", soo_soga_route_compatibility="true")
    old.update(forbidden_bit_torrent="true", log_file_dir="false",
               default_dns="", dns_cache_time="10", dns_strategy="ipv4_first", db_port="", db_host="",
               db_name="", db_user="", db_password="", cert_mode="", cert_file="", key_file="",
               cert_domain="", cert_key_length="ec-256", dns_provider="", force_close_ssl="false",
               tunnel_proxy_protocol="true", v2ray_reduce_memory="false", vless="false", vless_flow="")
    return old, expected


def trusted(path, *, directory=False):
    if (not path.is_absolute() or ".." in path.parts
            or not re.fullmatch(r"/[a-zA-Z0-9_./@:+-]+", str(path))):
        raise ValueError("path_invalid")
    for p in (*path.parents, path):
        st = p.lstat()
        if p.is_symlink() or st.st_uid != 0 or st.st_mode & 0o022:
            raise ValueError("untrusted_input")
        if p == path and not directory:
            if not p.is_file() or st.st_nlink != 1:
                raise ValueError("file_required")
        elif not p.is_dir():
            raise ValueError("directory_required")


def inputs(h, args):
    files = {k: getattr(args, k) for k in ("harness", "soga", "mihomo", "runner", "auxiliary", "script", "soo")}
    files["network_fixture"] = args.network_fixture
    files.update(auto=args.package / AUTO, manifest=args.package / "manifest.json",
                 checksums=args.package / "SHA256SUMS")
    for path in files.values():
        trusted(path)
    for path in (args.soo, args.soga, args.mihomo):
        with path.open("rb") as stream:
            h.require(stream.read(4) == b"\x7fELF" and os.access(path, os.X_OK), "linux_binary_required")
    h.require(args.soga.name == "soga", "soga_executable_name")
    hashes = {name: h.digest(path) for name, path in files.items()}
    manifest = json.loads(files["manifest"].read_bytes())
    h.require(manifest["schema_version"] == 1 and manifest["name"] == "soo"
              and manifest["target"] == "x86_64-unknown-linux-gnu"
              and manifest["binary_sha256"] == hashes["soo"], "package_identity")
    for name in ("script", "auto", "soo"):
        h.require(manifest["files"][files[name].name] == hashes[name], "package_digest")
    if args.source_license_config is not None:
        core = h.load(args.script)
        record, _ = core.file_record(str(args.source_license_config))
        hashes["source_license_config"] = record["sha256"]
    return hashes


def read_source_license(h, args, hashes):
    if args.source_license_config is None:
        return None
    core = h.load(args.script)
    record, data = core.file_record(str(args.source_license_config))
    h.require(record["sha256"] == hashes["source_license_config"], "source_license_config_changed")
    value = core.flat_config(data).get("soga_key")
    h.require(isinstance(value, str) and bool(value), "source_license_missing")
    return value


def check_license_absent(h, case, data):
    value = case.source_license
    if value is not None:
        encoded = (value.encode(), json.dumps(value, ensure_ascii=True)[1:-1].encode())
        h.require(all(secret not in data for secret in encoded), "source_license_exposed")


def license_safe_json(h, case, path):
    data = path.read_bytes()
    check_license_absent(h, case, data)
    return json.loads(data)


def fixture_environment(case, peer):
    if case.name == "environment_override":
        fixture = {"node_id": "42", "webapi_key": case.base.KEY,
                   "soo_allow_http_loopback": "false",
                   "MEMORY_PRESSURE_WATCH": "/dev/null", "MIGRATION_TEST_MACHINE_METADATA": case.nonce}
        if peer.protocol == "ssr":
            fixture["MEMORY_PRESSURE_WRITE"] = "c29tZSAyMDAwMDAgMjAwMDAwMAA="
        return fixture
    if case.name == "environment_bt" and peer.protocol == "ssr":
        return {"forbidden_bit_torrent": "true", "submit_alive_ip_min_traffic": "30"}
    if case.name == "environment_declaration_drift" and peer.protocol == "ssr":
        return {"node_id": "42"}
    if case.name == "environment_declaration_removed" and peer.protocol == "ssr":
        return {"node_id": "42", "webapi_key": case.base.KEY, "MIGRATION_TEST_MACHINE_METADATA": case.nonce}
    return {}


def change_declaration(h, case):
    # Only this private SSR unit is edited, while its original process remains alive.
    peer = case.peers[1]
    peer.check_inputs()
    current = h.state(peer.old)
    path = h.UNITS / peer.old
    old = b"Environment=node_id=42\n"
    new = b"Environment=node_id=43\n" if case.name == "environment_declaration_drift" else b""
    record = case.record["declaration_change"] = {
        "unit": peer.old, "pid": current["MainPID"], "invocation": current["InvocationID"],
        "unit_before_sha256": peer.owned,
    }
    with path.open("r+b") as handle:
        st = os.fstat(handle.fileno())
        data = handle.read()
        h.require(os.path.samestat(st, path.lstat()) and st.st_nlink == 1
                  and hashlib.sha256(data).hexdigest() == peer.owned
                  and data.count(old) == 1, "unexpected_fixture_unit")
        changed = data.replace(old, new)
        handle.seek(0)
        handle.write(changed)
        handle.truncate()
        handle.flush()
        expected = hashlib.sha256(changed).hexdigest()
        h.require(os.path.samestat(st, path.lstat()) and h.digest(path) == expected, "changed_fixture_unit")
        peer.owned = peer.original["unit"] = expected
        record["unit_after_sha256"] = expected
    h.command("systemctl", "daemon-reload")
    reloaded = h.state(peer.old)
    h.require(all(reloaded[k] == current[k] for k in ("MainPID", "InvocationID"))
              and peer.owns_port(reloaded["MainPID"]), "reload_restarted_source")


def source_environment(h, case, label):
    if case.name not in ("environment_override", "environment_bt", *DECLARATION_CASES):
        return
    evidence = case.record.setdefault("source_environment", {})
    evidence[label] = {}
    for peer in case.peers:
        snapshot = case.record["snapshots"][label][peer.name]
        pid = snapshot["MainPID"]
        h.require(snapshot["Id"] == peer.old and h.state(peer.old)["MainPID"] == pid, "wrong_fixture_pid")
        raw = Path("/proc", pid, "environ").read_bytes()
        entries = raw.split(b"\0")
        fixture = fixture_environment(case, peer)
        for key, value in fixture.items():
            prefix = key.encode() + b"="
            h.require([item for item in entries if item.startswith(prefix)] == [prefix + value.encode()],
                      "missing_fixture_environment")
        if case.name == "environment_override" and peer.protocol == "vmess":
            h.require(not any(item.startswith(b"MEMORY_PRESSURE_WRITE=") for item in entries),
                      "expected_only_pressure_watch")
        properties = h.command("systemctl", "show", peer.old, "--no-pager", "--all",
                               "--property=Environment,NeedDaemonReload")
        props = dict(line.split("=", 1) for line in properties.splitlines() if "=" in line)
        h.require(props["NeedDaemonReload"] == "no", "source_needs_reload")
        if case.name in DECLARATION_CASES and peer.protocol == "ssr":
            declaration = dict(fixture)
            if case.name == "environment_declaration_drift":
                declaration["node_id"] = "43"
            else:
                del declaration["node_id"]
            h.require(sorted(props["Environment"].split()) == sorted(f"{k}={v}" for k, v in declaration.items())
                      and pid == case.record["declaration_change"]["pid"], "missing_declaration_drift")
            case.record["declaration_change"][label] = {"NeedDaemonReload": "no", "mismatch_verified": True}
        fields = dict(line.split("=", 1) for line in peer.source.read_text().splitlines())
        if "webapi_key" in fixture:
            h.require(fields["node_id"] == "43" and fields["webapi_key"] != case.base.KEY,
                      "file_did_not_conflict")
        else:
            h.require(fields["forbidden_bit_torrent"] == "false", "expected_inactive_file_setting")
        for key in ("node_id", "webapi_key", "forbidden_bit_torrent", "submit_alive_ip_min_traffic"):
            if key in fixture:
                fields[key] = fixture[key]
        encoded = (json.dumps(fields, sort_keys=True, indent=2, ensure_ascii=True) + "\n").encode()
        # Keep only digests and the names of our selected synthetic assignments.
        evidence[label][peer.name] = {
            "pid": pid, "verified_names": sorted(fixture), "environment_sha256": hashlib.sha256(raw).hexdigest(),
            "declaration_sha256": hashlib.sha256(props["Environment"].encode()).hexdigest(),
            "effective_config_sha256": hashlib.sha256(encoded).hexdigest(),
        }
        current = h.state(peer.old)
        h.require(current["MainPID"] == pid and current["InvocationID"] == snapshot["InvocationID"],
                  "source_changed_during_environment_check")
        if label != "before":
            before, now = evidence["before"][peer.name], evidence[label][peer.name]
            h.require(before["effective_config_sha256"] == now["effective_config_sha256"],
                      "effective_settings_changed")
            if label == "rejected":
                h.require(now == before, "rejection_changed_environment")


def setup(h, case):
    # Change only the synthetic source before the real service is first started.
    original = h.settings

    def settings(base, protocol, panel):
        old, template = original(base, protocol, panel)
        old["soo_allow_http_loopback"] = "true"
        if protocol == "vmess":
            old["vmess_auth_mode"] = "aead"
            if case.name == "prepare_only":
                del old["ban_private_ip"]
        if case.name in NORMAL_CASES:
            h.require(protocol == "vmess", "normal_defaults_protocol")
            old, template = normal_settings(old, template)
        if case.name == "deferred_file_features":
            old.update(forbidden_bit_torrent="true", submit_alive_ip_min_traffic="30")
        if case.name == "incompatible_ssr" and protocol == "ssr":
            del old["ssr_cid_limit"]
        if case.name == "environment_override" or (case.name == "environment_declaration_removed" and protocol == "ssr"):
            old.update(node_id="43", webapi_key="different-local-fixture")
        if case.source_license is not None:
            old["soga_key"] = case.source_license
            h.require("soga_key" not in template, "source_license_in_target_template")
        return old, template

    h.source_guard([])
    case.target = case.aux.Target()
    if case.name in NETWORK_CASES:
        case.network = case.network_module.Fixture(h, case)
    h.settings = settings
    try:
        for peer in case.peers:
            # No target configuration or mapping is supplied to the package.
            peer.config = peer.directory / "unused-template.conf"
            peer.setup(fixture_environment(case, peer),
                       after_nss_lookup=case.name in ("deferred_file_features", *NORMAL_CASES),
                       default_auxiliary=case.name in NORMAL_CASES, network_fixture=case.network)
            url = f"http://{h.HOST}:{peer.panel.server_port}"
            scope = hashlib.sha256((url + "\n42").encode()).hexdigest()
            peer.name = "node-42-" + scope[:16]
            peer.new = "soo@" + peer.name + ".service"
            peer.installed = Path("/etc/soo") / peer.name / "soo.conf"
            h.require(not os.path.lexists(peer.installed.parent) and not os.path.lexists(h.UNITS / peer.new),
                      "fixture_target_collision")
    finally:
        h.settings = original
    h.require(case.peers[0].name != case.peers[1].name, "duplicate_scope")
    if case.name in DECLARATION_CASES:
        change_declaration(h, case)
    before = case.snapshot("before", echo=True)
    if case.name in NORMAL_CASES:
        defaults = h.default_auxiliary_identity()
        h.require(all(peer.default_auxiliary_records == defaults for peer in case.peers),
                  "default_auxiliary_changed_during_setup")
        h.require(defaults == case.record["default_auxiliary_before"], "default_auxiliary_changed_before_probe")
        case.record["source_argv"] = {}
        for peer in case.peers:
            pid = before[peer.name]["MainPID"]
            argv = Path("/proc", pid, "cmdline").read_bytes().rstrip(b"\0").split(b"\0")
            expected = [str(case.args.soga).encode(), b"-c", str(peer.source).encode()]
            h.require(argv == expected and h.state(peer.old)["MainPID"] == pid, "source_not_only_config_argument")
            case.record["source_argv"][peer.old] = dict(pid=pid, argc=3, only_config=True,
                sha256=hashlib.sha256(b"\0".join(argv) + b"\0").hexdigest())
    source_environment(h, case, "before")
    return before


def check_untouched(h, case, label, before):
    h.require(case.snapshot(label, echo=label == "rejected") == before, "changed_source_service")
    for peer in case.peers:
        peer.check_inputs()
        h.require(not os.path.lexists(peer.installed.parent) and not os.path.lexists(h.UNITS / peer.new)
                  and not os.path.lexists(peer.ledger) and not os.path.lexists(str(peer.ledger) + ".lock"),
                  "unexpected_target")


def bad_package(h, case):
    # Corrupt only the index, in a new private copy. Never modify or execute a changed ELF.
    original = case.args.package
    copy = case.directory / "bad-package"
    for path in original.rglob("*"):
        trusted(path, directory=path.is_dir())
    shutil.copytree(original, copy)
    sums = copy / "SHA256SUMS"
    line = (case.binary_sha + "  soo\n").encode()
    data = sums.read_bytes()
    h.require(data.splitlines(keepends=True).count(line) == 1, "soo_checksum_line")
    sums.write_bytes(data.replace(line, b"0" * 64 + b"  soo\n"))
    h.require(h.digest(copy / "soo") == case.binary_sha, "bad_package_changed_binary")
    case.record["bad_checksums_sha256"] = h.digest(sums)
    return copy


def bind_transaction(h, case, result):
    run, tx = Path(result["run_directory"]), Path(result["transaction"])
    for path, parent in ((run, RUNS), (tx, h.ROOT)):
        h.require(path.parent == parent and re.fullmatch("[0-9a-f]{32}", path.name), "unexpected_directory")
        trusted(path, directory=True)
    plan_path = tx / "plan.json"
    h.require(h.digest(plan_path) == result["plan_sha256"], "wrong_plan_digest")
    plan = license_safe_json(h, case, plan_path)
    h.require(plan["transaction_id"] == tx.name and plan["binary"]["sha256"] == case.binary_sha
              and plan["target_binary"] == str(case.release) and len(plan["instances"]) == 2, "wrong_plan")
    for peer, item in zip(case.peers, plan["instances"]):
        h.require(item["instance"] == peer.name and item["source"]["unit"] == peer.old
                  and item["target_unit"] == peer.new and item["target_config"] == str(peer.installed)
                  and item["ledger"] == str(peer.ledger)
                  and item["source"]["config"]["sha256"] == peer.original["soga.conf"], "unrelated_instance")
    case.tx, case.plan = tx, result["plan_sha256"]
    case.record.update(transaction=str(tx), plan_sha256=case.plan, run_directory=str(run))
    case.args.script = run / "package" / "soo-migrate.py"
    h.require(h.digest(case.args.script) == h.digest(case.args.package / "soo-migrate.py"),
              "frozen_core_changed")
    h.require(plan["binary"]["path"] == str(run / "package" / "soo"), "unexpected_binary_source")
    return run, tx, plan


def transaction(h, case, result):
    run, tx, plan = bind_transaction(h, case, result)
    check_commands(h, case, result)
    rows = [{"source_unit": peer.old, "instance": peer.name,
             "config": str(run / "configs" / (peer.name + ".conf")), "environment_file": None}
            for peer in case.peers]
    mapping = run / "mapping.json"
    h.require(json.loads(mapping.read_bytes()) == {"schema_version": 1, "instances": rows}
              and h.digest(mapping) == plan["mapping"]["sha256"], "generated_mapping_mismatch")
    report = license_safe_json(h, case, run / "conversion.json")
    for path in (tx / "state.json", run / "state.json"):
        check_license_absent(h, case, path.read_bytes())
    if case.name == "environment_override":
        for path in (tx / "plan.json", tx / "state.json", run / "state.json", run / "conversion.json"):
            h.require(case.base.KEY.encode() not in path.read_bytes(), "exposed_fixture_environment")
    h.require(report["schema_version"] == 1 and len(report["instances"]) == 2, "conversion_report")
    h.require(result["deferred_features"] == expected_deferred(case), "public_deferred_features")
    h.require(result["runtime_changes"] == expected_runtime(), "public_runtime_changes")
    receipt = license_safe_json(h, case, run / "state.json")
    h.require(receipt["deferred_features"] == result["deferred_features"]
              and receipt["runtime_changes"] == result["runtime_changes"], "conversion_state_receipt")
    for peer, converted in zip(case.peers, report["instances"]):
        h.require(converted["instance"] == peer.name and converted["source_unit"] == peer.old
                  and converted["redis_isolated_from_soga"] is False, "conversion_identity")
        changes = {row["field"]: row["action"] for row in converted["changes"]}
        if case.source_license is not None:
            h.require(changes.get("soga_key") == "remove_source_license", "source_license_not_removed")
        h.require(all(set(row) == {"field", "action"} for row in converted["changes"]),
                  "conversion_contains_values")
        deferred = expected_deferred(case, peer)
        expected_actions = {row["field"]: row["action"] for row in deferred}
        for field in DEFERRED_ACTIONS:
            h.require(changes[field] == expected_actions.get(field, "remove_explicit_inactive_field"),
                      "deferred_conversion_action")
        threshold_action = ("read_effective_environment_value"
                            if case.name == "environment_bt" and peer.protocol == "ssr" else None)
        h.require(changes.get("submit_alive_ip_min_traffic") == threshold_action,
                  "online_ip_threshold_conversion_action")
        if case.name == "environment_override":
            imported = {key for key, action in changes.items() if action == "read_effective_environment_value"}
            h.require(imported == {"node_id", "webapi_key"}, "unexpected_environment_conversion")
        if case.name == "environment_bt":
            imported = {row["field"] for row in converted["changes"]
                        if row["action"] == "read_effective_environment_value"}
            h.require(imported == ({"forbidden_bit_torrent", "submit_alive_ip_min_traffic"}
                                  if peer.protocol == "ssr" else set()),
                      "unexpected_deferred_environment_conversion")
        h.require(changes["auto_update"] == "remove_explicit_inactive_field"
                  and "geo_update_enable" not in changes, "update_setting")
        runtime = [{"field": row["field"], "action": row["action"]} for row in converted["changes"]
                   if row["field"] in RUNTIME_ACTIONS and row["action"] == RUNTIME_ACTIONS[row["field"]]]
        h.require(sorted(runtime, key=lambda row: row["field"]) == expected_runtime(peer),
                  "runtime_conversion_action")
        if peer.protocol == "vmess" and case.name == "prepare_only":
            h.require(changes["ban_private_ip"] == "preserve_soga_default_false", "default_private_ip")
    case.record["conversion_sha256"] = h.digest(run / "conversion.json")
    case.record["backups"] = {p.name: p.backup_check() for p in case.peers}
    for peer, item in zip(case.peers, plan["instances"]):
        generated = run / "configs" / (peer.name + ".conf")
        peer.bind_prepared(tx, plan)
        h.require(item["input_config"]["path"] == str(generated)
                  and item["input_config"]["sha256"] == h.digest(generated)
                  and item["target_config_sha256"] == h.digest(peer.config),
                  "generated_input_mismatch")
        check_license_absent(h, case, generated.read_bytes())
        # Check the generated values against the independent loopback fixture.
        values = {}
        for line in peer.config.read_text().splitlines():
            if line.strip() and not line.lstrip().startswith("#"):
                key, value = line.split("=", 1)
                h.require(key.strip() not in values, "duplicate_generated_key")
                values[key.strip()] = value.strip()
        h.require("soga_key" not in values, "source_license_in_target")
        h.require(values.get("geo_update_enable") == "false", "geo_update_setting_not_preserved")
        h.require(values.get("soo_soga_route_compatibility") == "true", "route_compatibility_not_preserved")
        if case.network is not None:
            case.network.check_preserved(peer, item, values, generated)
        _, expected = h.settings(case.base, peer.protocol, peer.panel)
        if case.name in NORMAL_CASES:
            _, expected = normal_settings({}, expected)
            h.require(values == expected, "normal_default_generated_values")
            flags = {entry["flag"]: entry for entry in item["source"]["auxiliary_files"]}
            prior = case.record["default_auxiliary_before"]
            h.require(set(flags) == {"-" + flag for flag in h.DEFAULT_AUXILIARY}
                      and all(flags["-" + flag] == {"flag": "-" + flag, "default_path": str(path),
                                                  "file": prior[flag]}
                              for flag, path in h.DEFAULT_AUXILIARY.items()), "default_auxiliary_plan")
            h.require(re.fullmatch("[0-9a-f]{64}", item["source_help_sha256"]), "missing_source_help_confirmation")
        h.require(not set(DEFERRED_ACTIONS).intersection(values), "deferred_field_in_target")
        threshold = ("30" if case.name in ("deferred_file_features", *NORMAL_CASES)
                     or (case.name == "environment_bt" and peer.protocol == "ssr") else "0")
        h.require(values.get("submit_alive_ip_min_traffic") == threshold,
                  "online_ip_threshold_not_preserved")
        nss = case.name in ("deferred_file_features", *NORMAL_CASES)
        h.require(item["source"]["after_nss_lookup"] is nss, "nss_source_marker")
        unit_lines = (tx / "inputs" / peer.name / "soo.service").read_text().splitlines()
        h.require([line for line in unit_lines if line.startswith("After=")]
                  == ["After=network-online.target" + (" nss-lookup.target" if nss else "")]
                  and [line for line in unit_lines if line.startswith("Wants=")] == ["Wants=network-online.target"],
                  "nss_target_ordering")
        if case.name == "environment_override":
            before = case.record["source_environment"]["before"][peer.name]
            source = item["source"]
            h.require(source["process"]["pid"] == int(before["pid"])
                      and source["environment_sha256"] == before["environment_sha256"]
                      and source["properties"]["Environment"] == before["declaration_sha256"]
                      and source["effective_config_sha256"] == before["effective_config_sha256"]
                      and source["node"]["node_id"] == 42, "wrong_environment_snapshot")
            unit_text = (tx / "inputs" / peer.name / "soo.service").read_text()
            h.require(not set(values).intersection(METADATA) and all(key not in unit_text for key in METADATA)
                      and case.base.KEY not in unit_text, "copied_source_environment")
        for key in ("type", "api", "server_type", "node_id", "webapi_url", "webapi_key", "listen",
                    "ban_private_ip", "soo_allow_http_loopback", "check_interval"):
            h.require(values.get(key) == expected[key], "generated_value_changed")
        defaults = {"submit_interval": "60", "tcp_timeout": "120", "udp_timeout": "2",
                    "proxy_protocol": "false", "udp_proxy_protocol": "false", "force_proxy_protocol": "false",
                    "redis_ip_limit_enable": "false", "redis_speed_limit_enable": "false",
                    "redis_tcp_limit_enable": "false"}
        if case.name in NORMAL_CASES:
            del defaults["redis_ip_limit_enable"]
        h.require(all(values.get(key, default) == expected[key] for key, default in defaults.items()),
                  "generated_defaults_changed")
        if peer.protocol == "ssr":
            h.require(values.get("ssr_cid_limit") == "false", "generated_cid_limit")
    state = license_safe_json(h, case, tx / "state.json")
    if case.name in NORMAL_CASES:
        h.require(len({item["source_help_sha256"] for item in plan["instances"]}) == 1
                  and [event["instance"] for event in state["events"] if event["action"] == "check_source_defaults"]
                  == [case.peers[0].name], "source_help_not_bound_to_binary")
    case.base.dump(case.directory / "initial-state.json", state)
    return state


def invoke(h, case, label, *params, package=None, core=None):
    package = package or case.args.package
    h.require(not h.STOP.is_set(), "interrupted")
    if not core and params[0] == "--package":
        migrated = case.name == "success" and label == "repeat"
        h.source_guard([] if migrated else [peer.old for peer in case.peers])
    argv = core_args(case, core) if core else [sys.executable, "-I", "-B", str(package / AUTO), *map(str, params)]
    entry = {"case": label, "argv": argv, "started_ns": time.monotonic_ns(), "valid": False}
    case.record["commands"].append(entry)
    save = case.directory / "attempt.json"
    case.base.dump(save, case.record)
    with subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE) as proc:
        try:
            out, err = proc.communicate(timeout=900)
        except subprocess.TimeoutExpired:
            entry["timeout"] = True
            if core:
                proc.terminate()  # The original core handles SIGTERM and can roll back.
            else:
                proc.kill()  # The detached controller is independent of its observer.
            out, err = proc.communicate(timeout=360)
    entry.update(exit=proc.returncode, finished_ns=time.monotonic_ns())
    # Reject before saving raw CLI streams so a leaked real license never
    # enters the fixture's command evidence or public state.
    check_license_absent(h, case, out)
    check_license_absent(h, case, err)
    for stream, data in (("stdout", out), ("stderr", err)):
        path = case.directory / f"cli-{label}.{stream}"
        with path.open("xb") as saved:
            saved.write(data)
        entry[stream + "_sha256"] = h.digest(path)
    case.base.dump(save, case.record)
    h.require(not entry.get("timeout"), "command_timeout")
    h.require(len(out.splitlines()) == 1 and case.base.KEY.encode() not in out + err,
              "unsafe_or_malformed_output")
    result = json.loads(out)
    entry.update(state=result["state"], reason=result.get("reason"))
    case.base.dump(save, case.record)
    h.require(result["schema_version"] == 1, "unexpected_cli_schema")
    if not core:
        deferred = result["deferred_features"]
        h.require(isinstance(deferred, list)
                  and all(isinstance(row, dict) and set(row) == {"field", "action"}
                          and row["field"] in DEFERRED_ACTIONS
                          and row["action"] == DEFERRED_ACTIONS[row["field"]] for row in deferred)
                  and [row["field"] for row in deferred] == sorted({row["field"] for row in deferred}),
                  "unsafe_or_duplicate_deferred_features")
        runtime = result["runtime_changes"]
        h.require(isinstance(runtime, list)
                  and all(isinstance(row, dict) and set(row) == {"field", "action"}
                          and row["field"] in RUNTIME_ACTIONS
                          and row["action"] == RUNTIME_ACTIONS[row["field"]] for row in runtime)
                  and [row["field"] for row in runtime] == sorted({row["field"] for row in runtime}),
                  "unsafe_or_duplicate_runtime_changes")
    if not core and params[0] == "--package" and result["run_directory"] is not None:
        controller_evidence(h, case, result, "prepare_only" if "--prepare-only" in params else "apply")
    return result


def expect(h, case, result, code, state, reason=None):
    entry = case.record["commands"][-1]
    h.require(entry["exit"] == code and result["state"] == state and result.get("reason") == reason,
              "unexpected_" + entry["case"])
    entry["valid"] = True
    case.base.dump(case.directory / "attempt.json", case.record)


def core_args(case, action):
    return [str(Path(sys.executable).resolve()), "-I", "-B", str(case.args.script), action,
            "--transaction", str(case.tx), "--plan-sha256", case.plan]


def check_commands(h, case, result):
    for action, state in (("apply", "prepared"), ("rollback", "applied")):
        expected = " ".join(core_args(case, action)) if result["state"] == state else None
        h.require(result[action + "_command"] == expected, "unexpected_core_command")


def core_transition(h, case, action, expected):
    result = invoke(h, case, "core_" + action, core=action)
    expect(h, case, result, 0, expected)
    h.require(result["action"] == action and result["transaction"] == str(case.tx)
              and result["plan_sha256"] == case.plan == h.digest(case.tx / "plan.json"), "wrong_core_transition")
    state = license_safe_json(h, case, case.tx / "state.json")
    h.require(state["state"] == expected, "unexpected_core_state")
    case.base.dump(case.directory / ("core-" + action + "-state.json"), state)
    return state


def controller_state(h, unit):
    names = ("Id", "LoadState", "ActiveState", "SubState", "Result", "MainPID", "ControlGroup", "ExecMainStatus")
    proc = subprocess.run(["systemctl", "show", "--all", "--property=" + ",".join(names), unit],
                          stdin=subprocess.DEVNULL, capture_output=True, timeout=20)
    props = dict(line.split("=", 1) for line in proc.stdout.decode().splitlines() if "=" in line)
    h.require(props.get("Id") == unit and set(names) <= props.keys()
              and (proc.returncode == 0 or props["LoadState"] == "not-found"), "controller_query_failed")
    group = props["ControlGroup"]
    props["remaining_pids"] = []
    if group:
        h.require(group.startswith("/") and ".." not in Path(group).parts, "unexpected_controller_group")
        directory = Path("/sys/fs/cgroup") / group.lstrip("/")
        for path in directory.rglob("cgroup.procs"):
            try:
                props["remaining_pids"].extend(path.read_text().split())
            except FileNotFoundError:
                continue
    return props


def controller_evidence(h, case, result, mode):
    run = Path(result["run_directory"])
    unit = result["controller"]
    h.require(run.parent == RUNS and re.fullmatch("[0-9a-f]{32}", run.name)
              and unit == "soo-migrate-auto-" + run.name + ".service"
              and run not in case.prior_runs and unit not in case.record["controllers"], "controller_identity")
    trusted(run, directory=True)
    request = license_safe_json(h, case, run / "request.json")
    h.require(request["schema_version"] == 1 and request["run_directory"] == str(run)
              and request["mode"] == mode and request["controller"] == unit
              and request["manifest_sha256"] == h.digest(case.args.package / "manifest.json"),
              "wrong_controller_request")
    record = case.record["controllers"][unit] = {"request": request}
    state = license_safe_json(h, case, run / "state.json")
    props = controller_state(h, unit)
    record.update(properties=props, receipt=state)
    h.require(result["terminal"] is True and state["controller_completed"] is True
              and all(result[key] == state[key] for key in
                      ("run_directory", "transaction", "plan_sha256", "controller", "state", "reason")),
              "controller_receipt_mismatch")
    for name in ("soo", "soo-migrate.py", AUTO, "manifest.json", "SHA256SUMS"):
        h.require(h.digest(run / "package" / name) == h.digest(case.args.package / name), "frozen_package_mismatch")
    code = case.record["commands"][-1]["exit"]
    h.require(props["MainPID"] == "0" and not props["remaining_pids"]
              and props["LoadState"] == "loaded" and props["ExecMainStatus"] == str(code)
              and (props["ActiveState"], props["SubState"], props["Result"])
              == (("failed", "failed", "exit-code") if code else ("active", "exited", "success")),
              "controller_exit_mismatch")
    check_public_status(h, result, props)


def check_public_status(h, result, props):
    h.require(result["terminal"] is True and result["acceptance"] == "listener_and_panel_sync_only"
              and result["controller_active_state"] == props["ActiveState"]
              and result["controller_sub_state"] == props["SubState"]
              and result["controller_result"] == props["Result"]
              and result["controller_exit_status"] == props["ExecMainStatus"], "status_properties_mismatch")


def status(h, case, label, result, expected):
    current = invoke(h, case, label, "--status", result["run_directory"])
    expect(h, case, current, 0, expected, result["reason"])
    h.require(all(current[key] == result[key] for key in ("run_directory", "transaction", "plan_sha256", "controller")),
              "status_identity_mismatch")
    h.require(current["deferred_features"] == result["deferred_features"], "status_deferred_features_changed")
    h.require(current["runtime_changes"] == result["runtime_changes"], "status_runtime_changes_changed")
    check_public_status(h, current, case.record["controllers"][result["controller"]]["properties"])
    check_commands(h, case, current)


def final_checks(h, case, before, state):
    h.require(state["state"] == "rolled_back" and not state["rollback_errors"], "incomplete_rollback")
    order = [event["instance"] for event in state["events"] if event["action"] == "restart_original_service"]
    case.record["restore_order"] = order
    h.require(order == [p.name for p in reversed(case.peers)], "restore_order")
    restored = case.snapshot("restored", echo=True)
    source_environment(h, case, "restored")
    for peer in case.peers:
        h.require(restored[peer.name]["InvocationID"] != before[peer.name]["InvocationID"]
                  and state["instances"][peer.name]["restored"], "restore_identity")
        peer.backup_check()
        check_license_absent(h, case, peer.installed.read_bytes())
        h.require(h.digest(peer.installed) == h.digest(peer.config)
                  and h.digest(h.UNITS / peer.new) == h.digest(case.tx / "inputs" / peer.name / "soo.service"),
                  "retained_install_changed")
        peer.check_resources(installed=True)
    case.record["ledger_after_rollback"] = case.ledgers()
    h.require(case.record["ledger_before_rollback"] == case.record["ledger_after_rollback"], "ledger_replaced")
    case.record["release_after"] = case.release_identity()
    if "release_before" in case.record:
        h.require(case.record["release_before"] == case.record["release_after"], "release_replaced")


def unchanged_on_repeat(h, case, expected, snapshot, *, migrated=False):
    state = case.tx / "state.json"
    prior = h.digest(state)
    result = invoke(h, case, "repeat", "--package", case.args.package)
    expect(h, case, result, 1, "failed", expected)
    h.require(result["transaction"] is None and result["plan_sha256"] is None, "repeat_started_core")
    if expected == "unfinished_run_requires_attention":
        h.require(result["run_directory"] is None and result["controller"] is None, "repeat_started_controller")
    else:
        status(h, case, "repeat_status", result, "failed")
    h.require(h.digest(state) == prior and h.digest(case.tx / "plan.json") == case.plan,
              "previous_transaction_advanced")
    h.require(case.snapshot("repeated", migrated=migrated) == snapshot, "repeat_changed_service")
    for peer in case.peers:
        peer.backup_check()


def exercise(h, case, before):
    rejects = {"bad_package": "package_checksums_mismatch",
               "environment_declaration_drift": "source_environment_declaration_mismatch",
               "environment_declaration_removed": "source_environment_declaration_mismatch",
               "incompatible_ssr": "ssr_cid_limit_explicit_false_required"}
    package = bad_package(h, case) if case.name == "bad_package" else case.args.package
    case.inject = case.name in FAILURE_CASES
    extra = ["--prepare-only"] if case.name in PREPARE_CASES else []
    result = invoke(h, case, "auto", "--package", package, *extra, package=package)
    if case.name in rejects:
        expect(h, case, result, 1, "failed", rejects[case.name])
        h.require(result["transaction"] is None and result["plan_sha256"] is None, "rejection_started_core")
        if case.name == "bad_package":
            h.require(result["run_directory"] is None and result["controller"] is None, "bad_package_submitted")
        else:
            status(h, case, "rejection_status", result, "failed")
        check_untouched(h, case, "rejected", before)
        source_environment(h, case, "rejected")
        return

    if case.name in FAILURE_CASES:
        expect(h, case, result, 1, "rolled_back", "apply_failed_rolled_back")
    elif case.name in PREPARE_CASES:
        expect(h, case, result, 0, "prepared")
    else:
        expect(h, case, result, 0, "applied")

    state = transaction(h, case, result)
    if case.name in FAILURE_CASES:
        status(h, case, "cold_status", result, "rolled_back")
        h.require(case.record.get("fault", {}).get("status") == 503 and "injection_error" not in case.record,
                  "cold_fault_missing")
        first, second = case.peers
        h.require(state["instances"][first.name]["readiness"]["invocation_id"]
                  == case.record["fault"]["first_ready"]["InvocationID"]
                  and "readiness" not in state["instances"][second.name], "fault_phase")
        case.record["failed_apply_reason"] = state["failure"]
        h.require(bool(state["failure"]), "cold_failure_reason_missing")
        final_checks(h, case, before, state)
        unchanged_on_repeat(h, case, "ledger_already_exists", case.record["snapshots"]["restored"])
        return

    if case.name in PREPARE_CASES:
        status(h, case, "prepared_status", result, "prepared")
        h.require(state["state"] == "prepared" and all(not row["source_touched"] and not row["target_touched"]
                  for row in state["instances"].values()), "prepared_touched_source")
        check_untouched(h, case, "prepared", before)
        unchanged_on_repeat(h, case, "unfinished_run_requires_attention", before)
        check_untouched(h, case, "blocked", before)
        state = core_transition(h, case, "apply", "applied")
    h.require(state["state"] == "applied", "not_applied")
    status(h, case, "applied_status", result, "applied")
    running = case.snapshot("migrated", migrated=True, echo=True)
    for peer in case.peers:
        h.require(state["instances"][peer.name]["readiness"]["invocation_id"] == running[peer.name]["InvocationID"],
                  "readiness_identity_mismatch")
    case.record["ledger_before_rollback"] = case.ledgers()
    if case.name == "success":
        unchanged_on_repeat(h, case, "no_running_soga", running, migrated=True)
    restored = core_transition(h, case, "rollback", "rolled_back")
    status(h, case, "restored_status", result, "rolled_back")
    final_checks(h, case, before, restored)


def wait_for_controllers(h, case):
    # An observer can time out or emit malformed output while its detached
    # controller still owns both fixture services. Do not race its rollback.
    runs = (set(RUNS.iterdir()) if RUNS.exists() else set()) - case.prior_runs
    for run in sorted(runs):
        h.require(re.fullmatch("[0-9a-f]{32}", run.name), "unknown_run_directory")
        unit = "soo-migrate-auto-" + run.name + ".service"
        deadline = time.monotonic() + 360
        while True:
            props = controller_state(h, unit)
            receipt = run / "state.json"
            if (props["MainPID"] == "0" and not props["remaining_pids"]
                    and props["ActiveState"] in ("inactive", "failed", "active")
                    and props["SubState"] in ("dead", "failed", "exited")
                    and receipt.is_file() and json.loads(receipt.read_bytes())["controller_completed"] is True):
                break
            h.require(time.monotonic() < deadline, "controller_not_quiescent")
            time.sleep(.5)
        state = json.loads(receipt.read_bytes())
        if not case.tx and state["transaction"] and state["plan_sha256"]:
            h.require(state["controller"] == unit and state["run_directory"] == str(run), "cleanup_receipt")
            bind_transaction(h, case, state)
        if unit not in case.record["controllers"]:
            # A detached unit without a confirmed CLI identity is observation-only.
            case.record["cleanup_errors"].append({"operation": unit, "error": "unconfirmed_controller_identity"})


def release_controller(h, unit, record):
    path = Path(record["request"]["run_directory"]) / "request.json"
    h.require(json.loads(path.read_bytes()) == record["request"], "controller_request_changed")
    current = controller_state(h, unit)
    h.require(current["MainPID"] == "0" and not current["remaining_pids"], "controller_still_running")
    if current["ActiveState"] == "active" and current["SubState"] == "exited":
        h.command("systemctl", "stop", unit)
    elif current["ActiveState"] == "failed":
        h.command("systemctl", "reset-failed", unit)
    record["after_cleanup"] = after = controller_state(h, unit)
    h.require(after["MainPID"] == "0" and after["ActiveState"] == "inactive" and not after["remaining_pids"],
              "controller_not_released")


def trial_type(h, source_license, network_module):
    class Trial(h.Scenario):
        def __init__(self, *args):
            super().__init__(*args)
            self.source_license = source_license
            self.network_module = network_module
            if self.name in NORMAL_CASES:
                self.peers[1].protocol = "vmess"

        def exercise(self):
            self.record["controllers"] = {}
            self.prior_runs = set(RUNS.iterdir()) if RUNS.exists() else set()
            if self.release.exists():
                self.record["release_before"] = self.release_identity()
            if self.name in NORMAL_CASES:
                self.record["default_auxiliary_before"] = h.default_auxiliary_identity()
            before = setup(h, self)
            exercise(h, self, before)

        def check_defaults(self):
            if self.name in NORMAL_CASES and "default_auxiliary_before" in self.record:
                try:
                    self.record["default_auxiliary_after"] = h.default_auxiliary_identity()
                    h.require(self.record["default_auxiliary_after"] == self.record["default_auxiliary_before"],
                              "default_auxiliary_modified")
                except Exception as exc:
                    self.record["cleanup_errors"].append({"operation": "default_auxiliary", "error": h.reason(exc)})

        def cleanup(self):
            try:
                wait_for_controllers(h, self)
            except Exception as exc:
                self.record["cleanup_errors"].append({"operation": "defer_units", "error": h.reason(exc)})
                # Leave unit ownership to the outer supervisor. Only stop the
                # runner's own HTTP and echo threads so it can report failure.
                resources = [p.close_panel for p in self.peers]
                if self.target:
                    resources.append(self.target.close)
                if self.network is not None:
                    resources.append(self.network.close)
                for resource in resources:
                    try:
                        resource()
                    except Exception as close_error:
                        self.record["cleanup_errors"].append({"operation": "fixture", "error": h.reason(close_error)})
                self.check_defaults()
                return
            for unit, record in self.record["controllers"].items():
                try:
                    release_controller(h, unit, record)
                except Exception as exc:
                    self.record["cleanup_errors"].append({"operation": unit, "error": h.reason(exc)})
            super().cleanup()
            self.check_defaults()

        def fault(self, handler):
            # At this instant the CLI is still waiting for the controller. The prepared
            # config must be the frozen input, including rewritten resource paths.
            if self.inject and (h.UNITS / self.peers[1].new).exists():
                first = self.peers[0]
                paths = [r / "configs" / (first.name + ".conf") for r in RUNS.iterdir()
                         if r not in self.prior_runs and re.fullmatch("[0-9a-f]{32}", r.name)]
                matches = [p for p in paths if p.is_file()]
                if len(matches) != 1:
                    self.record["injection_error"] = "generated_config_not_unique"
                    self.inject = False
                    return False
                try:
                    run = matches[0].parent.parent
                    receipt = license_safe_json(h, self, run / "state.json")
                    h.require(receipt["run_directory"] == str(run) and receipt["state"] == "applying",
                              "fault_run_identity")
                    _, tx, plan = bind_transaction(h, self, receipt)
                    h.require(plan["instances"][0]["input_config"]["path"] == str(matches[0])
                              and plan["instances"][0]["input_config"]["sha256"] == h.digest(matches[0]),
                              "fault_input_identity")
                    for peer in self.peers:
                        peer.bind_prepared(tx, plan)
                except Exception as exc:
                    self.record["injection_error"] = h.reason(exc)
                    self.inject = False
                    return False
            return super().fault(handler)

    return Trial


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("package", "harness", "soga", "mihomo", "runner", "auxiliary", "directory"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument("--cases", nargs="+", choices=CASES, action="append",
                        help="Run only these cases in the given order; default: all 14 cases.")
    parser.add_argument("--source-license-config", type=Path,
                        help="Trusted existing test-host config supplying only soga_key to synthetic sources.")
    args = parser.parse_args()
    args.cases = list(CASES) if args.cases is None else [name for group in args.cases for name in group]
    if len(args.cases) != len(set(args.cases)):
        parser.error("--cases must not contain duplicate case names")
    if sys.platform != "linux" or os.geteuid() != 0 or sys.version_info < (3, 9) or sys.flags.optimize:
        raise RuntimeError("unsupported_runtime")
    os.umask(0o077)
    trusted(args.harness)
    spec = importlib.util.spec_from_file_location("migration_fixture", args.harness)
    h = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(h)
    for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, lambda *_: h.STOP.set())
    args.script, args.soo = args.package / "soo-migrate.py", args.package / "soo"
    args.network_fixture = Path(__file__).resolve().with_name("support_network_migration.py")
    trusted(args.directory.parent, directory=True)
    h.require(args.directory.name not in ("", ".", "..") and args.package not in args.directory.parents
              and re.fullmatch(r"[a-zA-Z0-9_.+-]+", args.directory.name), "bad_destination")
    hashes = inputs(h, args)
    source_license = read_source_license(h, args, hashes)
    args.directory.mkdir()
    base, aux = h.load(args.runner), h.load(args.auxiliary)
    network_module = h.load(args.network_fixture)
    result = dict(schema_version=1, state="running", valid=False, started_ns=time.monotonic_ns(),
                  input_sha256=hashes, runner_sha256=h.digest(Path(__file__)), selected_cases=args.cases, cases=[])
    status = args.directory / "status.json"
    trial = trial_type(h, source_license, network_module)
    try:
        for name in args.cases:
            h.require(not h.STOP.is_set(), "interrupted")
            record = dict(name=name, valid=False, started_ns=time.monotonic_ns())
            result["cases"].append(record)
            base.dump(status, result)
            trial(argparse.Namespace(**vars(args)), base, aux, name, record).run()
            if len(result["cases"]) > 1 and "release_after" in result["cases"][-2]:
                h.require(result["cases"][-2]["release_after"] == record.get("release_before"),
                          "release_changed_between_runs")
            base.dump(status, result)
        h.require(hashes == inputs(h, args), "inputs_changed")
        result.update(state="complete", valid=True)
    except Exception as error:
        result.update(state="failed", error=h.reason(error))
    result.update(finished_ns=time.monotonic_ns())
    base.dump(status, result)
    print(json.dumps(dict(state=result["state"], valid=result["valid"],
                          cases=len(result["cases"]), selected_cases=args.cases, status_sha256=h.digest(status))))
    return 0 if result["valid"] else 1


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as exc:
        print(json.dumps(dict(state="failed", valid=False, error=type(exc).__name__)))
        sys.exit(1)
