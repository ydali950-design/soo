#!/usr/bin/env python3
"""Verify a fixed-path Linux bundle, then run tests only on the Linux test host."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import signal
import stat
import struct
import subprocess
import tarfile
import time


TARGET = "x86_64-unknown-linux-gnu"
MAX_TOTAL_BYTES = 4 * 1024**3
TERMINATION_SIGNAL = None


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest_stream(stream):
    digest = hashlib.sha256()
    size = 0
    header = b""
    for block in iter(lambda: stream.read(1024 * 1024), b""):
        if not header:
            header = block[:64]
        size += len(block)
        digest.update(block)
    return digest.hexdigest(), size, header


def file_sha(path):
    with path.open("rb") as stream:
        return digest_stream(stream)[0]


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        require(key not in result, f"duplicate JSON key: {key}")
        result[key] = value
    return result


def decode_json(data):
    return json.loads(data, object_pairs_hook=unique_object)


def write_json(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def safe_relative(name):
    require(isinstance(name, str) and name and "\\" not in name and "\0" not in name,
            "invalid relative path")
    path = PurePosixPath(name)
    require(not path.is_absolute() and path.as_posix() == name
            and all(part not in (".", "..") for part in path.parts), "unsafe relative path")
    return path


def check_elf(header):
    require(len(header) == 64 and header[:7] == b"\x7fELF\x02\x01\x01",
            "executable is not little-endian ELF64")
    require(struct.unpack_from("<H", header, 18)[0] == 62, "executable is not x86_64")
    require(struct.unpack_from("<H", header, 16)[0] in (2, 3), "ELF type is not executable")


def verify_archive(bundle, expected_sha):
    members = bundle.getmembers()
    require(1 < len(members) <= 10000, "invalid archive member count")
    entries = {}
    total = 0
    for item in members:
        safe_relative(item.name)
        require(item.isfile() and not item.issparse(), "only regular non-sparse files are allowed")
        require(item.name not in entries, "duplicate archive path")
        require(item.mode in (0o644, 0o755), "unexpected archive permission")
        require(0 <= item.size <= MAX_TOTAL_BYTES, "invalid archive member size")
        total += item.size
        entries[item.name] = item
    require(total <= MAX_TOTAL_BYTES, "archive exceeds unpacked size limit")
    roots = {PurePosixPath(name).parts[0] for name in entries}
    require(len(roots) == 1, "archive must have one root")
    root_name = next(iter(roots))
    require(re.fullmatch(r"soo-linux-tests-[1-9][0-9]*-[1-9][0-9]*", root_name), "invalid bundle root")
    manifest_name = root_name + "/manifest.json"
    require(manifest_name in entries and entries[manifest_name].size <= 16 * 1024**2,
            "manifest missing or oversized")
    with bundle.extractfile(entries[manifest_name]) as stream:
        manifest_bytes = stream.read()
    manifest = decode_json(manifest_bytes)
    require(manifest["schema"] == 1 and manifest["target"] == TARGET, "unsupported bundle schema/target")
    require(manifest["source_sha"] == expected_sha, "source SHA mismatch")
    root = Path("/tmp") / root_name
    require(manifest["root"] == str(root) and manifest["cwd"] == "source", "fixed paths differ")
    require(root_name == f"soo-linux-tests-{manifest['run_id']}-{manifest['run_attempt']}", "run identity differs")
    files = {}
    for record in manifest["files"]:
        path = safe_relative(record["path"])
        require(path.parts[0] in ("source", "target", "metadata"), "unexpected payload area")
        require(record["path"] not in files, "duplicate manifest path")
        require(re.fullmatch(r"[0-9a-f]{64}", record["sha256"]), "invalid file SHA256")
        require(type(record["bytes"]) is int and 0 <= record["bytes"] <= MAX_TOTAL_BYTES,
                "invalid file size")
        require(record["mode"] in ("0644", "0755") and type(record["elf"]) is bool, "invalid file metadata")
        files[record["path"]] = record
    require(set(entries) == {root_name + "/" + name for name in files} | {manifest_name},
            "missing or undeclared archive file")
    tests = manifest["tests"]
    require(tests and len({item["id"] for item in tests}) == len(tests), "empty/duplicate test targets")
    executable_paths = [manifest["product"], manifest["test_product"]] + [item["path"] for item in tests]
    require(len(set(executable_paths)) == len(executable_paths), "duplicate executable path")
    require(set(executable_paths) == {name for name, item in files.items() if item["elf"]},
            "executable declarations differ")
    require(manifest["product"].startswith(f"target/product/{TARGET}/release/"), "product directory differs")
    for name in executable_paths:
        area = "product" if name == manifest["product"] else "tests"
        require(name.startswith(f"target/{area}/{TARGET}/release/") and files[name]["mode"] == "0755",
                "executable outside expected release directory")
    for test in tests:
        artifact = test["cargo_artifact"]
        require(artifact["profile"]["test"] is True and artifact["executable"] == str(root / test["path"]),
                "test artifact identity mismatch")
        require(len(artifact["target"]["kind"]) == 1
                and test["id"] == artifact["target"]["kind"][0] + ":" + artifact["target"]["name"],
                "test target identity mismatch")
    for name, record in files.items():
        item = entries[root_name + "/" + name]
        require(item.size == record["bytes"] and item.mode == int(record["mode"], 8), "tar metadata mismatch")
        with bundle.extractfile(item) as stream:
            digest, size, header = digest_stream(stream)
        require(digest == record["sha256"] and size == record["bytes"], "file SHA256/size mismatch")
        if record["elf"]:
            check_elf(header)
    runner = files["source/tests/performance_ab/run_test_bundle.py"]
    require(file_sha(Path(__file__).resolve()) == runner["sha256"], "runner differs from bundled source")
    return root, manifest, manifest_bytes, entries


def materialize(bundle, root, manifest, manifest_bytes, entries, reuse):
    require(root.parent.resolve() == Path("/tmp"), "unexpected /tmp symlink")
    if reuse:
        require(root.is_dir() and not root.is_symlink(), "reuse root is not a real directory")
        require(root.stat().st_uid == os.getuid() and stat.S_IMODE(root.stat().st_mode) == 0o700,
                "reuse root owner/mode differs")
    else:
        root.mkdir(mode=0o700)  # Existing directories/symlinks are never overwritten.
        for name, member in entries.items():
            relative = PurePosixPath(name).relative_to(root.name)
            destination = root / relative
            destination.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            with bundle.extractfile(member) as source, destination.open("xb") as target:
                for block in iter(lambda: source.read(1024 * 1024), b""):
                    target.write(block)
            destination.chmod(member.mode)
    expected = {item["path"]: item for item in manifest["files"]}
    expected["manifest.json"] = {"sha256": hashlib.sha256(manifest_bytes).hexdigest(),
                                 "bytes": len(manifest_bytes), "mode": "0644", "elf": False}
    directories = {"."}
    for name in expected:
        directories.update(parent.as_posix() for parent in PurePosixPath(name).parents)
    actual_files = set()
    actual_directories = {"."}
    for directory, names, files in os.walk(root, followlinks=False):
        for name in names:
            path = Path(directory) / name
            require(not path.is_symlink() and path.is_dir()
                    and path.stat().st_uid == os.getuid() and stat.S_IMODE(path.stat().st_mode) == 0o700,
                    "unexpected payload directory owner/mode/type")
            actual_directories.add(path.relative_to(root).as_posix())
        for name in files:
            path = Path(directory) / name
            require(not path.is_symlink() and stat.S_ISREG(path.lstat().st_mode), "unexpected payload file type")
            relative = path.relative_to(root).as_posix()
            require(relative in expected, "undeclared extracted file")
            record = expected[relative]
            require(path.stat().st_nlink == 1 and path.stat().st_size == record["bytes"]
                    and stat.S_IMODE(path.stat().st_mode) == int(record["mode"], 8)
                    and file_sha(path) == record["sha256"], "extracted file identity differs")
            actual_files.add(relative)
    require(actual_files == set(expected) and actual_directories == directories, "extracted tree differs")


def live_group(group):
    members = []
    for entry in Path("/proc").iterdir():
        if not entry.name.isdecimal():
            continue
        try:
            fields = (entry / "stat").read_text().rsplit(")", 1)[1].split()
            if int(fields[2]) == group and fields[0] not in ("Z", "X"):
                members.append(int(entry.name))
        except (FileNotFoundError, ProcessLookupError):
            continue
    return members


def stop_group(process):
    """The child owns a new session; never signal the runner's or a service's group."""
    outcome = {"term_sent": False, "kill_sent": False, "remaining_live_pids": []}
    process.poll()
    try:
        os.killpg(process.pid, signal.SIGTERM)
        outcome["term_sent"] = True
    except ProcessLookupError:
        pass
    deadline = time.monotonic() + 2
    while time.monotonic() < deadline:
        process.poll()
        if not live_group(process.pid):
            break
        time.sleep(0.05)
    else:
        try:
            os.killpg(process.pid, signal.SIGKILL)
            outcome["kill_sent"] = True
        except ProcessLookupError:
            pass
    deadline = time.monotonic() + 5
    while time.monotonic() < deadline:
        process.poll()
        outcome["remaining_live_pids"] = live_group(process.pid)
        if process.returncode is not None and not outcome["remaining_live_pids"]:
            return outcome
        time.sleep(0.05)
    outcome["remaining_live_pids"] = live_group(process.pid)
    return outcome


def execute(command, cwd, env, directory, name, timeout):
    check_interrupted()
    started = time.monotonic()
    result = {"argv": command, "cwd": str(cwd), "timeout_seconds": timeout,
              "started_unix": time.time(), "timed_out": False, "cleanup_error": None}
    with (directory / f"{name}.stdout.txt").open("wb") as out, (directory / f"{name}.stderr.txt").open("wb") as err:
        try:
            process = subprocess.Popen(command, cwd=cwd, env=env, stdout=out, stderr=err, start_new_session=True)
        except OSError as error:
            result.update({"exit_code": None, "valid": False, "elapsed_seconds": time.monotonic() - started,
                           "launch_error": {"type": type(error).__name__, "errno": error.errno}})
            write_json(directory / f"{name}.json", result)
            return result
        interrupted = None
        try:
            deadline = started + timeout
            while True:
                check_interrupted()
                remaining = deadline - time.monotonic()
                if remaining <= 0:
                    raise subprocess.TimeoutExpired(command, timeout)
                try:
                    result["exit_code"] = process.wait(timeout=min(0.25, remaining))
                    break
                except subprocess.TimeoutExpired:
                    continue
        except subprocess.TimeoutExpired:
            result["timed_out"] = True
        except KeyboardInterrupt as error:
            interrupted = error
            result["interrupted"] = True
        finally:
            try:
                result["cleanup"] = stop_group(process)
                if result["cleanup"]["remaining_live_pids"] or process.poll() is None:
                    result["cleanup_error"] = "live_processes_after_cleanup_deadline"
            except (OSError, ValueError) as error:
                result["cleanup_error"] = type(error).__name__
            result["exit_code"] = process.poll()
            result["elapsed_seconds"] = time.monotonic() - started
    if TERMINATION_SIGNAL is not None:
        result["interrupted"] = True
    result["valid"] = (result["exit_code"] == 0 and not result["timed_out"]
                       and not result.get("interrupted") and result["cleanup_error"] is None)
    write_json(directory / f"{name}.json", result)
    if interrupted is not None:
        raise interrupted
    check_interrupted()
    return result


def interrupted_by_signal(number, _frame):
    # Defer raising until Popen has returned its PID and cleanup owns the group.
    global TERMINATION_SIGNAL
    TERMINATION_SIGNAL = number


def check_interrupted():
    if TERMINATION_SIGNAL is not None:
        raise KeyboardInterrupt(f"received signal {TERMINATION_SIGNAL}")


def test_summary(path):
    # The actual libtest summary format is also retained verbatim in run.stdout.txt.
    pattern = (r"^test result: (ok|FAILED)\. ([0-9]+) passed; ([0-9]+) failed; "
               r"([0-9]+) ignored; ([0-9]+) measured; ([0-9]+) filtered out(?:;.*)?$")
    matches = re.findall(pattern, path.read_text(encoding="utf-8"), flags=re.MULTILINE)
    if not matches:
        return None
    result = matches[-1]  # A test may print a captured child-harness summary first.
    return {"state": result[0], **dict(zip(("passed", "failed", "ignored", "measured", "filtered_out"),
                                          map(int, result[1:])))}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--sha256", required=True)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--results", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=600, help="per executable deadline, seconds")
    parser.add_argument("--total-timeout", type=int, default=7200)
    parser.add_argument("--target", action="append", default=[], help="exact manifest ID, e.g. test:config_flat")
    parser.add_argument("--ignored", action="store_true", help="only explicitly selected ignored tests")
    parser.add_argument("--exact-test", help="exact Rust test name; requires one --target")
    parser.add_argument("--reuse-root", action="store_true", help="verify and reuse the exact already-extracted tree")
    args = parser.parse_args()
    require(platform.system() == "Linux" and platform.machine() == "x86_64", "Linux x86_64 required")
    require(re.fullmatch(r"[0-9a-f]{64}", args.sha256) and re.fullmatch(r"[0-9a-f]{40}", args.source_sha),
            "full archive SHA256 and source SHA required")
    require(1 <= args.timeout <= 7200 and 1 <= args.total_timeout <= 86400, "invalid deadline")
    require(not args.ignored or args.target, "--ignored requires explicit --target selection")
    require(args.exact_test is None or args.exact_test and len(args.target) == 1,
            "--exact-test requires a nonempty name and exactly one --target")
    require(args.results.is_absolute() and not args.results.exists(), "results must be a new absolute directory")
    os.umask(0o077)
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, interrupted_by_signal)
    require(file_sha(args.archive) == args.sha256, "archive SHA256 mismatch")
    with tarfile.open(args.archive, "r:gz") as bundle:
        root, manifest, manifest_bytes, entries = verify_archive(bundle, args.source_sha)
        require(not args.results.resolve().is_relative_to(root), "results must be outside the fixed payload root")
        selected = [item for item in manifest["tests"] if not args.target or item["id"] in args.target]
        require(not args.target or len(args.target) == len(set(args.target))
                and {item["id"] for item in selected} == set(args.target), "unknown or duplicate target")
        materialize(bundle, root, manifest, manifest_bytes, entries, args.reuse_root)
    args.results.mkdir(mode=0o700)
    (args.results / "tmp").mkdir(mode=0o700)
    state = {"state": "running", "valid": False, "source_sha": args.source_sha,
             "archive_sha256": args.sha256, "manifest_sha256": hashlib.sha256(manifest_bytes).hexdigest(),
             "fixed_root": str(root), "selected_targets": [item["id"] for item in selected],
             "ignored_only": args.ignored, "exact_test": args.exact_test,
             "default_ignored_tests_excluded": not args.ignored, "doctests_included": False,
             "per_executable_timeout": args.timeout, "total_timeout": args.total_timeout, "results": []}
    write_json(args.results / "status.json", state)
    environment = os.environ.copy()
    # Child-helper triggers and production credentials must not leak into fixtures.
    for key in list(environment):
        if key.startswith("SOO_"):
            environment.pop(key)
    resource_keys = ("SOO_TEST_MIHOMO", "SOO_TEST_REDIS_URL", "SOO_TEST_REDIS_TIMEOUT_MS",
                     "SOO_TEST_DOH", "SOO_TEST_DOT", "SOO_TEST_DNS_NAME")
    if args.ignored:
        for key in resource_keys:
            if key in os.environ:
                environment[key] = os.environ[key]
    environment["TMPDIR"] = str(args.results / "tmp")
    environment["RUST_BACKTRACE"] = "1"
    environment["SOO_TEST_SUSTAINED_DIR"] = str(args.results / "sustained")
    deadline = time.monotonic() + args.total_timeout
    try:
        for index, test in enumerate(selected):
            check_interrupted()
            require(time.monotonic() < deadline, "total test deadline reached")
            directory = args.results / f"{index:02d}"
            directory.mkdir(mode=0o700)
            executable = str(root / test["path"])
            filters = ([args.exact_test, "--exact"] if args.exact_test is not None else []) + (["--ignored"] if args.ignored else [])
            listing = execute([executable, "--list", "--format", "terse"] + filters, root / manifest["cwd"],
                              environment, directory, "list", min(30, max(0.1, deadline - time.monotonic())))
            result = {"id": test["id"], "path": test["path"], "list": listing, "valid": False}
            state["results"].append(result)
            require(listing["cleanup_error"] is None, "listing process group cleanup failed")
            if listing["valid"]:
                names = [line.removesuffix(": test") for line in (directory / "list.stdout.txt").read_text(encoding="utf-8").splitlines()
                         if line.endswith(": test")]
                result["listed_test_names"] = names
                require(args.exact_test is None or names == [args.exact_test], "exact test selection is empty/ambiguous")
                require(not args.ignored or names, "ignored selection contains no tests")
                remaining = deadline - time.monotonic()
                require(remaining > 0, "total test deadline reached")
                result["run"] = execute([executable, "--test-threads=1", "--nocapture"] + filters,
                                        root / manifest["cwd"], environment, directory, "run",
                                        min(args.timeout, remaining))
                require(result["run"]["cleanup_error"] is None, "test process group cleanup failed")
                summary = test_summary(directory / "run.stdout.txt")
                result["summary"] = summary
                result["valid"] = (result["run"]["valid"] and summary is not None
                                   and summary["state"] == "ok" and summary["failed"] == 0
                                   and summary["measured"] == 0
                                   and summary["passed"] + summary["ignored"] == len(names))
                if args.ignored or args.exact_test is not None:
                    result["valid"] = result["valid"] and summary["passed"] == len(names) and summary["ignored"] == 0
            write_json(args.results / "status.json", state)
        check_interrupted()
        state["state"] = "complete"
        state["valid"] = len(state["results"]) == len(selected) and all(item["valid"] for item in state["results"])
    except (Exception, KeyboardInterrupt) as error:
        state["state"] = "failed"
        state["failure"] = {"type": type(error).__name__, "detail": str(error)}
    finally:
        state["finished_unix"] = time.time()
        write_json(args.results / "status.json", state)
    print(json.dumps({"status": str(args.results / "status.json"), "valid": state["valid"], "fixed_root": str(root)}))
    return 0 if state["valid"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
