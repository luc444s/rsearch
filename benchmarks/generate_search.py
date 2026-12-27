#!/usr/bin/env python3
"""Create deterministic nested trees for recursive rsearch benchmarks.

Usage: generate_search.py [BASE_DIR] [SIZE ...]
Default sizes: 1000 10000 100000 1000000
"""
import os
import sys

base = sys.argv[1] if len(sys.argv) > 1 else "/var/tmp/rsearch-bench"
sizes = [int(value) for value in sys.argv[2:]] or [1000, 10000, 100000, 1000000]
os.makedirs(base, exist_ok=True)
for n in sizes:
    root = os.path.join(base, str(n))
    os.makedirs(root, exist_ok=True)
    per_dir = 1000
    for i in range(n):
        directory = os.path.join(root, f"dir_{i // per_dir:04d}")
        if i % per_dir == 0:
            os.makedirs(directory, exist_ok=True)
        kind = "Folder" if i % 10 == 0 else "Document"
        suffix = "_long_name_for_truncation_check" if i % 17 == 0 else ""
        name = f"{kind}_{i:06d}{suffix}.txt"
        fd = os.open(os.path.join(directory, name), os.O_CREAT | os.O_WRONLY, 0o644)
        os.close(fd)
    print(root, flush=True)
