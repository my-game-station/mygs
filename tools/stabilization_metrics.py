#!/usr/bin/env python3
"""Read-only, bounded P0 measurement helpers. Output is JSON Lines.

Resource CPU percent uses one core as 100%; the first sample has no delta.
Timeline output intentionally excludes routing, errors and all other details.
"""
import argparse
from datetime import datetime, timezone
import json
import math
import os
from pathlib import Path
import re
import time


_TIMELINE = re.compile(
    r"^(?:[0-9T:.Z-]+ [A-Za-z0-9_.-]+\[[0-9]+\] launch )?"
    r"launch=(?P<launch>[A-Za-z0-9_-]{1,16}) "
    r"game=(?P<game>[A-Za-z0-9_-]{1,16}) "
    r"stage=(?P<stage>[a-z][a-z0-9_.-]{0,63}) "
    r"elapsed_ms=(?P<elapsed_ms>[0-9]{1,20}) "
    r"duration_ms=(?P<duration_ms>[0-9]{1,20})(?:\s|$)"
)


def parse_timeline(line):
    """Return only explicitly permitted fields from a launch timeline event."""
    match = _TIMELINE.match(line)
    if not match:
        return None
    row = match.groupdict()
    for key in ("elapsed_ms", "duration_ms"):
        row[key] = int(row[key])
    return row


def parse_stat(text):
    """Extract comm, CPU ticks, identity and RSS pages from Linux proc stat."""
    begin, end = text.find("("), text.rfind(")")
    if begin < 1 or end <= begin:
        raise ValueError("invalid process stat")
    fields = text[end + 1:].split()
    try:
        pid = int(text[:begin].strip())
        ticks = int(fields[11]) + int(fields[12])
        start, rss = int(fields[19]), int(fields[21])
    except (IndexError, ValueError):
        raise ValueError("invalid process stat") from None
    if min(pid, ticks, start, rss) < 0:
        raise ValueError("invalid process stat")
    comm = "".join(c if c.isprintable() else "?" for c in text[begin + 1:end])[:64]
    return pid, comm, ticks, start, rss


def sample_resources(pids, duration=30, interval=1, *, hz, page_size,
                     proc_root=Path("/proc"), clock=time.monotonic,
                     sleep=time.sleep, utcnow=lambda: datetime.now(timezone.utc)):
    """Sample only supplied PIDs; retire a PID after exit, reuse or read failure.

    hz and page_size come from sysconf in the CLI, and are explicit for fixtures.
    PSS is null if smaps_rollup is inaccessible. No process discovery or signals.
    Stop before every new read at the deadline, discarding incomplete snapshots.
    A read already in progress may finish after the deadline.
    """
    if not pids or any(type(pid) is not int or pid <= 0 for pid in pids):
        raise ValueError("at least one positive PID is required")
    if not math.isfinite(duration) or not 0 < duration <= 600:
        raise ValueError("duration must be finite, greater than 0 and at most 600 seconds")
    if not math.isfinite(interval) or not 0 < interval <= duration:
        raise ValueError("interval must be finite, greater than 0 and at most duration")
    if any(type(value) is not int or value <= 0 for value in (hz, page_size)):
        raise ValueError("CPU HZ and page size must be positive integers")
    active = dict.fromkeys(pids)
    started = clock()
    deadline = started + duration
    while active:
        for pid in list(active):
            now = clock()
            if now >= deadline:
                return
            elapsed = now - started
            row = {"pid": pid, "utc": utcnow().astimezone(timezone.utc).isoformat().replace("+00:00", "Z"),
                   "elapsed_s": elapsed}
            directory = Path(proc_root) / str(pid)
            try:
                if clock() >= deadline:
                    return
                observed, comm, ticks, start, rss = parse_stat((directory / "stat").read_text())
                if observed != pid:
                    raise ValueError("process identity mismatch")
                previous = active[pid]
                pss = None
                try:
                    if clock() >= deadline:
                        return
                    for line in (directory / "smaps_rollup").read_text().splitlines():
                        match = re.fullmatch(r"Pss:\s+([0-9]+) kB", line)
                        if match:
                            pss = int(match[1]) * 1024
                            break
                except OSError:
                    pass
                # Reject an exit/reuse during the cross-file read too.
                if clock() >= deadline:
                    return
                confirmed = parse_stat((directory / "stat").read_text())
                if confirmed[0] != pid or confirmed[3] != start or (previous and previous[0] != start):
                    row["status"] = "pid_reused"
                    del active[pid]
                else:
                    percent = None
                    if previous and now > previous[2] and ticks >= previous[1]:
                        percent = 100 * (ticks - previous[1]) / hz / (now - previous[2])
                    row.update(status="ok", comm=comm, starttime_ticks=start,
                               rss_bytes=rss * page_size, pss_bytes=pss, cpu_percent=percent)
                    active[pid] = start, ticks, now
            except FileNotFoundError:
                row["status"] = "exited"
                del active[pid]
            except (OSError, ValueError):
                row["status"] = "unavailable"
                del active[pid]
            yield row
        remaining = deadline - clock()
        if not active or remaining <= 0:
            break
        sleep(min(interval, remaining))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    timeline = commands.add_parser("timeline", help="export allowlisted timing fields")
    timeline.add_argument("--log", required=True, type=Path)
    resources = commands.add_parser("resources", help="sample explicitly selected process IDs")
    resources.add_argument("--pid", required=True, action="append", type=int)
    resources.add_argument("--duration", type=float, default=30, help="seconds, greater than 0, at most 600")
    resources.add_argument("--interval", type=float, default=1, help="seconds, greater than 0, at most duration")
    args = parser.parse_args(argv)
    try:
        if args.command == "resources":
            for row in sample_resources(args.pid, args.duration, args.interval,
                                        hz=os.sysconf("SC_CLK_TCK"), page_size=os.sysconf("SC_PAGE_SIZE")):
                print(json.dumps(row), flush=True)
        else:
            with args.log.open(encoding="utf-8", errors="replace") as log:
                for line in log:
                    row = parse_timeline(line)
                    if row is not None:
                        print(json.dumps(row))
    except ValueError as error:
        parser.error(str(error))
    except OSError:
        parser.error("could not read the selected log")


if __name__ == "__main__":
    main()
