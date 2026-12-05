#!/usr/bin/env python3
"""Summarize Postline P0 diagnostic logs; optionally sample a running process."""
import argparse
import re
import statistics
import time
from collections import defaultdict
from pathlib import Path

PREFIX = re.compile(r"POSTLINE_PERF (start|mark|interval|metric|process) (.+)")


def records(lines):
    for line in lines:
        match = PREFIX.search(line)
        if not match:
            continue
        fields = dict(re.findall(r"([a-zA-Z0-9_]+)=([^\s]+)", match[2]))
        yield match[1], fields


def report(path):
    metrics = defaultdict(list)
    marks = []
    process = []
    dropped = 0
    intervals = 0
    starts = 0
    for kind, fields in records(path.read_text(encoding="utf-8-sig", errors="replace").splitlines()):
        if kind == "start":
            starts += 1
            print(f"Run: {fields.get('os')} {fields.get('arch')}, {fields.get('profile')}, PID {fields.get('pid')}")
        elif kind == "mark":
            marks.append((fields['name'], float(fields['ms'])))
        elif kind == "interval":
            intervals += 1
            dropped += int(fields['dropped'])
        elif kind == "metric":
            metrics[fields['name']].append(fields)
        elif kind == "process":
            process.append(fields)
    if starts > 1:
        raise SystemExit("Use a separate log for each client launch; combining runs would distort the report.")
    if not (metrics or marks or process):
        raise SystemExit("No P0 records found. Start the actual executable with POSTLINE_PERF=1.")
    print(f"\nIntervals: {intervals}; dropped telemetry events: {dropped}")
    if dropped:
        print("WARNING: telemetry lost events; use results cautiously.")
    if marks:
        print("\nMilestones (milliseconds since entry into main):")
        for name, ms in sorted(marks, key=lambda m: m[1]):
            print(f"  {name:<38} {ms:>10.2f}")
    if metrics:
        print("\nDuration metrics (ms; P95/P99 are WORST interval percentiles, not global percentiles):")
        print(f"{'metric':<32} {'n':>7} {'mean':>9} {'worst95':>9} {'worst99':>9} {'max':>9} {'>60Hz':>7} {'>144Hz':>7}")
        for name, rows in sorted(metrics.items()):
            n = sum(int(row['n']) for row in rows)
            if not n:
                continue
            mean = sum(int(row['n']) * float(row['mean_ms']) for row in rows) / n
            p95 = max(float(row['p95_ms']) for row in rows)
            p99 = max(float(row['p99_ms']) for row in rows)
            maximum = max(float(row['max_ms']) for row in rows)
            over60 = sum(int(row['over_60']) for row in rows)
            over144 = sum(int(row['over_144']) for row in rows)
            print(f"{name:<32} {n:>7} {mean:>9.3f} {p95:>9.3f} {p99:>9.3f} {maximum:>9.3f} {over60:>7} {over144:>7}")
            if any(int(row['sampled']) < int(row['n']) for row in rows):
                print("  NOTE: percentiles use bounded recent samples in some intervals.")
        print("Counts are operations, not FPS. Nested metrics overlap; do not add their durations.")
    if process:
        rss = [float(row['rss_mib']) for row in process]
        cpu = [float(row['cpu_pct_one_core']) for row in process]
        machine = [float(row['cpu_pct_machine']) for row in process]
        print(f"\nProcess samples: {len(process)}")
        print(f"RSS/working set: median {statistics.median(rss):.1f} MiB, peak sampled {max(rss):.1f} MiB")
        print(f"CPU: mean {statistics.mean(cpu):.2f}% of one logical CPU; {statistics.mean(machine):.2f}% of all logical CPUs")


def sample(pid, seconds):
    try:
        import psutil
    except ImportError:
        raise SystemExit("Process sampling requires optional psutil (install in a Python environment: python -m pip install psutil).")
    try:
        proc = psutil.Process(pid)
        if not proc.is_running():
            raise SystemExit("Process is not running.")
        cores = psutil.cpu_count(logical=True) or 1
        start = time.monotonic()
        proc.cpu_percent(None)  # discard initial zero sample
        for _ in range(seconds):
            cpu = proc.cpu_percent(interval=1.0)
            rss = proc.memory_info().rss / (1024 * 1024)
            print(f"POSTLINE_PERF process elapsed_s={time.monotonic()-start:.3f} rss_mib={rss:.3f} cpu_pct_one_core={cpu:.3f} cpu_pct_machine={cpu/cores:.3f}", flush=True)
    except (psutil.NoSuchProcess, psutil.AccessDenied) as exc:
        raise SystemExit(f"Cannot sample PID {pid}: {exc}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="command", required=True)
    report_parser = sub.add_parser("report", help="summarize a single-run log or process sample file")
    report_parser.add_argument("log", type=Path)
    sample_parser = sub.add_parser("sample", help="sample CPU/RSS externally (optional psutil)")
    sample_parser.add_argument("--pid", type=int, required=True)
    sample_parser.add_argument("--seconds", type=int, default=30)
    args = parser.parse_args()
    if args.command == "report":
        report(args.log)
    else:
        if args.pid <= 0 or not 1 <= args.seconds <= 3600:
            parser.error("PID must be positive; seconds must be 1–3600")
        sample(args.pid, args.seconds)


if __name__ == "__main__":
    main()
