#!/usr/bin/env python3
"""Compile on GitHub Linux; never invoke a product or test executable."""

import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import platform
import re
import shutil
import struct
import subprocess
import tarfile
import time


TARGET = "x86_64-unknown-linux-gnu"
TOOLCHAIN = "1.96.0"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha256(path):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for block in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def output(command, cwd, env=None):
    return subprocess.check_output(command, cwd=cwd, env=env, text=True).strip()


def json_file(path, value):
    path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")


def relative_file(path, root):
    require(path.is_file() and not path.is_symlink(), f"not a regular file: {path}")
    return path.resolve().relative_to(root).as_posix()


def check_elf(path):
    with path.open("rb") as stream:
        header = stream.read(64)
    require(len(header) == 64 and header[:7] == b"\x7fELF\x02\x01\x01",
            f"not little-endian ELF64: {path}")
    require(struct.unpack_from("<H", header, 18)[0] == 62, f"not x86_64: {path}")
    require(struct.unpack_from("<H", header, 16)[0] in (2, 3), f"not executable ELF: {path}")


def cargo_messages(path):
    messages = []
    for line in path.read_text(encoding="utf-8").splitlines():
        if line.startswith("{"):
            messages.append(json.loads(line))
    require(any(item.get("reason") == "build-finished" and item.get("success") is True
                for item in messages), f"missing successful Cargo build-finished: {path}")
    return messages


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source-sha", required=True)
    parser.add_argument("--run-id", required=True)
    parser.add_argument("--run-attempt", required=True)
    parser.add_argument("--output-dir", type=Path, required=True)
    args = parser.parse_args()
    require(platform.system() == "Linux" and platform.machine() == "x86_64", "Linux x86_64 required")
    require(re.fullmatch(r"[0-9a-f]{40}", args.source_sha), "full source SHA required")
    require(re.fullmatch(r"[1-9][0-9]*", args.run_id), "invalid run ID")
    require(re.fullmatch(r"[1-9][0-9]*", args.run_attempt), "invalid run attempt")
    os.umask(0o077)
    checkout = Path(output(["git", "rev-parse", "--show-toplevel"], Path.cwd())).resolve()
    require(output(["git", "rev-parse", "HEAD"], checkout) == args.source_sha, "checkout SHA differs")
    require(not output(["git", "status", "--porcelain", "--untracked-files=all"], checkout),
            "checkout must be clean")
    root = Path(f"/tmp/soo-linux-tests-{args.run_id}-{args.run_attempt}")
    require(root.parent.resolve() == Path("/tmp"), "unexpected /tmp symlink")
    root.mkdir(mode=0o700)  # Never reuse a prior build's embedded paths or binaries.
    source = root / "source"
    source.mkdir(mode=0o700)
    evidence = root / "metadata"
    evidence.mkdir(mode=0o700)
    paths = []
    source_entries = subprocess.check_output(["git", "ls-files", "--stage", "-z"], cwd=checkout)
    for entry in source_entries.decode("utf-8").split("\0"):
        if not entry:
            continue
        fields, name = entry.split("\t", 1)
        mode, blob, stage = fields.split()
        relative = PurePosixPath(name)
        require(stage == "0" and mode in ("100644", "100755"), "unsupported source entry")
        require(not relative.is_absolute() and name == relative.as_posix()
                and ".." not in relative.parts and "\\" not in name, "unsafe source path")
        original = checkout / name
        require(not original.is_symlink() and original.is_file(), "source must be regular")
        destination = source / name
        destination.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
        shutil.copyfile(original, destination)
        destination.chmod(int(mode[-3:], 8))
        paths.append(destination)
    environment = os.environ.copy()
    # No inherited profile/Rust flags or runner reuse may change this build silently.
    for key in list(environment):
        if key in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER") \
                or key.startswith("CARGO_PROFILE_"):
            environment.pop(key)
    environment.update({"CARGO_TARGET_DIR": str(root / "target/tests"), "CARGO_TERM_COLOR": "never",
                        "AWS_LC_SYS_USE_SYSTEM": "0", "RUSTFLAGS": ""})
    cargo = ["cargo", f"+{TOOLCHAIN}"]
    commands = []
    stage_resources = {}
    jobs = environment.get("CARGO_BUILD_JOBS")
    parallelism = {
        "CARGO_BUILD_JOBS": jobs if jobs is None or re.fullmatch(r"-?[0-9]{1,10}", jobs) else "redacted",
        "cpu_count": os.cpu_count(),
        "affinity_cpu_count": len(os.sched_getaffinity(0)),
    }

    def capture(name, command):
        commands.append({"argv": command, "cwd": str(source),
                         "CARGO_TARGET_DIR": environment["CARGO_TARGET_DIR"]})
        stdout = evidence / f"{name}.jsonl"
        stderr = evidence / f"{name}.stderr.txt"
        with stdout.open("wb") as out, stderr.open("wb") as err:
            started = time.monotonic_ns()
            with subprocess.Popen(command, cwd=source, env=environment, stdout=out, stderr=err) as child:
                try:
                    _, status, usage = os.wait4(child.pid, 0)
                except BaseException:
                    child.kill()
                    raise
                # wait4 already reaped this command. Popen must not wait for it again.
                child.returncode = os.waitstatus_to_exitcode(status)
                elapsed_ns = time.monotonic_ns() - started
                if child.returncode:
                    raise subprocess.CalledProcessError(child.returncode, command)
        stage_resources[name] = {"command_index": len(commands) - 1, "elapsed_ns": elapsed_ns,
                                 "user_cpu_seconds": usage.ru_utime, "system_cpu_seconds": usage.ru_stime,
                                 "max_rss_kib": usage.ru_maxrss}
        paths.extend((stdout, stderr))
        return stdout

    metadata_path = capture("cargo-metadata", cargo + ["metadata", "--locked", "--no-deps", "--format-version=1"])
    metadata = json.loads(metadata_path.read_text(encoding="utf-8"))
    packages = [item for item in metadata["packages"] if item["manifest_path"] == str(source / "Cargo.toml")]
    require(len(packages) == 1 and packages[0]["name"] == "soo", "unexpected root package")
    package = packages[0]
    common = ["--release", "--locked", "--target", TARGET, "--message-format=json"]
    test_path = capture("test-build", cargo + ["test", "--no-run"] + common)
    test_messages = cargo_messages(test_path)
    test_products = [item for item in test_messages
                     if item.get("reason") == "compiler-artifact" and item["package_id"] == package["id"]
                     and item["target"]["kind"] == ["bin"] and item["target"]["name"] == "soo"
                     and item["executable"] and not item["profile"]["test"]]
    require(len(test_products) == 1, "missing unique CARGO_BIN_EXE_soo artifact")
    test_product = Path(test_products[0]["executable"])
    # Test dependencies may unify different features. The deliverable product gets
    # a separate target directory and a normal release build after test compilation.
    environment["CARGO_TARGET_DIR"] = str(root / "target/product")
    release_path = capture("release-build", cargo + ["build"] + common)
    release_artifacts = [item for item in cargo_messages(release_path)
                         if item.get("reason") == "compiler-artifact" and item["package_id"] == package["id"]
                         and item["target"]["kind"] == ["bin"] and item["target"]["name"] == "soo"
                         and item["executable"] and not item["profile"]["test"]]
    require(len(release_artifacts) == 1, "missing unique release soo artifact")
    product = Path(release_artifacts[0]["executable"])
    tests = []
    executables = {relative_file(product, root), relative_file(test_product, root)}
    require(len(executables) == 2, "product and test product must be distinct")
    for item in test_messages:
        if item.get("reason") != "compiler-artifact" or item["package_id"] != package["id"] \
                or not item["executable"] or not item["profile"]["test"]:
            continue
        path = Path(item["executable"])
        relative = relative_file(path, root)
        require(relative.startswith(f"target/tests/{TARGET}/release/"), "unexpected executable location")
        require(relative not in executables, "duplicate executable")
        require(len(item["target"]["kind"]) == 1, "ambiguous Cargo target kind")
        executables.add(relative)
        paths.append(path)
        tests.append({"id": item["target"]["kind"][0] + ":" + item["target"]["name"],
                      "path": relative, "cargo_artifact": item})
    expected = {item["kind"][0] + ":" + item["name"] for item in package["targets"]
                if item["test"] and item["kind"] in (["lib"], ["bin"], ["test"])}
    require(expected and len(tests) == len(expected) and {item["id"] for item in tests} == expected,
            "compiled test targets do not match Cargo metadata")
    cli_tests = [item for item in tests if item["id"] == "test:config_flat"]
    require(len(cli_tests) == 1 and str(test_product).encode("utf-8")
            in (root / cli_tests[0]["path"]).read_bytes(),
            "config_flat ELF does not contain the declared CARGO_BIN_EXE_soo path")
    paths.extend((product, test_product))
    toolchain = {"rustc": output(["rustc", f"+{TOOLCHAIN}", "-vV"], source, environment),
                 "cargo": output(cargo + ["-Vv"], source, environment),
                 "cc": output(["cc", "--version"], source, environment),
                 "readelf": output(["readelf", "--version"], source, environment)}
    require(toolchain["rustc"].startswith(f"rustc {TOOLCHAIN} "), "unexpected rustc release")
    elf_metadata = {}
    for relative in sorted(executables):
        path = root / relative
        check_elf(path)
        path.chmod(0o755)
        elf_metadata[relative] = output(["readelf", "--wide", "-h", "-l", "-d", "-V", str(path)], source)
    build = {"source_sha": args.source_sha, "source_tree": output(["git", "rev-parse", "HEAD^{tree}"], checkout),
             "commands": commands, "toolchain": toolchain,
             "resources": {"parallelism": parallelism, "stages": stage_resources},
             "environment": {key: environment[key] for key in ("CARGO_TARGET_DIR", "CARGO_TERM_COLOR", "AWS_LC_SYS_USE_SYSTEM", "RUSTFLAGS")},
             "profile_source": "source/Cargo.toml", "target": TARGET,
             "product_artifact": release_artifacts[0], "test_product_artifact": test_products[0],
             "embedded_path_checks": {"test:config_flat": {"CARGO_BIN_EXE_soo": str(test_product), "found_in_elf": True}},
             "test_profile": "release", "tests_executed_on_build_host": False,
             "product_executed_on_build_host": False, "test_names_discovered_on_build_host": False}
    for name, value in (("build.json", build), ("elf.json", elf_metadata)):
        path = evidence / name
        json_file(path, value)
        paths.append(path)
    files = []
    for path in sorted(paths):
        relative = relative_file(path, root)
        files.append({"path": relative, "sha256": sha256(path), "bytes": path.stat().st_size,
                      "mode": "0755" if relative in executables or path.stat().st_mode & 0o111 else "0644",
                      "elf": relative in executables})
    require(len(files) == len({entry["path"] for entry in files}), "duplicate manifest file")
    manifest = {"schema": 1, "source_sha": args.source_sha, "source_tree": build["source_tree"],
                "target": TARGET, "run_id": args.run_id, "run_attempt": args.run_attempt,
                "root": str(root), "cwd": "source", "product": relative_file(product, root),
                "test_product": relative_file(test_product, root),
                "tests": sorted(tests, key=lambda entry: entry["id"]), "files": files,
                "build_metadata": "metadata/build.json", "elf_metadata": "metadata/elf.json",
                "doctests": {"included": False, "reason": "cargo test --no-run does not bundle rustdoc tests"},
                "runtime_requirements": ["Linux x86_64 with compatible GNU dynamic loader/libraries; see metadata/elf.json",
                                         "Python 3.10+ for this runner; no Rust/gcc needed by default non-ignored tests",
                                         "fixed root and source cwd preserve CARGO_BIN_EXE_soo and relative examples",
                                         "ignored tests require explicit selection and separate synthetic Mihomo/Redis resources",
                                         "runtime_mihomo metadata currently invokes real rustc -vV and git rev-parse HEAD; source snapshot has no .git"]}
    json_file(root / "manifest.json", manifest)
    require(output(["git", "rev-parse", "HEAD"], checkout) == args.source_sha
            and not output(["git", "status", "--porcelain", "--untracked-files=all"], checkout),
            "checkout changed during compilation")
    require(args.output_dir.is_absolute(), "absolute output directory required")
    args.output_dir.mkdir(mode=0o700)
    archive = args.output_dir / f"soo-linux-tests-{args.source_sha}-{args.run_id}-{args.run_attempt}.tar.gz"
    with tarfile.open(archive, "w:gz", format=tarfile.PAX_FORMAT) as bundle:
        for entry in [{"path": "manifest.json", "mode": "0644"}] + files:
            path = root / entry["path"]
            info = bundle.gettarinfo(str(path), arcname=root.name + "/" + entry["path"])
            require(info.isfile(), "archive members must be regular files")
            info.uid = info.gid = 0
            info.uname = info.gname = ""
            info.mode = int(entry["mode"], 8)
            with path.open("rb") as stream:
                bundle.addfile(info, stream)
    archive.with_suffix(archive.suffix + ".sha256").write_text(f"{sha256(archive)}  {archive.name}\n", encoding="ascii")
    shutil.copyfile(source / "tests/performance_ab/run_test_bundle.py", args.output_dir / "run_test_bundle.py")
    print(json.dumps({"archive": str(archive), "sha256": sha256(archive), "fixed_root": str(root),
                      "source_sha": args.source_sha, "test_executables": len(tests), "tests_executed": False}))


if __name__ == "__main__":
    main()
