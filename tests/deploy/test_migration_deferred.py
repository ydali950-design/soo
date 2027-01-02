#!/usr/bin/env python3
"""Linux-only checks of migration thresholds, deferred features and NSS ordering."""

import argparse
from contextlib import contextmanager
import hashlib
import importlib.util
import ipaddress
import json
import os
from pathlib import Path
import select
import stat
import subprocess
import sys
import tempfile


ACTIONS = {
    "forbidden_bit_torrent": "disable_bt_filter",
}
ALIVE_IP_VALID_VALUES = ("0", "0000", "0001", "2147483648", "18014398509481983",
                       "00018014398509481983", "0" * 6000, "0" * 6000 + "1")
ALIVE_IP_INVALID_VALUES = ("", "-1", "+1", "1.0", "1e3", "\u0661", "\uff11",
                         "18014398509481984", "00018014398509481984",
                         "18446744073709551615", "18446744073709551616", "9" * 6000)
RUNTIME_ACTIONS = {
    "random_interval_range": "use_fixed_intervals",
    "log_file_dir": "use_systemd_journal",
    "vmess_auth_mode": "require_aead_clients",
    "domain_sniff": "omit_inactive_sniffing",
}
INACTIVE = "remove_explicit_inactive_field"
SECRET = "migration-local-secret-sentinel"


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def load(path, name):
    require(path.is_absolute() and path.resolve(strict=True) == path, "absolute_module_required")
    for item in (path, *path.parents):
        info = item.lstat()
        require(info.st_uid == 0 and not info.st_mode & 0o022, "untrusted_module")
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 if item == path
                else stat.S_ISDIR(info.st_mode), "module_file_required")
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def rejects(module, reason, call, *args):
    error_type = module.AutoError if hasattr(module, "AutoError") else module.MigrationError
    try:
        call(*args)
    except error_type as error:
        require(error.args == (reason,), "unexpected_rejection")
        require(SECRET not in str(error) and SECRET not in json.dumps(getattr(error, "diagnostic", {})),
                "sensitive_rejection")
        return error
    raise RuntimeError("missing_rejection")


def fields(protocol="v2ray"):
    value = dict(type="sspanel-uim", api="webapi", server_type=protocol, node_id="42",
                 webapi_url="http://127.0.0.1:18080", webapi_key=SECRET, listen="127.0.0.1",
                 random_interval_range="0", log_file_dir="false", domain_sniff="",
                 ban_private_ip="false", redis_ip_limit_enable="true",
                 redis_ip_limit_addr="127.0.0.1:16379", redis_ip_limit_db="0",
                 redis_ip_limit_password="", redis_ip_limit_tls="false",
                 soo_redis_namespace="migration-test-only", proxy_protocol="true",
                 udp_proxy_protocol="false", force_proxy_protocol="false")
    value.update({"vmess_auth_mode": "aead"} if protocol == "v2ray" else {"ssr_cid_limit": "false"})
    return value


def action_for(changes, field):
    rows = [row for row in changes if row["field"] == field
            and row["action"] != "read_effective_environment_value"]
    require(len(rows) == 1 and set(rows[0]) == {"field", "action"}, "field_action_not_unique")
    return rows[0]["action"]


