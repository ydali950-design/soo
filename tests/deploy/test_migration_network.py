#!/usr/bin/env python3
"""Linux-only conversion and private-file checks; never starts a service."""

import argparse
from contextlib import ExitStack
import json
import os
from pathlib import Path
import stat
import sys
import tempfile
from unittest.mock import patch
import importlib.util


def require(value, reason):
    if not value:
        raise RuntimeError(reason)


def conversion_checks(core, auto, helpers, directory, checks):
    limits = (("user_tcp_limit", "0", "4294967295", "4294967296"),
              ("redis_tcp_limit_db", "0", "9223372036854775807", "9223372036854775808"),
              ("dns_cache_time", "0", "525600", "525601"),
              ("geo_update_interval", "1", "8760", "8761"))
    for field, minimum, maximum, excess in limits:
        for value in (minimum, maximum, "0" * 6000 + maximum):
            for layer in ("original", "effective"):
                initial = {field: value if layer == "original" else minimum}
                environment = {} if layer == "original" else {field: value}
                with helpers.source_fixture(core, directory, dict(helpers.fields(), **initial), environment) as source:
                    data, changes, _ = auto.convert_config(core, source)
                    require(core.flat_config(data)[field] == value, "network_value_not_preserved")
                    require(not any(row["field"] == field and row["action"] != "read_effective_environment_value"
                                    for row in changes), "network_value_removed")
                checks.append("number_" + field + "_" + layer + "_" + str(len(checks)))
        for value in ("", "-1", "+1", "1.0", "1e3", "\u0661", excess, "9" * 6000,
                      *(("0",) if minimum == "1" else ())):
            for original_bad in (True, False):
                initial = {field: value if original_bad else minimum}
                environment = {field: minimum if original_bad else value}
                with helpers.source_fixture(core, directory, dict(helpers.fields(), **initial), environment) as source:
                    error = helpers.rejects(auto, "source_network_field_invalid", auto.convert_config, core, source)
                    require(error.diagnostic["field"] == field and error.diagnostic["stage"] ==
                            ("convert_original" if original_bad else "convert_effective"), "network_wrong_layer")
                checks.append("number_reject_" + field + "_" + str(len(checks)))
    original = helpers.fields()
    original.pop("soo_redis_namespace")
    original.update(redis_ip_limit_enable="false", user_tcp_limit="12", redis_tcp_limit_enable="true",
                    redis_tcp_limit_addr="127.0.0.1:16380", redis_tcp_limit_password=helpers.SECRET,
                    redis_tcp_limit_db="9", redis_tcp_limit_tls="false", default_dns="127.0.0.1:15353",
                    dns_strategy="ipv6_first", dns_cache_time="10", routes_url="https://rules.example.test/routes",
                    dns_config_url="https://rules.example.test/dns", geo_update_enable="true",
                    geo_update_interval="24", geo_site_url="https://rules.example.test/site",
                    geo_ip_url="https://rules.example.test/ip")
    effective = dict(user_tcp_limit="20", redis_tcp_limit_db="10", dns_strategy="ipv4_only", dns_cache_time="0",
                     default_dns="tcp://127.0.0.1:15354", routes_url="https://rules.example.test/other",
                     geo_update_enable="false")
    with helpers.source_fixture(core, directory, original, effective) as source:
        data, changes, panel_namespace = auto.convert_config(core, source)
        converted = core.flat_config(data)
        require(not panel_namespace and "soo_redis_namespace" not in converted, "tcp_namespace_generated")
        require(converted["soo_soga_route_compatibility"] == "true", "route_compatibility_missing")
        require(all(converted[key] == effective.get(key, value) for key, value in original.items()
                    if key in auto.NETWORK_KEYS), "network_field_dropped")
        validation = core.flat_config(auto.original_network_config(core, source, data))
        require(all(validation[key] == original[key] for key in auto.NETWORK_KEYS), "original_network_overridden")
        require(core.node_identity(validation) == source["node"] and validation["webapi_key"] == converted["webapi_key"],
                "validation_identity_changed")
        require(helpers.SECRET not in json.dumps(changes), "network_report_leaks_secret")
        checks.append("tcp_independent_db_and_original_network_overlay")
    for field, valid, invalid in (("redis_tcp_limit_enable", "false", "TRUE"),
                                  ("redis_tcp_limit_tls", "false", "TRUE"),
                                  ("geo_update_enable", "false", "TRUE"),
                                  ("dns_strategy", "ipv4_first", "invalid"),
                                  ("redis_tcp_limit_addr", "127.0.0.1:16380", "")):
        for original_bad in (True, False):
            initial = dict(original, **{field: invalid if original_bad else valid})
            with helpers.source_fixture(core, directory, initial, {field: valid if original_bad else invalid}) as source:
                helpers.rejects(auto, "source_network_field_invalid", auto.convert_config, core, source)
            checks.append("option_reject_" + field + "_" + str(original_bad))
    for strategy in ("ipv4_first", "ipv6_first", "ipv4_only", "ipv6_only"):
        current = dict(original, dns_strategy=strategy)
        auto.strip_legacy_fields(current, [], "v2ray", core.SOGA_CONFIG_KEYS)
        require(current["dns_strategy"] == strategy, "strategy_changed")
        checks.append("strategy_" + strategy)


