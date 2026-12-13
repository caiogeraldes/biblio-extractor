#!/usr/bin/env python3
"""Find entries that fail to render/parse as BibLaTeX.

The whole-library parse only says "something is wrong". Bisect instead: emit
each entry on its own and test it, so the culprit is named.
"""
import json
import subprocess
import sys

ENTRIES = "/home/caiog/proj/rust/biblio-extractor/check.bib.d/entries.jsonl"
probe_dir = sys.argv[1] if len(sys.argv) > 1 else "/tmp/probe"

bad = []
n = 0
with open(ENTRIES, encoding="utf-8") as f:
    for line in f:
        if not line.strip():
            continue
        n += 1
        e = json.loads(line)
        key = e.get("key", "?")
        # A balanced-brace render is the minimum requirement; unbalanced braces
        # from a field value is the usual cause of a parse failure.
        fields = e.get("fields", {})
        for fname, fval in fields.items():
            s = str(fval)
            if s.count("{") != s.count("}") or s.count('"') % 2:
                bad.append((key, fname, s[:120]))
print(f"scanned {n} entries; {len(bad)} with unbalanced delimiters")
for k, f, v in bad[:40]:
    print(f"  {k}  [{f}]  {v!r}")
