"""Pure parsers for the explicitly recorded Linux perf format (no product code)."""
import collections
from decimal import Decimal
import hashlib
import json
from pathlib import Path
import re
import shlex

SYSCALLS = ("read", "write", "readv", "writev", "sendto", "recvfrom", "sendmsg", "recvmsg")
ROLES = {"server", "mihomo", "target", "load"}
# These names and print formats were read from Linux 6.1 tracefs and a real
# synthetic perf script probe. A different format is rejected, never guessed.
ENTER_FIELDS = {
    "read": ("fd", "buf", "count"), "write": ("fd", "buf", "count"),
    "readv": ("fd", "vec", "vlen"), "writev": ("fd", "vec", "vlen"),
    "sendto": ("fd", "buff", "len", "flags", "addr", "addr_len"),
    "recvfrom": ("fd", "ubuf", "size", "flags", "addr", "addr_len"),
    "sendmsg": ("fd", "msg", "flags"), "recvmsg": ("fd", "msg", "flags"),
}
LENGTH_FIELDS = {"read": "count", "write": "count", "sendto": "len", "recvfrom": "size"}
WRITES = {"write", "writev", "sendto", "sendmsg"}
HEADER = re.compile(r"^\s*(.*?)\s+(\d+)/(\d+)\s+(\d+\.\d+):\s+(cpu-clock|syscalls:sys_(?:enter|exit)_\w+):\s*(.*?)\s*$")
STACK = re.compile(r"^\s*[0-9a-f]+ (.+) \((.+)\)\s*$")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def file_sha(path):
    digest = hashlib.sha256()
    with Path(path).open("rb") as source:
        for block in iter(lambda: source.read(1024 * 1024), b""):
            digest.update(block)
    return digest.hexdigest()


def dump(path, data):
    path = Path(path)
    temporary = path.with_suffix(path.suffix + ".tmp")
    temporary.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    temporary.replace(path)


def validate_formats(formats):
    expected = {f"syscalls/sys_{kind}_{call}" for kind in ("enter", "exit") for call in SYSCALLS}
    require(set(formats) == expected, "tracepoint_format_keys")
    for call in SYSCALLS:
        enter = formats[f"syscalls/sys_enter_{call}"]
        template = ", ".join(f"{key}: 0x%08lx" for key in ENTER_FIELDS[call])
        require(f'print fmt: "{template}",' in enter, "tracepoint_enter_print_format")
        for key in ENTER_FIELDS[call]:
            require(re.search(r"field:[^;]*\b" + key + r";\s*offset:\d+;\s*size:8;", enter),
                    "tracepoint_enter_field_layout")
        exit_format = formats[f"syscalls/sys_exit_{call}"]
        require('print fmt: "0x%lx", REC->ret' in exit_format
                and re.search(r"field:long ret;\s*offset:\d+;\s*size:8;\s*signed:1;", exit_format),
                "tracepoint_exit_format")


def lost_samples(report):
    values = re.findall(r"Total Lost Samples: (\d+)", report)
    require(len(values) == 1, "missing_or_ambiguous_lost_count")
    return int(values[0])


def validate_perf_header(text, identity):
    commands = [line.removeprefix("# cmdline : ").strip() for line in text.splitlines()
                if line.startswith("# cmdline : ")]
    require(len(commands) == 1, "perf_header_command_missing")
    command = shlex.split(commands[0])
    require(command == identity["command"], "perf_header_command_differs")
    require(command.count("-p") == 1 and command[command.index("-p") + 1]
            == ",".join(str(pid) for pid in identity["pids"].values()), "perf_header_pid_selection")
    events = {}
    for line in text.splitlines():
        if not line.startswith("# event : name = "):
            continue
        name = line.removeprefix("# event : name = ").split(",", 1)[0]
        require(name not in events, "perf_header_duplicate_event")
        require(re.search(r", inherit = 1(?:,|$)", line), "perf_header_thread_inheritance_disabled")
        events[name] = {"inherit": True, "header": line}
    expected = {"cpu-clock"} if identity["mode"] == "cpu" else {
        f"syscalls:sys_{kind}_{call}" for kind in ("enter", "exit") for call in SYSCALLS}
    # Both real probe headers include perf's task/mmap bookkeeping event.
    require(set(events) == expected | {"dummy:HG"}, "perf_header_event_set")
    selected = [command[index + 1] for index, value in enumerate(command) if value == "-e"]
    require(len(selected) == len(expected) and set(selected) == expected, "perf_requested_event_set")
    return events