def file_checks(core, auto, helpers, directory, checks):
    original = helpers.fields()
    blobs = {"soo_routes": b'enable=false\n', "soo_dns_rules": b'127.0.0.1:15353:\n  - "domain:example.test"\n',
             "soo_geosite": b"synthetic-site\n", "soo_geoip": b"synthetic-ip\n"}
    for field, data in blobs.items():
        path = directory / core.NETWORK_FILES[field][0]
        core.create_file(path, data)
        if field in ("soo_geosite", "soo_geoip"):
            original[field] = str(path)
    for flag in ("b", "w"):
        core.create_file(directory / ("aux-" + flag), b"# inactive\n")
    with helpers.source_fixture(core, directory, original, {"dns_strategy": "ipv6_only"}) as source:
        flags = {"-c": source["config"]["path"], "-r": str(directory / "routes.toml"),
                 "-d": str(directory / "dns.yml"), "-b": str(directory / "aux-b"), "-w": str(directory / "aux-w")}
        source["auxiliary_files"] = core.source_auxiliary_files(flags)
        data, changes, _ = auto.convert_config(core, source)
        converted = core.flat_config(data)
        require(all(converted[field] == str(directory / core.NETWORK_FILES[field][0]) for field in blobs),
                "network_path_not_preserved")
        require({row["field"] for row in changes if row["action"] == "preserve_source_auxiliary"}
                == {"soo_routes", "soo_dns_rules"}, "auxiliary_receipt_missing")
        helpers.rejects(core, "source_target_auxiliary_conflict", core.preserve_source_network_files,
                        {"soo_routes": str(directory / "different.toml")}, source)
        checks.append("source_auxiliary_preservation_and_conflict")
        # Manual prepare has no source auxiliary paths in its reviewed config;
        # it must add them and freeze the same original bytes.
        manual_fields = core.flat_config(data)
        for key in ("soo_routes", "soo_dns_rules", "soo_soga_route_compatibility"):
            manual_fields.pop(key)
        config = directory / "reviewed.conf"
        core.create_file(config, ("".join(k + "=" + v + "\n" for k, v in manual_fields.items())).encode())
        binary = directory / "soo"
        unit = directory / "soga.service"
        core.create_file(binary, b"synthetic-not-executed-binary\n", 0o700)
        core.create_file(unit, b"synthetic-not-loaded-unit\n")
        source.update(binary=core.file_record(binary)[0], unit_file=core.file_record(unit)[0])
        # Discovery is mocked below, but its returned process/declaration pair
        # must still satisfy the real snapshot comparison contract.
        executable = source["process"]["exe"]
        arguments = [executable] + [value for pair in flags.items() for value in pair]
        source["arguments_sha256"] = core.sha(core.encoded(arguments))
        argv = " ".join(arguments)
        source["properties"] = {"Environment": core.sha(b""), "NeedDaemonReload": "no",
                                "MainPID": str(source["process"]["pid"]),
                                "ExecStart": "{ path=" + executable + " ; argv[]=" + argv
                                + " ; ignore_errors=no ; start_time=[n/a] ; stop_time=[n/a] ; pid=0"
                                + " ; code=(null) ; status=0/0 }"}
        mapping = directory / "mapping.json"
        core.create_file(mapping, core.encoded({"schema_version": 1, "instances": [{
            "source_unit": source["unit"], "instance": "network-test", "config": str(config),
            "environment_file": None}]}))
        validations = {source["unit"]: auto.original_network_config(core, source, data)}
        checked = []

        def check_configuration(tx, binary_data, config_data, account, resources):
            fields = core.flat_config(config_data)
            require(fields["soo_soga_route_compatibility"] == "true", "check_missing_route_compatibility")
            require(dict(resources) == {core.NETWORK_FILES[k][0]: v for k, v in blobs.items()}, "check_resource_bytes")
            require(all(fields[k] == core.NETWORK_FILES[k][0] for k in blobs), "check_absolute_source_resource")
            checked.append(fields)

        with ExitStack() as patches:
            for name, value in (("TRANSACTIONS", directory / "transactions"), ("RELEASES", directory / "releases"),
                                ("CONFIGS", directory / "configs"), ("UNITS", directory / "units")):
                patches.enter_context(patch.object(core, name, value))
            core.UNITS.mkdir()
            for name, value in (("discover_sources", [source]), ("release_record", None),
                                ("ensure_account", {"uid": 0, "gid": 0}), ("valid_elf", None),
                                ("target_absent", None), ("absent_ledgers", None),
                                ("reject_duplicate_nodes", None), ("command", None), ("target_unit_unchanged", None)):
                patches.enter_context(patch.object(core, name, return_value=value))
            patches.enter_context(patch.object(core, "local_check", side_effect=check_configuration))
            result = core.prepare(str(binary), source["binary"]["sha256"], str(mapping), validations)
            require(len(checked) == 2 and checked[0]["dns_strategy"] == "ipv6_only"
                    and "dns_strategy" not in checked[1], "original_check_not_executed")
            tx, plan = core.load_transaction(result["transaction"], result["plan_sha256"])
            core.validate_frozen(tx, plan)
            item = plan["instances"][0]
            require(len(item["copied_files"]) == 4 and item["target_config_sha256"] != item["input_config"]["sha256"],
                    "network_files_not_in_plan")
            for copied in item["copied_files"]:
                path = tx.path / "inputs" / item["instance"] / copied["filename"]
                prior = path.read_bytes()
                path.write_bytes(prior + b"changed")
                helpers.rejects(core, "frozen_input_changed", core.validate_frozen, tx, plan)
                path.write_bytes(prior)
                checks.append("frozen_change_" + copied["field"])
            core.install(tx, plan)
            core.target_files_unchanged(item, plan)
            for copied in item["copied_files"]:
                path = Path(item["target_directory"]) / copied["filename"]
                prior = path.read_bytes()
                require(prior == blobs[copied["field"]] and path.stat().st_mode & 0o777 == 0o640,
                        "installed_network_bytes_or_mode")
                path.write_bytes(prior + b"changed")
                helpers.rejects(core, "installed_file_changed", core.target_files_unchanged, item, plan)
                path.write_bytes(prior)
                checks.append("installed_change_" + copied["field"])
            checks.append("manual_prepare_original_check_and_private_install")
            before = set(core.TRANSACTIONS.iterdir())
            call_count = 0

            def reject_original(*args):
                nonlocal call_count
                call_count += 1
                if call_count == 2:
                    raise core.MigrationError("soo_check_failed")

            with patch.object(core, "local_check", side_effect=reject_original):
                error = helpers.rejects(core, "soo_check_failed", core.prepare, str(binary),
                                        source["binary"]["sha256"], str(mapping), validations)
            require(error.diagnostic["stage"] == "check_original_network_configuration"
                    and error.diagnostic["file_role"] == "source_config", "original_rejection_not_attributed")
            failed, = set(core.TRANSACTIONS.iterdir()) - before
            failure = core.json_read(failed / "state.json")
            require(failure["state"] == "prepare_failed" and not any(
                event["action"] in ("stop_service", "start_service") for event in failure["events"]),
                "original_failure_changed_service")
            checks.append("original_product_check_failure_blocks_prepare")
        for flag, field in (("-r", "soo_routes"), ("-d", "soo_dns_rules")):
            path = Path(flags[flag])
            prior = path.read_bytes()
            path.write_bytes(b"# comment only\n")
            source["auxiliary_files"] = core.source_auxiliary_files(flags)
            empty = {}
            core.preserve_source_network_files(empty, source)
            require(field not in empty, "comment_auxiliary_became_explicit")
            path.write_bytes(prior)
            checks.append("inactive_auxiliary_" + flag[1:])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", type=Path, required=True)
    parser.add_argument("--auto", type=Path, required=True)
    parser.add_argument("--helpers", type=Path, required=True)
    args = parser.parse_args()
    require(sys.platform == "linux" and sys.version_info >= (3, 9) and not sys.flags.optimize and os.geteuid() == 0,
            "linux_root_required")
    os.umask(0o077)
    require(args.helpers.is_absolute() and args.helpers.resolve(strict=True) == args.helpers,
            "absolute_module_required")
    for path in (args.helpers, *args.helpers.parents):
        info = path.lstat()
        require(info.st_uid == 0 and not info.st_mode & 0o022, "untrusted_module")
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 if path == args.helpers
                else stat.S_ISDIR(info.st_mode), "module_file_required")
    spec = importlib.util.spec_from_file_location("migration_helper_checks", args.helpers)
    helpers = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(helpers)
    # The shared loader checks the same ownership rules for the actual modules.
    core, auto = helpers.load(args.core, "migration_core"), helpers.load(args.auto, "migration_auto")
    paths = {"core_sha256": args.core, "auto_sha256": args.auto, "helpers_sha256": args.helpers}
    hashes = {key: helpers.digest(path) for key, path in paths.items()}
    checks = []
    with tempfile.TemporaryDirectory(prefix="soo-network-test-", dir="/run") as name:
        directory = Path(name)
        conversion_checks(core, auto, helpers, directory, checks)
        resources = directory / "resources"
        resources.mkdir()
        file_checks(core, auto, helpers, resources, checks)
    require(hashes == {key: helpers.digest(path) for key, path in paths.items()}, "changed_modules")
    require(len(checks) == len(set(checks)), "duplicate_checks")
    print(json.dumps(dict(valid=True, count=len(checks), checks=checks, **hashes)))


if __name__ == "__main__":
    main()