def strip_checks(auto, checks):
    for protocol in ("v2ray", "ssr"):
        original = fields(protocol)
        for field, values in (
                ("forbidden_bit_torrent", (("false", INACTIVE), ("true", ACTIONS["forbidden_bit_torrent"]))),):
            for index, (value, expected) in enumerate(values):
                current = dict(original, **{field: value})
                changes = []
                auto.strip_legacy_fields(current, changes, protocol)
                require(field not in current and action_for(changes, field) == expected, "wrong_deferred_action")
                for key in ("node_id", "webapi_url", "webapi_key", "listen", "redis_ip_limit_enable",
                            "redis_ip_limit_addr", "soo_redis_namespace", "proxy_protocol", "force_proxy_protocol"):
                    require(current[key] == original[key], "unrelated_setting_changed")
                require(SECRET not in json.dumps(changes), "sensitive_conversion")
                checks.append(f"strip_{protocol}_{field}_{index}")
        for index, value in enumerate(ALIVE_IP_VALID_VALUES):
            current = dict(original, submit_alive_ip_min_traffic=value)
            changes = []
            auto.strip_legacy_fields(current, changes, protocol)
            require(current["submit_alive_ip_min_traffic"] == value
                    and not any(row["field"] == "submit_alive_ip_min_traffic" for row in changes),
                    "online_ip_threshold_not_preserved")
            require(auto.deferred_features([{"changes": changes}]) == [], "online_ip_threshold_deferred")
            checks.append(f"strip_{protocol}_submit_alive_ip_min_traffic_{index}")
        for field, values in (
                ("forbidden_bit_torrent", ("", "TRUE", "False", "1", "0", " true", "false ")),
                ("submit_alive_ip_min_traffic", (*ALIVE_IP_INVALID_VALUES, " 1", "1 ", "1\n"))):
            for index, value in enumerate(values):
                error = rejects(auto, field + "_unsupported", auto.strip_legacy_fields,
                                dict(original, **{field: value}), [], protocol)
                require(getattr(error, "diagnostic", {}).get("field") == field, "wrong_rejection_field")
                checks.append(f"invalid_{protocol}_{field}_{index}")


def runtime_report(protocol):
    return [{"field": key, "action": RUNTIME_ACTIONS[key]} for key in sorted(RUNTIME_ACTIONS)
            if protocol == "v2ray" or key != "vmess_auth_mode"]


def runtime_strip_checks(auto, checks):
    permitted = {
        "random_interval_range": (None, "0", "10"),
        "log_file_dir": (None, "", "false", "/etc/soga/"),
        "vmess_auth_mode": (None, "auto", "aead"),
        "domain_sniff": (None, "", "tls,http,quic"),
    }
    rejected = (
        ("random_interval_range", "11", "random_interval_range_unsupported"),
        ("log_file_dir", "/migration-custom-log/", "log_file_dir_unsupported"),
        ("dns_cache_time", "525601", "source_network_field_invalid"),
        ("vmess_auth_mode", "md5", "vmess_auth_mode_explicit_aead_required"),
        ("domain_sniff", "http", "domain_sniff_unsupported"),
        ("dns_strategy", "invalid", "source_network_field_invalid"),
        ("sniff_redirect", "true", "enabled_legacy_feature_unsupported"),
        ("detect_packet", "true", "enabled_legacy_feature_unsupported"),
        ("access_log_enable", "true", "enabled_legacy_feature_unsupported"),
        ("tunnel_enable", "true", "enabled_legacy_feature_unsupported"),
        ("tunnel_proxy_protocol", "TRUE", "source_config_field_unsupported"),
    )
    for protocol in ("v2ray", "ssr"):
        for field, values in permitted.items():
            if field == "vmess_auth_mode" and protocol != "v2ray":
                continue
            for index, value in enumerate(values):
                current, changes = fields(protocol), []
                current.pop(field, None)
                if value is not None:
                    current[field] = value
                auto.strip_legacy_fields(current, changes, protocol)
                require(field not in current and action_for(changes, field) == RUNTIME_ACTIONS[field],
                        "wrong_runtime_adaptation")
                require(auto.runtime_changes([{"changes": changes}]) == runtime_report(protocol),
                        "missing_runtime_adaptation")
                require(auto.deferred_features([{"changes": changes}]) == [], "runtime_reported_as_deferred")
                checks.append(f"runtime_{protocol}_{field}_{index}")
        for index, (field, value, reason) in enumerate(rejected):
            if field == "vmess_auth_mode" and protocol != "v2ray":
                continue
            current = dict(fields(protocol), domain_sniff="tls,http,quic")
            current[field] = value
            error = rejects(auto, reason, auto.strip_legacy_fields, current, [], protocol)
            require(error.diagnostic["field"] == field, "wrong_runtime_blocker")
            checks.append(f"runtime_reject_{protocol}_{index}")
        for value in ("true", "false"):
            current, changes = dict(fields(protocol), tunnel_proxy_protocol=value, tunnel_enable="false"), []
            auto.strip_legacy_fields(current, changes, protocol)
            require("tunnel_proxy_protocol" not in current and "tunnel_enable" not in current
                    and action_for(changes, "tunnel_proxy_protocol") == INACTIVE
                    and action_for(changes, "tunnel_enable") == INACTIVE
                    and current["udp_proxy_protocol"] == "false" and current["proxy_protocol"] == "true",
                    "inactive_tunnel_changed_proxy")
            checks.append(f"runtime_tunnel_{protocol}_{value}")


