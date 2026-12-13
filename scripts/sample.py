#!/usr/bin/env python3
"""Draw a stratified random sample of documents across subfolders of the corpus.

One file per subfolder, round-robin over top-level subtrees, so the sample
spreads across the library instead of clustering in the biggest directory.

Usage: sample.py <root> <n> <outfile>
Writes one absolute path per line, sorted.
"""
import os
import random
import sys
from collections import defaultdict

EXTS = {".pdf", ".djvu", ".epub"}


def main() -> int:
    root, n, outfile = sys.argv[1], int(sys.argv[2]), sys.argv[3]
    seed = int(sys.argv[4]) if len(sys.argv) > 4 else 20260113
    rng = random.Random(seed)

    # Group candidate files by their subfolder (relative directory).
    by_dir: dict[str, list[str]] = defaultdict(list)
    for dirpath, dirnames, filenames in os.walk(root):
        dirnames.sort()
        for fn in sorted(filenames):
            if os.path.splitext(fn)[1].lower() in EXTS:
                by_dir[dirpath].append(os.path.join(dirpath, fn))

    # Round-robin across directories so the sample is spread across subfolders.
    dirs = sorted(by_dir)
    rng.shuffle(dirs)
    picked: list[str] = []
    idx = {d: 0 for d in dirs}
    # Shuffle within each directory too.
    for d in dirs:
        rng.shuffle(by_dir[d])
    progressed = True
    while len(picked) < n and progressed:
        progressed = False
        for d in dirs:
            if len(picked) >= n:
                break
            if idx[d] < len(by_dir[d]):
                picked.append(by_dir[d][idx[d]])
                idx[d] += 1
                progressed = True

    picked.sort()
    with open(outfile, "w", encoding="utf-8") as f:
        for p in picked:
            f.write(p + "\n")
    print(f"picked {len(picked)} files from {len({os.path.dirname(p) for p in picked})} directories")
    return 0


if __name__ == "__main__":
    sys.exit(main())
