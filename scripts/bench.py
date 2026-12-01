#!/usr/bin/env python3
"""Time a command: min and median wall time and peak RSS over N runs.

Peak RSS comes from os.wait4, i.e. that child process alone.

Usage: python3 scripts/bench.py [-n RUNS] [--env K=V ...] -- command args...
Prints one line: min_ms median_ms peak_rss_mb
"""
import os
import statistics
import subprocess
import sys
import time


def run_once(cmd, env):
    start = time.perf_counter()
    proc = subprocess.Popen(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=env)
    _, status, usage = os.wait4(proc.pid, 0)
    elapsed = time.perf_counter() - start
    if os.waitstatus_to_exitcode(status) != 0:
        sys.exit(f"command failed: {' '.join(cmd)}")
    # ru_maxrss is bytes on macOS, kilobytes on Linux.
    rss = usage.ru_maxrss if sys.platform == "darwin" else usage.ru_maxrss * 1024
    return elapsed * 1000, rss / (1 << 20)


def main():
    args = sys.argv[1:]
    runs, env = 5, dict(os.environ)
    while args and args[0] != "--":
        flag = args.pop(0)
        if flag == "-n":
            runs = int(args.pop(0))
        elif flag == "--env":
            key, value = args.pop(0).split("=", 1)
            env[key] = value
        else:
            sys.exit(__doc__)
    if not args or args[0] != "--" or len(args) < 2:
        sys.exit(__doc__)
    cmd = args[1:]
    results = [run_once(cmd, env) for _ in range(runs)]
    times = [t for t, _ in results]
    peak = max(r for _, r in results)
    print(f"{min(times):.0f} {statistics.median(times):.0f} {peak:.1f}")


if __name__ == "__main__":
    main()