@contextmanager
def source_fixture(core, directory, original, environment):
    config = directory / "soga.conf"
    config.write_bytes(("".join(key + "=" + value + "\n" for key, value in original.items())).encode())
    record, data = core.file_record(str(config))
    prior = digest(config)
    child = subprocess.Popen([sys.executable, "-I", "-B", "-c",
                              "import os; os.write(1, b'R'); os.read(0, 1)"],
                             env=environment, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                             stderr=subprocess.DEVNULL)
    try:
        require(select.select([child.stdout], [], [], 5)[0] and child.stdout.read(1) == b"R",
                "holder_not_ready")
        raw = Path("/proc", str(child.pid), "environ").read_bytes()
        effective = core.effective_source_config(data, raw)
        packed = ipaddress.ip_address("127.0.0.1").packed
        if sys.byteorder == "little":
            packed = packed[::-1]
        source = dict(unit="soga@migration-test.service", config=record, process=core.proc_identity(child.pid),
                      environment_sha256=hashlib.sha256(raw).hexdigest(),
                      effective_config_sha256=hashlib.sha256(core.encoded(effective)).hexdigest(),
                      node=core.node_identity(effective),
                      listeners=[dict(transport="tcp", family=4, address_hex=packed.hex().upper(), port=18081)],
                      auxiliary_files=[dict(flag=flag) for flag in ("-b", "-w", "-r", "-d")])
        yield source
        require(digest(config) == prior and core.file_record(str(config))[0] == record,
                "original_configuration_changed")
        require(child.poll() is None, "holder_ended_early")
    finally:
        child.stdin.close()
        try:
            child.wait(timeout=5)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait(timeout=5)
        child.stdout.close()
        require(child.returncode == 0, "holder_exit_failed")


