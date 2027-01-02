#!/usr/bin/env python3
"""Linux-only rollback regression; no real service commands or proxy execution.

Run as root: python3 -I -B test_migration_rollback.py --core /absolute/soo-migrate.py
The real transaction, identity, file, cgroup, stop and rollback checks operate on
private synthetic files. Only system interfaces and source restoration are faked.
This is not a substitute for the separate systemd migration acceptance suite.
"""

import argparse
import contextlib
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import stat
import sys
import tempfile
from types import SimpleNamespace
from unittest.mock import patch


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


class Harness:
    """One private service pair, a controllable clock and explicit process epochs."""

    def __init__(self, core, directory, ready=False):
        self.core = core
        self.directory = directory
        self.proc = directory / "proc"
        self.cgroup = directory / "cgroup"
        self.proc.mkdir()
        self.cgroup.mkdir()
        (self.cgroup / "cgroup.controllers").write_text("cpu memory\n")
        (self.proc / "self" / "ns").mkdir(parents=True)
        (self.proc / "self" / "ns" / "net").symlink_to("net:[synthetic]")
        self.elapsed = 0.0
        self.sleeps = []
        self.commands = []
        self.validated = []
        self.restored = []
        self.source_checks = 0
        self.duplicate_checks = 0
        self.on_sleep = None
        self.on_intent = None
        self.on_disable = None
        self.on_identity = None
        self.stop_error = None
        self.stop_residual = None
        self.stop_result = "success"
        self.seen_groups = set()
        self.listener = {"transport": "tcp", "family": 4,
                         "address_hex": "0100007F", "port": 20111}
        self.sockets = [dict(self.listener)]
        self.binary = directory / "soo"
        self.config = directory / "soo.conf"
        self.unit_file = directory / "soo@test.service"
        # These are never executed. target_process validates their exact bytes,
        # path, inode, permissions and ownership through the production helpers.
        self.write_file(self.binary, b"synthetic-soo-binary\n", 0o755)
        self.write_file(self.config, b"node_id=42\n", 0o640, 501)
        self.write_file(self.unit_file, b"[Service]\nType=exec\n", 0o644)
        self.target_name = "soo@test.service"
        self.source_name = "soga@test.service"
        self.source = {"unit": self.source_name, "listeners": [dict(self.listener)],
                       "properties": {"UnitFileState": "enabled"}}
        self.item = {"instance": "test", "source": self.source,
                     "target_unit": self.target_name, "target_unit_path": str(self.unit_file),
                     "target_config": str(self.config), "target_environment": None,
                     "input_config": {"sha256": core.sha(self.config.read_bytes())},
                     "unit_sha256": core.sha(self.unit_file.read_bytes())}
        self.plan = {"instances": [self.item], "account": {"uid": 501, "gid": 501},
                     "target_binary": str(self.binary),
                     "binary": {"sha256": core.sha(self.binary.read_bytes())}}
        self.target = self.properties(self.target_name)
        self.target.update(FragmentPath=str(self.unit_file), Type="exec", User="soo", Group="soo",
                           KillMode="control-group", ExecStart="synthetic-start",
                           ExecStartPre="synthetic-check", UnitFileState="disabled")
        self.old = self.properties(self.source_name)
        self.old.update(ActiveState="inactive", SubState="dead", MainPID="0", UnitFileState="enabled")
        self.set_target(101, "a" * 32, 0)
        transaction = directory / "transaction"
        transaction.mkdir()
        harness = self

        class ObservedTransaction(core.Transaction):
            def intent(self, action, instance=None):
                super().intent(action, instance)
                if harness.on_intent is not None:
                    harness.on_intent(action)

        self.tx = ObservedTransaction(transaction, {
            "state": "applying", "events": [], "instances": {
                "test": {"source_touched": True, "ready": ready, "restored": False}}})
        self.tx.save()

    @staticmethod
    def write_file(path, data, mode, gid=0):
        path.write_bytes(data)
        path.chmod(mode)
        os.chown(path, 0, gid)

    def properties(self, unit):
        result = dict.fromkeys(self.core.PROPERTIES, "")
        result.update(Id=unit, LoadState="loaded", Result="success", NRestarts="0",
                      NeedDaemonReload="no", MainPID="0", ActiveState="inactive", SubState="dead")
        return result

    def group(self, name, pids):
        directory = self.cgroup / name.lstrip("/")
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "cgroup.procs").write_text("".join(str(pid) + "\n" for pid in pids))
        self.seen_groups.add(name)

    def process(self, pid, executable=None, argv=None, uid=501):
        directory = self.proc / str(pid)
        directory.mkdir(exist_ok=True)
        (directory / "ns").mkdir(exist_ok=True)
        for path, target in ((directory / "exe", executable or str(self.binary)),
                             (directory / "ns" / "net", "net:[synthetic]")):
            if path.is_symlink():
                path.unlink()
            path.symlink_to(target)
        fields = ["S"] + ["0"] * 18 + [str(pid * 100)]
        (directory / "stat").write_text(str(pid) + " (synthetic worker) " + " ".join(fields) + "\n")
        if argv is None:
            argv = [str(self.binary), "run", "--config", str(self.config)]
        (directory / "cmdline").write_bytes(b"\0".join(value.encode() for value in argv) + b"\0")
        (directory / "status").write_text("Uid:\t" + "\t".join([str(uid)] * 4) + "\n")

    def remove_process(self, pid):
        directory = self.proc / str(pid)
        if directory.exists():
            shutil.rmtree(directory)

    def set_target(self, pid, invocation, restarts, executable=None, group="/target"):
        previous = int(self.target["MainPID"])
        if previous and previous != pid:
            self.remove_process(previous)
            self.group(self.target["ControlGroup"], [])
        self.process(pid, executable=executable)
        self.group(group, [pid])
        self.target.update(ActiveState="active", SubState="running", MainPID=str(pid),
                           InvocationID=invocation, NRestarts=str(restarts), ControlGroup=group, Result="success")

    def zero_target(self, state="activating", substate="auto-restart", result="exit-code"):
        self.remove_process(int(self.target["MainPID"]))
        self.group(self.target["ControlGroup"], [])
        self.target.update(ActiveState=state, SubState=substate, MainPID="0", Result=result)
        self.sockets = []

    def start_old(self):
        self.process(301, executable="/synthetic/soga", uid=0)
        self.old.update(ActiveState="active", SubState="running", MainPID="301",
                        InvocationID="c" * 32, ControlGroup="/source")
        self.group("/source", [301])
        self.sockets = [dict(self.listener)]

    def systemd(self, unit):
        require(unit in (self.target_name, self.source_name), "unexpected_unit_query")
        return dict(self.target if unit == self.target_name else self.old)

    def sleep(self, seconds):
        require(seconds == 0.25, "unexpected_observation_step")
        self.elapsed += seconds
        self.sleeps.append(seconds)
        require(self.elapsed <= 16, "unbounded_identity_wait")
        if self.on_sleep is not None:
            self.on_sleep()

    def command(self, argv, **kwargs):
        require(len(argv) == 3 and argv[0] == self.core.SYSTEMCTL, "unexpected_command")
        action, unit = argv[1:]
        require(unit in (self.source_name, self.target_name), "unexpected_command_unit")
        intent = {"stop": "stop_service", "start": "restart_original_service",
                  "enable": "enable_service", "disable": "disable_service"}
        require(action in intent, "unexpected_command_action")
        state = json.loads((self.tx.path / "state.json").read_bytes())
        require(state["events"][-1]["action"] == intent[action], "command_without_durable_intent")
        self.commands.append({"action": action, "unit": unit, "pid": self.target["MainPID"]})
        if action == "stop":
            require(unit == self.target_name, "source_stop_during_rollback")
            if self.stop_error:
                raise self.core.MigrationError(self.stop_error)
            self.remove_process(int(self.target["MainPID"]))
            self.group(self.target["ControlGroup"], [202] if self.stop_residual == "cgroup" else [])
            self.target.update(ActiveState="inactive", SubState="dead", MainPID="0", Result=self.stop_result)
            if self.stop_residual != "listener":
                self.sockets = []
            if self.stop_residual == "forgotten_cgroup":
                self.group("/target", [202])
                self.target["ControlGroup"] = ""
        elif action == "start":
            require(unit == self.source_name, "target_start_during_rollback")
            require(self.target["MainPID"] == "0" and not self.sockets, "old_started_before_target_stopped")
            require(all(not self.core.cgroup_pids(name) for name in self.seen_groups),
                    "old_started_with_remaining_processes")
            self.start_old()
        else:
            props = self.target if unit == self.target_name else self.old
            props["UnitFileState"] = "enabled" if action == "enable" else "disabled"
            if self.on_disable is not None and action == "disable":
                self.on_disable()
        return SimpleNamespace(returncode=0, stdout=b"", stderr=b"")

    def source_unit(self, source):
        require(source is self.source, "wrong_source_checked")
        self.source_checks += 1
        return dict(self.old)

    def restore(self, item, process):
        require(item is self.item and process == self.core.proc_identity(301), "wrong_restored_process")
        require(self.old["MainPID"] == "301", "restore_without_old_process")
        self.restored.append(process["pid"])
        return self.source

    def duplicate_nodes(self, items):
        require(items == [self.item], "wrong_duplicate_scope")
        self.duplicate_checks += 1

    @contextlib.contextmanager
    def patched(self):
        original_identity = self.core.target_process

        def identity(item, plan, props):
            if self.on_identity is not None:
                self.on_identity(item, plan, props)
            result = original_identity(item, plan, props)
            self.validated.append(result["pid"])
            return result

        with contextlib.ExitStack() as stack:
            for name, value in (("PROC", self.proc), ("CGROUP", self.cgroup), ("CANCELLED", False),
                                ("systemd", self.systemd), ("command", self.command),
                                ("socket_table", lambda: list(self.sockets)),
                                ("source_unit_unchanged", self.source_unit),
                                ("restored_source", self.restore),
                                ("reject_duplicate_nodes", self.duplicate_nodes),
                                ("target_process", identity)):
                stack.enter_context(patch.object(self.core, name, value))
            stack.enter_context(patch.object(self.core.time, "monotonic", lambda: 1000 + self.elapsed))
            stack.enter_context(patch.object(self.core.time, "sleep", self.sleep))
            stack.enter_context(patch.object(self.core.signal, "signal", lambda *_: None))
            yield

    def rollback(self, expected=None):
        with self.patched():
            try:
                self.core.rollback_transaction(self.tx, self.plan)
            except self.core.MigrationError as error:
                require(expected is not None and error.args == ("rollback_incomplete",), "unexpected_rollback_error")
            else:
                require(expected is None, "rollback_incorrectly_succeeded")
            disk = json.loads((self.tx.path / "state.json").read_bytes())
            require(disk == self.tx.state, "transaction_not_persisted")
            if expected is None:
                require(disk["state"] == "rolled_back" and not disk["rollback_errors"], "rollback_state_incorrect")
                require(disk["instances"]["test"]["restored"] and not disk["instances"]["test"]["ready"],
                        "restored_progress_missing")
                require(self.target["UnitFileState"] == "disabled" and self.old["UnitFileState"] == "enabled",
                        "enable_states_not_restored")
                require(self.restored and self.source_checks >= 2, "source_not_revalidated")
            else:
                require(disk["state"] == "rollback_failed" and disk["rollback_errors"] == [
                    {"instance": "test", "reason": expected}], "wrong_rollback_failure")
                require(not any(c["action"] == "start" for c in self.commands), "old_started_after_failure")
                require(not disk["instances"]["test"]["restored"], "failure_marked_restored")
                if expected in ("target_stop_identity_deadline", "target_executable_mismatch",
                                "target_arguments_changed", "target_process_user_changed",
                                "target_process_tree_unexpected", "installed_file_changed",
                                "target_binary_changed", "file_untrusted", "rollback_io_error",
                                "old_and_target_overlap"):
                    require(not self.commands, "identity_failure_performed_mutation")
        return {"state": self.tx.state["state"], "reason": expected,
                "observation_seconds": self.elapsed, "commands": self.commands,
                "validated_pids": self.validated, "events": [e["action"] for e in self.tx.state["events"]]}


