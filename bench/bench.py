#!/usr/bin/env python3
"""Time ua against other duplicate finders over one directory tree.

Runs are interleaved in a random order each round, so that drift in the
machine's speed affects every program alike. Reports the median and range.

    bench.py CORPUS --ua ../rust/target/release/ua [--cold] [--rounds 11]

--cold drops the page cache before every run and needs root. Programs that are
not installed are left out.
"""

import argparse
import os
import random
import shutil
import statistics
import subprocess
import time

# Every program is told to look at the same files: recurse, include empty and
# hidden files, and change nothing.
PROGRAMS = {
    "ua": ["{ua}", "-r", "{dir}"],
    "yadf": ["yadf", "{dir}"],
    "yadf --io-threads 64": ["yadf", "--io-threads", "64", "{dir}"],
    "fclones": ["fclones", "group", "--min", "0", "--hidden", "--no-ignore", "{dir}"],
    "fddf": ["fddf", "-m", "0", "{dir}"],
    "ddh": ["ddh", "--directories", "{dir}"],
    "dupe-krill": ["dupe-krill", "-s", "-d", "{dir}"],
    "jdupes": ["jdupes", "-q", "-z", "-r", "{dir}"],
    "fdupes": ["fdupes", "-q", "-r", "{dir}"],
    "rdfind": ["rdfind", "-dryrun", "true", "-ignoreempty", "false",
               "-makeresultsfile", "false", "{dir}"],
    "rmlint": ["rmlint", "-T", "df", "--hidden", "-o", "fdupes:stdout", "{dir}"],
}


def run(argv, cold, cwd):
    """Returns wall time in seconds and peak resident memory in MiB."""
    if cold:
        os.sync()
        with open("/proc/sys/vm/drop_caches", "w") as control:
            control.write("3\n")
    start = time.perf_counter()
    child = subprocess.Popen(
        argv, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL
    )
    _, status, usage = os.wait4(child.pid, 0)
    elapsed = time.perf_counter() - start
    child.returncode = os.waitstatus_to_exitcode(status)
    if child.returncode != 0:
        raise SystemExit(f"{argv[0]} exited with {child.returncode}")
    return elapsed, usage.ru_maxrss / 1024


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("corpus")
    parser.add_argument("--ua", default="ua", help="the ua binary to test")
    parser.add_argument("--cold", action="store_true")
    parser.add_argument("--rounds", type=int, default=11)
    parser.add_argument("--only", help="comma separated program names")
    args = parser.parse_args()

    values = {"ua": os.path.abspath(args.ua) if os.sep in args.ua else args.ua,
              "dir": os.path.abspath(args.corpus)}
    commands = {}
    for name, template in PROGRAMS.items():
        argv = [part.format(**values) for part in template]
        wanted = args.only is None or name in args.only.split(",")
        if wanted and shutil.which(argv[0]):
            commands[name] = argv

    # Some programs write files where they run.
    scratch = os.path.join(os.environ.get("TMPDIR", "/tmp"), f"ua-bench-{os.getpid()}")
    os.makedirs(scratch, exist_ok=True)
    try:
        if not args.cold:
            for argv in commands.values():
                run(argv, False, scratch)
        results = {name: [] for name in commands}
        for round_number in range(args.rounds):
            order = list(commands)
            random.Random(round_number).shuffle(order)
            for name in order:
                results[name].append(run(commands[name], args.cold, scratch))
    finally:
        shutil.rmtree(scratch, ignore_errors=True)

    cache = "cold" if args.cold else "warm"
    print(f"| program ({cache} cache) | median s | min s | max s | peak MiB |")
    print("|---|--:|--:|--:|--:|")
    for name in sorted(results, key=lambda n: statistics.median(r[0] for r in results[n])):
        times = [r[0] for r in results[name]]
        memory = max(r[1] for r in results[name])
        print(f"| {name} | {statistics.median(times):.3f} | {min(times):.3f} "
              f"| {max(times):.3f} | {memory:.0f} |")


if __name__ == "__main__":
    main()