def conversion_checks(core, auto, directory, checks):
    cases = (
        ("file_active", {"forbidden_bit_torrent": "true", "submit_alive_ip_min_traffic": "30"}, {}, set(ACTIONS)),
        ("effective_active", {"forbidden_bit_torrent": "false", "submit_alive_ip_min_traffic": "0"},
         {"forbidden_bit_torrent": "true", "submit_alive_ip_min_traffic": "30"}, set(ACTIONS)),
        ("file_active_effective_inactive", {"forbidden_bit_torrent": "true", "submit_alive_ip_min_traffic": "30"},
         {"forbidden_bit_torrent": "false", "submit_alive_ip_min_traffic": "000"}, set(ACTIONS)),
        ("environment_only", {}, {"forbidden_bit_torrent": "true", "submit_alive_ip_min_traffic": "1"}, set(ACTIONS)),
        ("inactive", {"forbidden_bit_torrent": "false", "submit_alive_ip_min_traffic": "000"}, {}, set()),
        ("missing", {}, {}, set()),
    )
    all_reports = []
    for protocol in ("v2ray", "ssr"):
        for name, initial, environment, expected_fields in cases:
            with source_fixture(core, directory, dict(fields(protocol), **initial), environment) as source:
                data, changes, redis_enabled = auto.convert_config(core, source)
                converted = core.flat_config(data)
                require(not set(ACTIONS).intersection(converted), "deferred_field_in_target")
                expected_threshold = environment.get("submit_alive_ip_min_traffic",
                                                     initial.get("submit_alive_ip_min_traffic"))
                require(converted.get("submit_alive_ip_min_traffic") == expected_threshold,
                        "effective_online_ip_threshold_not_preserved")
                require(all(row["action"] == "read_effective_environment_value" for row in changes
                            if row["field"] == "submit_alive_ip_min_traffic"), "online_ip_threshold_removed")
                require(redis_enabled is True and converted["redis_ip_limit_enable"] == "true"
                        and converted["soo_redis_namespace"] == "migration-test-only"
                        and converted["proxy_protocol"] == "true" and converted["force_proxy_protocol"] == "false",
                        "live_limits_or_proxy_changed")
                report = [{"changes": changes}]
                expected = [{"field": key, "action": ACTIONS[key]} for key in sorted(expected_fields)]
                require(auto.deferred_features(report) == expected, "wrong_effective_deferred_features")
                require(all(set(row) == {"field", "action"} for row in changes)
                        and SECRET not in json.dumps(changes), "sensitive_changes")
                all_reports.extend(report)
            checks.append(f"convert_{protocol}_{name}")
        for field, invalid, valid in (("forbidden_bit_torrent", "TRUE", "false"),):
            for original_bad in (True, False):
                initial = {field: invalid if original_bad else valid}
                environment = {field: valid if original_bad else invalid}
                with source_fixture(core, directory, dict(fields(protocol), **initial), environment) as source:
                    rejects(auto, field + "_unsupported", auto.convert_config, core, source)
                checks.append(f"convert_{protocol}_{field}_invalid_{'original' if original_bad else 'effective'}")
        with source_fixture(core, directory, dict(fields(protocol), redis_tcp_limit_enable="true",
                                                 redis_tcp_limit_addr="127.0.0.1:16380"),
                            {"redis_tcp_limit_enable": "false"}) as source:
            data, _, _ = auto.convert_config(core, source)
            require(core.flat_config(data)["redis_tcp_limit_enable"] == "false",
                    "tcp_effective_disable_not_preserved")
        checks.append(f"convert_{protocol}_redis_tcp_preserved")
    expected = [{"field": field, "action": ACTIONS[field]} for field in sorted(ACTIONS)]
    require(auto.deferred_features(all_reports + list(reversed(all_reports))) == expected,
            "deferred_not_sorted_or_deduplicated")
    state = dict(state="prepared", transaction=None, controller_completed=True, deferred_features=expected)
    result = auto.public_result(core, state)
    require(result["deferred_features"] == expected and result["terminal"] is True
            and result["acceptance"] == "listener_and_panel_sync_only", "wrong_public_deferred_features")
    require(SECRET not in json.dumps(result), "sensitive_public_result")
    require(auto.public_result(core, dict(state="failed"))["deferred_features"] == [], "missing_empty_public_list")
    checks.append("public_deferred_sorted_unique_no_values")


def alive_ip_conversion_checks(core, auto, directory, checks):
    field = "submit_alive_ip_min_traffic"
    for protocol in ("v2ray", "ssr"):
        for index, value in enumerate(ALIVE_IP_VALID_VALUES):
            for layer, initial, environment in (
                    ("original", {field: value}, {}),
                    ("effective", {field: "30"}, {field: value}),
                    ("environment_only", {}, {field: value})):
                with source_fixture(core, directory, dict(fields(protocol), **initial), environment) as source:
                    data, changes, _ = auto.convert_config(core, source)
                    require(core.flat_config(data)[field] == value, "online_ip_threshold_value_changed")
                    actions = [row["action"] for row in changes if row["field"] == field]
                    require(actions == ([] if layer == "original" else ["read_effective_environment_value"]),
                            "online_ip_threshold_conversion_action")
                    require(auto.deferred_features([{"changes": changes}]) == [], "online_ip_threshold_deferred")
                checks.append(f"threshold_{protocol}_{layer}_{index}")
        for index, value in enumerate(ALIVE_IP_INVALID_VALUES):
            for original_bad in (True, False):
                initial = {field: value if original_bad else "0"}
                environment = {field: "0" if original_bad else value}
                with source_fixture(core, directory, dict(fields(protocol), **initial), environment) as source:
                    error = rejects(auto, "submit_alive_ip_min_traffic_unsupported", auto.convert_config, core, source)
                    require(error.diagnostic["field"] == field
                            and error.diagnostic["stage"] == ("convert_original" if original_bad else "convert_effective")
                            and error.diagnostic["file_role"] == "source_config", "wrong_threshold_rejection_layer")
                checks.append(f"threshold_reject_{protocol}_{'original' if original_bad else 'effective'}_{index}")


