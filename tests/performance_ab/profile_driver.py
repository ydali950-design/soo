"""Diagnostic-only four-process perf capture; never a formal throughput verdict."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import platform
import select
import signal
import subprocess
import sys
import threading
import time

sys.dont_write_bytecode = True
from profile_parse import ROLES, SYSCALLS, dump, file_sha, require, validate_formats


def checked_file(entry):
    require(set(entry) == {"path", "sha256"}, "file_identity_keys")
    path = Path(entry["path"])
    require(path.is_absolute() and path.is_file() and not path.is_symlink(), "file_identity_path")
    require(file_sha(path) == entry["sha256"], "file_identity_hash")
    return str(path)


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


def stop_group(child):
    child.poll()
    if child.returncode is not None and not live_group(child.pid):
        return
    for sig, seconds in ((signal.SIGTERM, 2), (signal.SIGKILL, 5)):
        try:
            os.killpg(child.pid, sig)
        except ProcessLookupError:
            pass
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            child.poll()
            if child.returncode is not None and not live_group(child.pid):
                return
            time.sleep(0.05)
    require(not live_group(child.pid), "child_group_cleanup_failed")
    child.wait(timeout=1)


def process_identity(ab, pid):
    root = Path("/proc") / str(pid)
    result = ab.process(pid)
    result.update(pid=pid, executable=os.readlink(root / "exe"),
                  executable_sha256=file_sha(root / "exe"),
                  affinity=sorted(os.sched_getaffinity(pid)))
    return result


def counters(pids):
    result = {}
    for name, pid in pids.items():
        root = Path("/proc") / str(pid)
        io = {key: int(value) for key, value in
              (line.split(":", 1) for line in (root / "io").read_text().splitlines())}
        tasks, disappeared = {}, []
        for task in (root / "task").iterdir():
            try:
                fields = (task / "stat").read_text().rsplit(")", 1)[1].split()
                status = dict(line.split(":", 1) for line in (task / "status").read_text().splitlines())
                scheduling = list(map(int, (task / "schedstat").read_text().split()))
                require(len(scheduling) == 3, "schedstat_field_count")
                tasks[task.name] = {"start_ticks": int(fields[19]),
                                    "runtime_ns": scheduling[0], "runqueue_wait_ns": scheduling[1],
                                    "timeslices": scheduling[2],
                                    "voluntary_ctxt_switches": int(status["voluntary_ctxt_switches"]),
                                    "nonvoluntary_ctxt_switches": int(status["nonvoluntary_ctxt_switches"])}
            except (FileNotFoundError, ProcessLookupError):
                disappeared.append(task.name)
        result[name] = {"io": io, "threads": tasks, "disappeared_while_reading": disappeared}
    return result


def load_runner(path):
    spec = importlib.util.spec_from_file_location("profile_ab_runner", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def meter_class(ab, settings, active):
    class ProfileMeter(ab.Meter):
        def __init__(self, pids):
            require(set(pids) == ROLES and len(set(pids.values())) == 4, "four_process_roles_required")
            direction = ("U", "D")[settings["phase"]]
            settings["phase"] += 1
            self.base = settings["current"] / (settings["mode"] + "-" + direction)
            self.identity = {name: process_identity(ab, pid) for name, pid in pids.items()}
            for name, item in self.identity.items():
                binary = settings["implementation"] if name == "server" else name
                if name == "target":
                    binary = "load"
                require(item["executable_sha256"] == settings["manifest"]["binaries"][binary]["sha256"],
                        "running_executable_identity")
            self.before = counters(pids)
            self.recorder = None
            self.profile_log = None
            self.control_write = self.ack_read = None
            self.closed = False
            self.thread = None
            self.finished = threading.Event()
            self.control_events = []
            active.append(self)
            cr, cw = os.pipe()
            ar, aw = os.pipe()
            self.control_write, self.ack_read = cw, ar
            command = [settings["binaries"]["perf"], "record", "--no-buildid-cache", "-o",
                       str(self.base.with_suffix(".data")), "-p", ",".join(str(p) for p in pids.values()),
                       "-D", "-1", "--control", f"fd:{cr},{aw}", "--clockid", "mono"]
            if settings["mode"] == "cpu":
                command += ["-e", "cpu-clock", "-F", "99", "--call-graph", "dwarf,8192", "-m", "256"]
            else:
                for call in SYSCALLS:
                    for kind in ("enter", "exit"):
                        command += ["-e", f"syscalls:sys_{kind}_{call}"]
                command += ["-c", "1", "-m", "4096"]
            try:
                self.profile_log = self.base.with_suffix(".stderr").open("w")
                self.recorder = subprocess.Popen(command, env=settings["env"], stdin=subprocess.DEVNULL,
                                                 stdout=subprocess.DEVNULL, stderr=self.profile_log,
                                                 pass_fds=(cr, aw), start_new_session=True)
                ab.CHILDREN.append(self.recorder)
            finally:
                os.close(cr)
                os.close(aw)
            self.command("enable")
            self.perf_before = ab.process(self.recorder.pid)
            self.controller_before = ab.process(os.getpid())
            super().__init__(pids)
            self.record = {"mode": settings["mode"], "direction": direction, "pids": pids,
                           "process_identity": self.identity, "command": command,
                           "source_sha": settings["manifest"]["source_sha"],
                           "binary_kind": settings["manifest"]["binary_kind"],
                           "control_events": self.control_events, "measurement_start_monotonic": self.started}
            dump(self.base.with_suffix(".identity.json"), self.record)

        def command(self, value):
            started = time.monotonic()
            os.write(self.control_write, (value + "\n").encode())
            reply = bytearray()
            deadline = started + 15
            while len(reply) < 5:
                remaining = deadline - time.monotonic()
                require(remaining > 0 and select.select([self.ack_read], [], [], remaining)[0],
                        "perf_control_deadline")
                block = os.read(self.ack_read, 5 - len(reply))
                require(block, "perf_control_closed")
                reply.extend(block)
            require(reply == b"ack\n\x00", "perf_control_ack")
            self.control_events.append({"command": value, "sent_monotonic": started,
                                        "ack_monotonic": time.monotonic()})

        def sample(self):
            try:
                while not self.finished.is_set():
                    self.rows.append({"elapsed": time.monotonic() - self.started,
                                      "processes": {name: ab.process(pid) for name, pid in self.pids.items()},
                                      "counters": counters(self.pids)})
                    self.finished.wait(0.25)
            except Exception as error:
                self.error = type(error).__name__

        def finish(self):
            result, rows = super().finish()
            measured_end = time.monotonic()
            self.command("disable")
            after = counters(self.pids)
            identity_after = {name: process_identity(ab, pid) for name, pid in self.pids.items()}
            for name, item in identity_after.items():
                for key in ("pid", "start_ticks", "executable", "executable_sha256", "affinity"):
                    require(item[key] == self.identity[name][key], "process_identity_changed")
            perf_after = ab.process(self.recorder.pid)
            controller_after = ab.process(os.getpid())
            self.command("stop")
            code = self.recorder.wait(timeout=30)
            self.record.update(measurement_end_monotonic=measured_end, control_events=self.control_events,
                               process_identity_after=identity_after, recorder_exit=code)
            dump(self.base.with_suffix(".identity.json"), self.record)
            dump(self.base.with_suffix(".counters.json"), {"before": self.before, "after": after,
                 "perf_before": self.perf_before, "perf_after": perf_after,
                 "controller_before": self.controller_before, "controller_after": controller_after,
                 "note": "thread counters are observed lower bounds when threads exit between samples"})
            self.close()
            require(code == 0 and self.base.with_suffix(".data").stat().st_size > 1024, "perf_record_failed")
            return result, rows

        def close(self):
            if self.closed:
                return
            self.finished.set()
            if self.thread is not None:
                self.thread.join(timeout=5)
                require(not self.thread.is_alive(), "sampler_cleanup_failed")
            if self.recorder is not None:
                stop_group(self.recorder)
            for name in ("control_write", "ack_read"):
                fd = getattr(self, name)
                if fd is not None:
                    os.close(fd)
                    setattr(self, name, None)
            if self.profile_log is not None:
                self.profile_log.close()
            self.closed = True
    return ProfileMeter


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("manifest", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("--mode", choices=("cpu", "io"), required=True)
    parser.add_argument("--protocol", choices=("vmess", "ssr"), required=True)
    parser.add_argument("--duration", type=int, default=10)
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--timeout", type=int, default=900)
    parser.add_argument("--tracefs", type=Path)
    args = parser.parse_args()
    require(sys.platform == "linux" and platform.machine() == "x86_64", "linux_x86_64_required")
    require(sys.flags.optimize == 0, "python_optimization_forbidden")
    require(1 <= args.duration <= 60 and 1 <= args.rounds <= 3 and 60 <= args.timeout <= 7200,
            "argument_range")
    manifest = json.loads(args.manifest.read_text())
    require(set(manifest) == {"schema", "source_sha", "binary_kind", "runner", "binaries", "perf_library_path"}
            and manifest["schema"] == 1, "manifest_keys")
    require(len(manifest["source_sha"]) == 40 and all(c in "0123456789abcdef" for c in manifest["source_sha"]),
            "source_sha")
    require(manifest["binary_kind"] in ("normal", "diagnostic"), "binary_kind")
    require(set(manifest["binaries"]) == {"soo", "soga", "mihomo", "load", "perf"}, "binary_keys")
    binaries = {key: checked_file(value) for key, value in manifest["binaries"].items()}
    runner = checked_file(manifest["runner"])
    env = dict(os.environ)
    env["LC_ALL"] = "C"
    if manifest["perf_library_path"] is not None:
        library = Path(manifest["perf_library_path"])
        require(library.is_absolute() and library.is_dir(), "perf_library_path")
        env["LD_LIBRARY_PATH"] = str(library)
    root = args.output.absolute()
    require(not root.exists() and not root.is_symlink(), "output_already_exists")
    os.umask(0o077)
    root.mkdir(mode=0o700)
    dump(root / "manifest.json", manifest)
    dump(root / "tool-files.json", {Path(__file__).name: file_sha(__file__),
                                   "profile_parse.py": file_sha(Path(__file__).with_name("profile_parse.py"))})
    state = {"state": "running", "diagnostic_only": True, "results": [], "cleanup_errors": [],
             "mode": args.mode, "protocol": args.protocol, "rounds": args.rounds,
             "duration_seconds": args.duration, "timeout_seconds": args.timeout}
    dump(root / "status.json", state)
    ab, active, original = None, [], {}
    try:
        if args.mode == "io":
            require(args.tracefs is not None and args.tracefs.is_absolute(), "tracefs_required")
            formats = {f"syscalls/sys_{kind}_{call}":
                       (args.tracefs / "events" / "syscalls" / f"sys_{kind}_{call}" / "format").read_text()
                       for kind in ("enter", "exit") for call in SYSCALLS}
            validate_formats(formats)
            dump(root / "tracepoint-formats.json", formats)
        dump(root / "environment.json", {"kernel": platform.release(), "machine": platform.machine(),
             "cpu_count": os.cpu_count(), "controller_affinity": sorted(os.sched_getaffinity(0)),
             "sched_schedstats": Path("/proc/sys/kernel/sched_schedstats").read_text().strip(),
             "perf_event_paranoid": Path("/proc/sys/kernel/perf_event_paranoid").read_text().strip()})
        ab = load_runner(runner)
        original = {"Meter": ab.Meter, "spawn": ab.spawn, "stop": ab.stop}

        def spawn(arguments, cwd, stdout, stderr):
            child = subprocess.Popen(arguments, cwd=cwd, stdin=subprocess.PIPE, stdout=stdout,
                                     stderr=stderr, text=True, start_new_session=True)
            ab.CHILDREN.append(child)
            return child

        ab.spawn, ab.stop = spawn, stop_group
        settings = {"mode": args.mode, "manifest": manifest, "binaries": binaries, "env": env}
        ab.Meter = meter_class(ab, settings, active)
        signal.alarm(args.timeout)
        with (root / "target.stderr").open("w") as error:
            target = ab.spawn([binaries["load"], "-mode", "target"], root, subprocess.PIPE, error)
            address = json.loads(target.stdout.readline())["address"]
            for iteration in range(args.rounds):
                order = ("soga", "soo") if iteration % 2 == 0 else ("soo", "soga")
                for implementation in order:
                    label = f"{args.protocol}-{iteration + 1}-{implementation}"
                    settings.update(current=root / label, phase=0, implementation=implementation)
                    state["current"] = label
                    dump(root / "status.json", state)
                    result = ab.run_case(root, binaries, args.protocol, implementation, label,
                                         args.duration, address, target.pid)
                    require(settings["phase"] == 2, "missing_direction")
                    state["results"].append(label)
                    result["diagnostic_only"] = True
                    dump(root / label / "result.json", result)
        state["data_complete"] = True
    except BaseException as error:
        state.update(state="failed", error_type=type(error).__name__, error=str(error))
    finally:
        signal.alarm(0)
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            signal.signal(sig, signal.SIG_IGN)
        for meter in active:
            try:
                meter.close()
            except Exception as error:
                state["cleanup_errors"].append(type(error).__name__ + ":" + str(error))
        if ab is not None:
            for child in reversed(ab.CHILDREN):
                try:
                    stop_group(child)
                except Exception as error:
                    state["cleanup_errors"].append(type(error).__name__ + ":" + str(error))
            for name, value in original.items():
                setattr(ab, name, value)
        state["state"] = "complete" if state.get("data_complete") and not state["cleanup_errors"] else "failed"
        state["finished_unix"] = time.time()
        dump(root / "status.json", state)
        files = {}
        for path in sorted(root.rglob("*")):
            require(not path.is_symlink(), "capture_symlink")
            if path.is_file():
                files[path.relative_to(root).as_posix()] = {"sha256": file_sha(path), "bytes": path.stat().st_size}
        dump(root / "capture-files.json", files)
    return 0 if state["state"] == "complete" else 1


if __name__ == "__main__":
    def interrupted(signum, _frame):
        raise RuntimeError("profile_interrupted_" + str(signum))
    for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP, signal.SIGALRM):
        signal.signal(number, interrupted)
    sys.exit(main())