def scenarios(core, root):
    rows = []

    def trial(name, setup=None, expected=None, ready=False, verify=None):
        directory = root / name
        directory.mkdir()
        harness = Harness(core, directory, ready=ready)
        if setup:
            setup(harness)
        result = harness.rollback(expected)
        if verify:
            verify(harness)
        rows.append(dict(case=name, valid=True, **result))

    def transient(h):
        h.process(101, executable="/synthetic/systemd")
        h.on_sleep = lambda: h.process(101)

    trial("transient_executable", transient, verify=lambda h: require(
        h.elapsed == 0.25 and h.validated and h.commands[0]["pid"] == "101", "transient_not_observed"))

    def exit_to_zero(h):
        h.remove_process(101)
        h.on_sleep = lambda: h.zero_target()
        h.stop_result = "exit-code"

    trial("process_exit_to_auto_restart", exit_to_zero, verify=lambda h: require(
        h.elapsed == 0.25 and h.commands[0]["pid"] == "0", "exited_process_not_resampled"))

    def rotate_on_intent(h):
        def rotate(action):
            if action == "stop_service":
                h.on_intent = None
                h.set_target(102, "b" * 32, 1, group="/target-next")
        h.on_intent = rotate

    trial("restart_between_intent_and_stop", rotate_on_intent, verify=lambda h: require(
        len([e for e in h.tx.state["events"] if e["action"] == "stop_service"]) >= 2
        and [c["pid"] for c in h.commands if c["action"] == "stop"] == ["102"]
        and 102 in h.validated, "stale_identity_was_stopped"))
    trial("permanent_executable_mismatch", lambda h: h.process(101, executable="/synthetic/other"),
          "target_stop_identity_deadline", verify=lambda h: require(
              15 <= h.elapsed <= 15.25 and not h.commands, "identity_deadline_not_bounded"))
    trial("wrong_arguments", lambda h: h.process(101, argv=[str(h.binary), "check"]), "target_arguments_changed")
    trial("wrong_uid", lambda h: h.process(101, uid=0), "target_process_user_changed")
    trial("extra_process", lambda h: h.group("/target", [101, 202]), "target_process_tree_unexpected")
    trial("installed_binary_hash_drift", lambda h: h.binary.write_bytes(b"changed\n"), "installed_file_changed")
    trial("installed_binary_permission_drift", lambda h: h.binary.chmod(0o777), "file_untrusted")

    def live_hash_drift(h):
        def mutate(*_):
            h.on_identity = None
            h.binary.write_bytes(b"changed-after-file-check\n")
        h.on_identity = mutate

    trial("live_binary_hash_drift", live_hash_drift, "target_binary_changed")

    def missing_status(h):
        (h.proc / "101" / "status").unlink()

    trial("missing_status_live_process", missing_status, "rollback_io_error", verify=lambda h: require(
        not h.sleeps and not h.commands, "live_file_disappearance_was_retried"))

    def zero_nonempty(h):
        h.zero_target()
        h.group("/target", [202])

    trial("zero_pid_nonempty_cgroup", zero_nonempty, "service_stop_unconfirmed", verify=lambda h: require(
        not h.commands, "nonempty_cgroup_was_stopped_without_identity"))
    trial("zero_inactive_clean", lambda h: h.zero_target("inactive", "dead", "success"))
    trial("zero_failed_clean", lambda h: h.zero_target("failed", "failed", "exit-code"))
    trial("zero_starting_deadline", lambda h: h.zero_target("activating", "start", "success"),
          "target_stop_identity_deadline", verify=lambda h: require(
              15 <= h.elapsed <= 15.25 and not h.commands, "unconfirmed_zero_was_stopped"))
    for residual, reason in (("cgroup", "service_stop_unconfirmed"),
                             ("listener", "listener_release_unconfirmed"),
                             ("forgotten_cgroup", "service_stop_unconfirmed")):
        trial("stop_leaves_" + residual, lambda h, value=residual: setattr(h, "stop_residual", value), reason)
    trial("stop_command_failed", lambda h: setattr(h, "stop_error", "command_failed"), "command_failed")
    trial("stop_result_not_clean", lambda h: setattr(h, "stop_result", "timeout"), "service_stop_result_not_clean")

    def reappear_after_stop(h):
        def inject():
            h.on_disable = None
            h.group("/target", [202])
        h.on_disable = inject

    trial("cgroup_reappears_before_old_restart", reappear_after_stop, "service_stop_unconfirmed")
    trial("ready_identity_remains_strict", lambda h: h.process(101, executable="/synthetic/other"),
          "target_executable_mismatch", ready=True, verify=lambda h: require(
              not h.sleeps and not h.commands, "ready_identity_was_relaxed"))
    trial("ready_valid_target", ready=True)

    def already_running(h):
        h.zero_target("inactive", "dead", "success")
        h.start_old()

    trial("old_already_running", already_running, verify=lambda h: require(
        all(c["action"] not in ("stop", "start") for c in h.commands), "restored_old_was_restarted"))
    trial("old_and_new_overlap", lambda h: h.start_old(), "old_and_target_overlap")
    return rows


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
    st = args.core.stat()
    require(stat.S_ISREG(st.st_mode) and st.st_nlink == 1 and st.st_size <= 2 * 1024 * 1024, "core_file_required")
    digest = hashlib.sha256(args.core.read_bytes()).hexdigest()
    spec = importlib.util.spec_from_file_location("migration_rollback_core", args.core)
    core = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(core)
    with tempfile.TemporaryDirectory(prefix="soo-rollback-test-", dir="/run") as directory:
        rows = scenarios(core, Path(directory))
    require(hashlib.sha256(args.core.read_bytes()).hexdigest() == digest, "changed_core")
    print(json.dumps({"valid": True, "core_sha256": digest, "cases": rows,
                      "case_count": len(rows), "real_service_commands": 0}))


if __name__ == "__main__":
    main()
