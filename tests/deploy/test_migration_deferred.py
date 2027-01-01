#!/usr/bin/env python3
"""Linux-only checks of deferred migration features and preserved NSS ordering."""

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
    "submit_alive_ip_min_traffic": "disable_online_ip_threshold",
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
                ("forbidden_bit_torrent", (("false", INACTIVE), ("true", ACTIONS["forbidden_bit_torrent"]))),
                ("submit_alive_ip_min_traffic", (("0", INACTIVE), ("0000", INACTIVE),
                 ("0001", ACTIONS["submit_alive_ip_min_traffic"]),
                 ("2147483648", ACTIONS["submit_alive_ip_min_traffic"]),
                 ("9" * 6000, ACTIONS["submit_alive_ip_min_traffic"]), ("0" * 6000, INACTIVE)))):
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
        for field, values in (
                ("forbidden_bit_torrent", ("", "TRUE", "False", "1", "0", " true", "false ")),
                ("submit_alive_ip_min_traffic", ("", "-1", "+1", "1.0", "1e3", " 1", "1 ", "\u0661", "\uff11", "1\n"))):
            for index, value in enumerate(values):
                error = rejects(auto, field + "_unsupported", auto.strip_legacy_fields,
                                dict(original, **{field: value}), [], protocol)
                require(getattr(error, "diagnostic", {}).get("field") == field, "wrong_rejection_field")
                checks.append(f"invalid_{protocol}_{field}_{index}")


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
        for field, invalid, valid in (("forbidden_bit_torrent", "TRUE", "false"),
                                      ("submit_alive_ip_min_traffic", "-1", "0")):
            for original_bad in (True, False):
                initial = {field: invalid if original_bad else valid}
                environment = {field: valid if original_bad else invalid}
                with source_fixture(core, directory, dict(fields(protocol), **initial), environment) as source:
                    rejects(auto, field + "_unsupported", auto.convert_config, core, source)
                checks.append(f"convert_{protocol}_{field}_invalid_{'original' if original_bad else 'effective'}")
        with source_fixture(core, directory, dict(fields(protocol), redis_tcp_limit_enable="true"),
                            {"redis_tcp_limit_enable": "false"}) as source:
            rejects(auto, "redis_tcp_limit_unsupported", auto.convert_config, core, source)
        checks.append(f"convert_{protocol}_redis_restriction_preserved")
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
                rejects(core, "source_auxiliary_file_nonempty", core.source_auxiliary_files, flags)
                checks.append(f"auxiliary_reject_active_or_invalid_{flag[1:]}_{index}")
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
    with tempfile.TemporaryDirectory(prefix="soo-deferred-test-", dir="/run") as name:
        directory = Path(name)
        conversion_checks(core, auto, directory, checks)
        auxiliary = directory / "auxiliary"
        auxiliary.mkdir()
        auxiliary_checks(core, auxiliary, checks)
    nss_checks(core, checks)
    require(hashes == {"core_sha256": digest(args.core), "auto_sha256": digest(args.auto)}, "changed_modules")
    require(len(checks) == len(set(checks)), "duplicate_checks")
    print(json.dumps(dict(valid=True, checks=checks, count=len(checks), **hashes)))


if __name__ == "__main__":
    main()
