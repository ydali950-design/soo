#!/usr/bin/env python3
"""Linux-only effective source configuration checks against the supplied migration core."""

import argparse
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import select
import subprocess
import sys
import tempfile


def require(ok, reason):
    if not ok:
        raise RuntimeError(reason)


def rejected(core, reason, function, *args):
    try:
        function(*args)
    except core.MigrationError as error:
        require(error.args == (reason,), "unexpected_rejection")
    else:
        raise RuntimeError("missing_rejection")


def parsing(core):
    decode = core.effective_source_config
    file_data = b"node_id=43\nwebapi_key=file\n"
    expected = {"node_id": "42", "webapi_key": "value==test="}
    combined = b"node_id=42\0webapi_key=value==test=\0"
    require(decode(file_data, combined) == expected, "environment_precedence")
    require(decode(b"", combined) == expected, "environment_only")
    environment = combined + b"MEMORY_PRESSURE_WATCH=/dev/null\0MEMORY_PRESSURE_WRITE=token=\0"
    environment += b"MIGRATION_TEST_MACHINE_METADATA=\xff\xfe\0"
    require(decode(file_data, environment) == expected, "metadata_imported")
    dedicated = (b"soo_allow_http_loopback=false\0soo_state_database=/ignored\0soo_routes=/ignored\0"
                 b"soo_dns_rules=/ignored\0soo_geosite=/ignored\0soo_geoip=/ignored\0"
                 b"soo_soga_route_compatibility=false\0")
    require(decode(b"soo_allow_http_loopback=true\n", dedicated)
            == {"soo_allow_http_loopback": "true"}, "target_settings_from_environment")
    require(decode(file_data, b"node_id=\0webapi_key=\0") == {"node_id": "", "webapi_key": ""},
            "empty_environment_was_ignored")
    for value in (b" leading", b"trailing ", b"a\tb", b"a\nb", "a\u2028b".encode()):
        rejected(core, "source_environment_value_unrepresentable", decode, file_data, b"webapi_key=" + value + b"\0")
    rejected(core, "source_environment_encoding_invalid", decode, file_data, b"webapi_key=\xff\0")
    rejected(core, "source_environment_duplicate_key", decode, file_data, b"node_id=42\0node_id=43\0")
    for invalid in (b"node_id=42", b"node_id\0"):
        rejected(core, "source_environment_format_unsupported", decode, file_data, invalid)


def holder_args(step):
    return [sys.executable, "-I", "-B", str(Path(__file__).resolve()), "--holder", str(step)]


def holder_environment(step):
    return {"node_id": "42" if step < 2 else "43",
            "MIGRATION_TEST_MACHINE_METADATA": "initial" if step == 0 else "changed"}


def holder(step):
    # Synchronized execve keeps the PID and /proc start time while changing
    # the actual initial environment. No systemd or global process state is changed.
    os.write(1, b"R")
    if os.read(0, 1) == b"+" and step < 2:
        os.execve(sys.executable, holder_args(step + 1), holder_environment(step + 1))


def process_drift(core, config):
    config_record, _ = core.file_record(str(config))
    records = []
    child = subprocess.Popen(holder_args(0), env=holder_environment(0),
                             stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    try:
        previous = None
        for step in range(3):
            if step:
                child.stdin.write(b"+")
                child.stdin.flush()
            require(select.select([child.stdout], [], [], 5)[0] and child.stdout.read(1) == b"R",
                    "holder_not_ready")
            process = core.proc_identity(child.pid)
            raw = Path("/proc", str(child.pid), "environ").read_bytes()
            expected = {"node_id": holder_environment(step)["node_id"]}
            encoded = (json.dumps(expected, sort_keys=True, indent=2, ensure_ascii=True) + "\n").encode()
            source = {"process": process, "config": config_record,
                      "environment_sha256": hashlib.sha256(raw).hexdigest(),
                      "effective_config_sha256": hashlib.sha256(encoded).hexdigest()}
            if previous is not None:
                require(process == previous["process"] and
                        source["environment_sha256"] != previous["environment_sha256"], "wrong_process_epoch")
                rejected(core, "source_environment_changed_before_conversion", core.read_effective_source_config,
                         previous)
                same_settings = source["effective_config_sha256"] == previous["effective_config_sha256"]
                require(same_settings == (step == 1), "wrong_effective_digest")
                if step == 2:
                    stale = dict(source, effective_config_sha256=previous["effective_config_sha256"])
                    rejected(core, "source_effective_config_changed", core.read_effective_source_config, stale)
            require(core.read_effective_source_config(source) == expected, "wrong_live_config")
            records.append({"pid": child.pid, "start_ticks": process["start_ticks"],
                            "environment_sha256": source["environment_sha256"],
                            "effective_config_sha256": source["effective_config_sha256"]})
            previous = source
        child.stdin.close()
        require(child.wait(timeout=5) == 0, "holder_failed")
    finally:
        if child.poll() is None:
            child.kill()
            child.wait(timeout=5)
        child.stdin.close()
        child.stdout.close()
    return records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--core", required=True, type=Path)
    args = parser.parse_args()
    require(sys.platform == "linux" and not sys.flags.optimize and os.geteuid() == 0, "linux_root_required")
    os.umask(0o077)
    require(args.core.is_absolute() and args.core.resolve(strict=True) == args.core, "absolute_core_required")
    for path in (args.core, *args.core.parents):
        st = path.lstat()
        require(st.st_uid == 0 and not st.st_mode & 0o022, "untrusted_core")
    require(args.core.is_file() and args.core.stat().st_nlink == 1, "core_file_required")
    digest = hashlib.sha256(args.core.read_bytes()).hexdigest()
    spec = importlib.util.spec_from_file_location("migration_core", args.core)
    core = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(core)
    parsing(core)
    with tempfile.TemporaryDirectory(prefix="soo-environment-test-", dir="/run") as directory:
        config = Path(directory) / "soga.conf"
        config.write_bytes(b"node_id=44\n")
        records = process_drift(core, config)
    require(hashlib.sha256(args.core.read_bytes()).hexdigest() == digest, "changed_core")
    print(json.dumps({"valid": True, "core_sha256": digest, "process_snapshots": records}))


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--holder":
        holder(int(sys.argv[2]))
    else:
        main()