def runtime_conversion_checks(core, auto, directory, checks):
    reports = []
    for protocol in ("v2ray", "ssr"):
        original = fields(protocol)
        for key in RUNTIME_ACTIONS:
            original.pop(key, None)
        original.update(default_dns="", dns_strategy="ipv4_first", soga_key=SECRET + "-license")
        with source_fixture(core, directory, original, {}) as source:
            data, changes, enabled = auto.convert_config(core, source)
            actual = core.flat_config(data)
            expected = {key: value for key, value in original.items()
                        if key != "soga_key"}
            expected["soo_soga_route_compatibility"] = "true"
            require(actual == expected and enabled is True, "default_runtime_changed_target")
            require(action_for(changes, "soga_key") == "remove_source_license"
                    and SECRET not in json.dumps(changes), "license_not_separate_from_panel_key")
            reports.append({"changes": changes})
            require(auto.runtime_changes(reports[-1:]) == runtime_report(protocol), "default_runtime_receipt")
        checks.append("runtime_default_conversion_" + protocol)
        negatives = [
            ("random_interval_range", "11", "10", "random_interval_range_unsupported"),
            ("log_file_dir", "/migration-custom-log/", "false", "log_file_dir_unsupported"),
            ("domain_sniff", "http", "tls,http,quic", "domain_sniff_unsupported"),
            ("dns_cache_time", "525601", "10", "source_network_field_invalid"),
            ("dns_strategy", "invalid", "ipv4_first", "source_network_field_invalid"),
            ("sniff_redirect", "true", "false", "enabled_legacy_feature_unsupported"),
            ("detect_packet", "true", "false", "enabled_legacy_feature_unsupported"),
            ("access_log_enable", "true", "false", "enabled_legacy_feature_unsupported"),
            ("tunnel_enable", "true", "false", "enabled_legacy_feature_unsupported"),
        ]
        if protocol == "v2ray":
            negatives.append(("vmess_auth_mode", "md5", "aead", "vmess_auth_mode_explicit_aead_required"))
        for field, invalid, valid, reason in negatives:
            for original_bad in (True, False):
                initial = dict(fields(protocol), **{field: invalid if original_bad else valid})
                if field != "domain_sniff":
                    initial["domain_sniff"] = "tls,http,quic"
                environment = {field: valid if original_bad else invalid}
                with source_fixture(core, directory, initial, environment) as source:
                    error = rejects(auto, reason, auto.convert_config, core, source)
                    require(error.diagnostic["field"] == field
                            and error.diagnostic["stage"] == ("convert_original" if original_bad else "convert_effective")
                            and error.diagnostic["file_role"] == "source_config", "wrong_runtime_rejection_layer")
                checks.append(f"runtime_layer_{protocol}_{field}_{'original' if original_bad else 'effective'}")
        original = dict(fields(protocol), forbidden_bit_torrent="invalid", submit_alive_ip_min_traffic="-1",
                        random_interval_range="11", domain_sniff="http")
        with source_fixture(core, directory, original, {}) as source:
            error = rejects(auto, "forbidden_bit_torrent_unsupported", auto.convert_config, core, source)
            blockers = error.diagnostic["blockers"]
            require([item["field"] for item in blockers] == ["forbidden_bit_torrent", "submit_alive_ip_min_traffic",
                                                             "random_interval_range", "domain_sniff"]
                    and all(set(item) == {"field", "reason", "stage", "file_role"}
                            and item["stage"] == "convert_original" for item in blockers),
                    "aggregate_blockers_missing_or_duplicated")
        checks.append("runtime_aggregate_blockers_" + protocol)
    expected = runtime_report("v2ray")
    require(auto.runtime_changes(reports + list(reversed(reports))) == expected,
            "runtime_changes_not_sorted_or_deduplicated")
    state = dict(state="prepared", transaction=None, controller_completed=True, runtime_changes=expected,
                 deferred_features=[{"field": key, "action": ACTIONS[key]} for key in sorted(ACTIONS)])
    result = auto.public_result(core, state)
    require(result["runtime_changes"] == expected and result["deferred_features"] == state["deferred_features"]
            and SECRET not in json.dumps(result), "runtime_public_receipt")
    require(auto.public_result(core, dict(state="failed"))["runtime_changes"] == [], "missing_empty_runtime_list")
    checks.append("public_runtime_sorted_unique_separate_from_deferred")