def parse_io(lines, pids, output=None):
    """Pair by TGID/TID. Boundary entries/exits are not relabelled as lost samples.

    output, when supplied, receives every paired call as JSONL. All process I/O
    is counted: an fd is not claimed to be a network socket without fd evidence.
    """
    names = {pid: name for name, pid in pids.items()}
    require(len(names) == len(pids), "duplicate_pid_roles")
    counts = {name: {} for name in pids}
    pending, seen, previous = {}, set(), {}
    errors, boundary_exits = collections.Counter(), collections.Counter()
    timestamp_digits = set()
    events, paired = 0, 0
    for number, line in enumerate(lines, 1):
        if not line.strip():
            continue
        match = HEADER.fullmatch(line.rstrip("\n"))
        if not match or not match[5].startswith("syscalls:"):
            errors["unparsed_line"] += 1
            continue
        pid, tid = int(match[2]), int(match[3])
        if pid not in names:
            errors["unmapped_pid"] += 1
            continue
        kind, call = match[5].removeprefix("syscalls:sys_").split("_", 1)
        if call not in SYSCALLS:
            errors["unexpected_syscall"] += 1
            continue
        events += 1
        key = (pid, tid)
        stamp = int(Decimal(match[4]) * 1_000_000_000)
        timestamp_digits.add(len(match[4].split(".", 1)[1]))
        if stamp < previous.get(key, stamp):
            errors["thread_time_reversed"] += 1
        previous[key] = stamp
        row = counts[names[pid]].setdefault(call, {
            "enter_calls": 0, "exit_calls": 0, "paired_calls": 0,
            "positive_calls": 0, "positive_bytes": 0, "zero": 0,
            "negative": collections.Counter(), "positive_sizes": collections.Counter(),
            "requested_sizes": collections.Counter(), "known_request_calls": 0,
            "unknown_request_calls": 0, "short_writes": 0, "short_reads": 0,
            "paired_duration_ns": 0,
        })
        if kind == "enter":
            fields = match[6].split(", ")
            pattern = r"([a-z_]+): (0x[0-9a-f]+)"
            parsed = [re.fullmatch(pattern, item) for item in fields]
            if not all(parsed) or tuple(item[1] for item in parsed) != ENTER_FIELDS[call]:
                errors["unparsed_enter"] += 1
                continue
            values = {item[1]: int(item[2], 16) for item in parsed}
            if key in pending:
                errors["entry_before_previous_exit"] += 1
            pending[key] = {"pid": pid, "tid": tid, "role": names[pid], "syscall": call,
                            "enter_ns": stamp, "fd": values["fd"],
                            "requested_bytes": values.get(LENGTH_FIELDS.get(call)),
                            "vector_length_unobserved": call not in LENGTH_FIELDS}
            row["enter_calls"] += 1
        else:
            if not re.fullmatch(r"0x[0-9a-f]+", match[6]):
                errors["unparsed_exit"] += 1
                continue
            value = int(match[6], 16)
            if value >= 1 << 63:
                value -= 1 << 64
            row["exit_calls"] += 1
            if value > 0:
                row["positive_calls"] += 1
                row["positive_bytes"] += value
                row["positive_sizes"][value] += 1
            elif value == 0:
                row["zero"] += 1
            else:
                row["negative"][value] += 1
            start = pending.pop(key, None)
            if start is None:
                if key not in seen:
                    boundary_exits[f"{names[pid]}/{call}"] += 1
                else:
                    errors["interior_exit_without_entry"] += 1
            elif start["syscall"] != call:
                errors["entry_exit_syscall_mismatch"] += 1
            else:
                paired += 1
                row["paired_calls"] += 1
                wanted = start["requested_bytes"]
                short = wanted is not None and 0 < value < wanted
                if wanted is None:
                    row["unknown_request_calls"] += 1
                else:
                    row["known_request_calls"] += 1
                    row["requested_sizes"][wanted] += 1
                    # recvfrom with MSG_TRUNC may report the full datagram length;
                    # do not infer corruption or a short write from read semantics.
                    if call in WRITES and value > wanted:
                        errors["write_return_exceeds_request"] += 1
                row["short_writes" if call in WRITES else "short_reads"] += int(short)
                row["paired_duration_ns"] += stamp - start["enter_ns"]
                if output is not None:
                    output.write(json.dumps(dict(start, exit_ns=stamp, returned_bytes=value,
                                                 short_write=short if call in WRITES and wanted is not None else None)) + "\n")
        seen.add(key)
    boundary_entries = collections.Counter(f"{entry['role']}/{entry['syscall']}" for entry in pending.values())
    for role in counts.values():
        for row in role.values():
            for field in ("negative", "positive_sizes", "requested_sizes"):
                row[field] = sorted(row[field].items())
    unknown = sum(row["unknown_request_calls"] for role in counts.values() for row in role.values())
    boundary = sum(boundary_exits.values()) + len(pending)
    return {"counts": counts, "events": events, "paired_calls": paired,
            "errors": dict(errors), "boundary_exit_without_entry": dict(boundary_exits),
            "boundary_entry_without_exit": dict(boundary_entries),
            "observed_tids": {role: sorted(tid for pid, tid in seen if names[pid] == role) for role in pids},
            "perf_timestamp_fraction_digits": sorted(timestamp_digits),
            "timestamp_note": "ns fields convert printed timestamps; no precision beyond the printed fraction",
            "requested_length_coverage_complete": unknown == 0 and boundary == 0,
            "unknown_vector_request_calls": unknown,
            "valid": events > 0 and paired > 0 and not errors,
            "scope": "all I/O by selected processes; fd socket classification is not measured"}