def template_checks(core, auto, checks):
    template = dict(vless="false", vless_flow="", cert_mode="", cert_file="", key_file="", cert_domain="",
                    cert_key_length="ec-256", force_close_ssl="false", v2ray_reduce_memory="false",
                    default_dns="", dns_strategy="ipv4_first", dns_cache_time="10", db_port="",
                    db_host="", db_name="", db_user="", db_password="", dns_provider="",
                    tunnel_proxy_protocol="true")
    current, changes = dict(fields(), **template), []
    auto.strip_legacy_fields(current, changes, "v2ray", core.SOGA_CONFIG_KEYS)
    retained = {"default_dns", "dns_strategy", "dns_cache_time"}
    require(set(template).intersection(current) == retained
            and all(current[key] == template[key] for key in retained) and current["webapi_key"] == SECRET
            and current["proxy_protocol"] == "true" and current["udp_proxy_protocol"] == "false",
            "template_changed_live_fields")
    checks.append("template_explicit_empty_non_tls_fields")
    for field, value, reason in (
            ("vless", "true", "vless_not_supported"),
            ("vless_flow", "xtls-rprx-vision", "nonempty_template_field_unsupported"),
            ("cert_mode", "http", "source_config_field_unsupported"),
            ("cert_key_length", "2048", "source_config_field_unsupported"),
            ("force_close_ssl", "true", "enabled_legacy_feature_unsupported"),
            ("v2ray_reduce_memory", "true", "enabled_legacy_feature_unsupported")):
        values = dict(template, **{field: value})
        rejects(auto, reason, auto.strip_legacy_fields, dict(fields(), **values), [], "v2ray", core.SOGA_CONFIG_KEYS)
        checks.append("template_reject_" + field)
    incomplete = dict(template)
    del incomplete["cert_mode"]
    rejects(auto, "source_config_field_unsupported", auto.strip_legacy_fields, dict(fields(), **incomplete), [],
            "v2ray", core.SOGA_CONFIG_KEYS)
    checks.append("template_missing_cert_mode_not_treated_as_empty")


def help_defaults_checks(core, checks):
    descriptions = {"-b": "Set blockList file", "-w": "Set whiteList file",
                    "-r": "Set routes config file", "-d": "Set dns config file"}
    entries = [{"flag": flag, "file": None, "default_path": path}
               for flag, path in core.DEFAULT_AUXILIARY.items()]
    blocks = {row["flag"]: ("  " + row["flag"] + " string\n    \t" + descriptions[row["flag"]]
              + ' (default "' + row["default_path"] + '")\n').encode() for row in entries}
    valid = b"Usage of isolated fixture:\n" + b"".join(blocks.values())
    core.verify_help_defaults(valid, entries)
    core.verify_help_defaults(b"", [{"flag": row["flag"], "file": None} for row in entries])
    checks.append("auxiliary_help_defaults_and_explicit_flags")
    for row in entries:
        flag, block = row["flag"], blocks[row["flag"]]
        path = row["default_path"].encode()
        for index, changed in enumerate((
                valid.replace(block, b""), valid + block,
                valid.replace(block, block.replace(path, b"/migration-other/default")),
                valid.replace(block, block.replace(b" string\n", b" bool\n")),
                valid.replace(block, block.replace(b" string\n", b" string\n\n")),
                valid.replace(block, block.replace(b" (default", b"\0 (default")),
                valid.replace(block, block.replace(b" (default", b' (default "decoy") (default')))):
            error = rejects(core, "source_default_path_unconfirmed", core.verify_help_defaults, changed, entries)
            require(error.diagnostic["file_role"] == "source_auxiliary_" + flag[1:], "wrong_help_failure_role")
            checks.append("auxiliary_help_reject_" + flag[1:] + "_" + str(index))


def nss_checks(core, checks):
    unit = "soga@migration-test.service"
    argv = ["/opt/migration-test/soga", "-c", "/opt/migration-test/soga.conf"]

    def data(after, wants):
        return ("[Unit]\nAfter=" + after + "\nWants=" + wants + "\n[Service]\nType=simple\n"
                "ExecStart=" + " ".join(argv) + "\n[Install]\nWantedBy=multi-user.target\n").encode()

    for name, after, expected in (("absent", "network.target", False),
                                  ("present", "network.target nss-lookup.target", True)):
        preserved = core.unit_file_compatible(data(after, "network-online.target"), unit, argv)
        require(preserved is expected, "wrong_nss_source_flag")
        item = dict(source=dict(unit=unit, after_nss_lookup=preserved),
                    target_config="/etc/soo/migration-test/soo.conf", target_environment=None)
        target = core.unit_bytes(item, "/opt/soo/releases/" + "0" * 64 + "/soo").decode().splitlines()
        require([line for line in target if line.startswith("After=")]
                == ["After=network-online.target" + (" nss-lookup.target" if expected else "")],
                "nss_ordering_not_preserved")
        require([line for line in target if line.startswith("Wants=")] == ["Wants=network-online.target"],
                "nss_wants_widened")
        checks.append("nss_" + name)
    for after, wants in (("network.target", "nss-lookup.target"),
                          ("network.target migration-unrelated.target", "network-online.target")):
        rejects(core, "source_dependencies_unsupported", core.unit_file_compatible, data(after, wants), unit, argv)
    checks.append("nss_no_unrelated_dependency_permission")