def parse_cpu(lines, pids):
    names = {pid: name for name, pid in pids.items()}
    require(len(names) == len(pids), "duplicate_pid_roles")
    counts = {name: {"samples": 0, "empty_stacks": 0, "leaf": collections.Counter(),
                     "inclusive": collections.Counter()} for name in pids}
    current, stack = None, []
    errors = collections.Counter()

    def finish():
        if current is None:
            return
        row = counts[current]
        row["samples"] += 1
        if not stack:
            row["empty_stacks"] += 1
        else:
            row["leaf"][stack[0]] += 1
            for frame in set(stack):
                row["inclusive"][frame] += 1

    for line in lines:
        if not line.strip():
            continue
        header = HEADER.fullmatch(line.rstrip("\n"))
        if header:
            finish()
            current, stack = None, []
            if header[5] != "cpu-clock" or int(header[2]) not in names:
                errors["unexpected_event_or_pid"] += 1
            else:
                current = names[int(header[2])]
            continue
        frame = STACK.fullmatch(line.rstrip("\n"))
        if frame and current is not None:
            stack.append(frame[2] + "!" + frame[1])
        else:
            errors["unparsed_line"] += 1
    finish()
    for row in counts.values():
        for field in ("leaf", "inclusive"):
            row[field] = row[field].most_common()
    return {"counts": counts, "errors": dict(errors),
            "valid": sum(row["samples"] for row in counts.values()) > 0 and not errors,
            "all_roles_sampled": all(row["samples"] for row in counts.values())}