def auxiliary_checks(core, directory, checks):
    expected_defaults = {"-b": "/etc/soga/blockList", "-w": "/etc/soga/whiteList",
                         "-r": "/etc/soga/routes.toml", "-d": "/etc/soga/dns.yml"}
    require(core.DEFAULT_AUXILIARY == expected_defaults, "unexpected_default_auxiliary_paths")
    original_defaults = core.DEFAULT_AUXILIARY
    paths = {flag: directory / Path(path).name for flag, path in expected_defaults.items()}
    comments = b"# isolated fixture\r\n \t\r\n\t# second comment\n"
    flags = {"-c": str(directory / "soga.conf")}
    try:
        # Only the imported module's in-process map changes; /etc is untouched.
        core.DEFAULT_AUXILIARY = {flag: str(path) for flag, path in paths.items()}
        require(core.source_arguments(["/opt/migration-test/soga", "-c", flags["-c"]]) == flags,
                "implicit_flags_in_original_argv")
        missing = core.source_auxiliary_files(flags)
        require(missing == [{"flag": flag, "file": None, "default_path": str(path)}
                            for flag, path in paths.items()], "wrong_missing_auxiliary_snapshot")
        core.verify_source_auxiliary(missing)
        checks.append("auxiliary_missing_defaults_frozen")
        for flag, path in paths.items():
            path.write_bytes(comments)
            error = rejects(core, "source_auxiliary_file_appeared", core.verify_source_auxiliary, missing)
            require(getattr(error, "diagnostic", {}).get("file_role") == "source_auxiliary_" + flag[1:],
                    "wrong_auxiliary_failure_role")
            path.unlink()
            rejects(core, "path_missing", core.source_auxiliary_files, dict(flags, **{flag: str(path)}))
            checks.append("auxiliary_appeared_and_explicit_missing_" + flag[1:])
        for path in paths.values():
            path.write_bytes(comments)
            path.chmod(0o644)
        present = core.source_auxiliary_files(flags)
        for item, (flag, path) in zip(present, paths.items()):
            require(item == {"flag": flag, "file": core.file_record(str(path))[0], "default_path": str(path)},
                    "wrong_comment_auxiliary_snapshot")
        core.verify_source_auxiliary(present)
        explicit = core.source_auxiliary_files({**flags, **{flag: str(path) for flag, path in paths.items()}})
        require(explicit == [{"flag": row["flag"], "file": row["file"]} for row in present],
                "explicit_auxiliary_misidentified")
        core.verify_source_auxiliary(explicit)
        checks.append("auxiliary_comment_only_and_explicit_supported")
        for flag, path in paths.items():
            frozen = core.source_auxiliary_files(flags)
            path.write_bytes(b"# changed but still inactive\n")
            rejects(core, "frozen_file_changed", core.verify_source_auxiliary, frozen)
            path.write_bytes(comments)
            for index, data in enumerate((b"active-rule\n", b"; not a hash comment\n", b"# bad\0\n",
                                          b"# bad\r", b"# bad\x7f\n", b"\xff", "# bad\u2028\n".encode(),
                                          b"\v# comment\n")):
                path.write_bytes(data)
                if flag in ("-b", "-w"):
                    rejects(core, "source_auxiliary_file_nonempty", core.source_auxiliary_files, flags)
                else:
                    recorded = core.source_auxiliary_files(flags)
                    core.verify_source_auxiliary(recorded)
                    require(next(row for row in recorded if row["flag"] == flag)["file"]["sha256"]
                            == digest(path), "network_resource_not_recorded")
                checks.append(f"auxiliary_active_or_invalid_{flag[1:]}_{index}")
            path.write_bytes(comments)
            path.chmod(0o666)
            rejects(core, "file_untrusted", core.source_auxiliary_files, flags)
            path.chmod(0o644)
            sibling = directory / (path.name + ".link")
            os.link(path, sibling)
            try:
                rejects(core, "file_untrusted", core.source_auxiliary_files, flags)
            finally:
                sibling.unlink()
            path.unlink()
            path.symlink_to(directory / "absent-link-target")
            try:
                rejects(core, "path_symlink_rejected", core.source_auxiliary_files, flags)
            finally:
                path.unlink()
            os.mkfifo(path, 0o600)
            try:
                rejects(core, "file_untrusted", core.source_auxiliary_files, flags)
            finally:
                path.unlink()
            path.write_bytes(comments)
            path.chmod(0o644)
            checks.append("auxiliary_trust_and_change_" + flag[1:])
        core.verify_source_auxiliary(core.source_auxiliary_files(flags))
    finally:
        core.DEFAULT_AUXILIARY = original_defaults
    require(core.DEFAULT_AUXILIARY == expected_defaults, "default_auxiliary_map_not_restored")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", required=True, type=Path)
    parser.add_argument("--auto", required=True, type=Path)
    args = parser.parse_args()
    require(sys.platform == "linux" and sys.version_info >= (3, 9) and not sys.flags.optimize
            and os.geteuid() == 0, "linux_root_required")
    os.umask(0o077)
    core, auto = load(args.core, "migration_core"), load(args.auto, "migration_auto")
    hashes = {"core_sha256": digest(args.core), "auto_sha256": digest(args.auto)}
    checks = []
    strip_checks(auto, checks)
    runtime_strip_checks(auto, checks)
    template_checks(core, auto, checks)
    help_defaults_checks(core, checks)
    with tempfile.TemporaryDirectory(prefix="soo-deferred-test-", dir="/run") as name:
        directory = Path(name)
        conversion_checks(core, auto, directory, checks)
        alive_ip_conversion_checks(core, auto, directory, checks)
        runtime_conversion_checks(core, auto, directory, checks)
        auxiliary = directory / "auxiliary"
        auxiliary.mkdir()
        auxiliary_checks(core, auxiliary, checks)
    nss_checks(core, checks)
    require(hashes == {"core_sha256": digest(args.core), "auto_sha256": digest(args.auto)}, "changed_modules")
    require(len(checks) == len(set(checks)), "duplicate_checks")
    print(json.dumps(dict(valid=True, checks=checks, count=len(checks), **hashes)))


if __name__ == "__main__":
    main()
