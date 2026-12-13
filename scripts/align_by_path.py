#!/usr/bin/env python3
"""Align script entries to LLM judgements by FILE PATH, not by citekey.

Citekeys drift between runs (disambiguation suffixes, spelling of surnames), but
the `file` field is stable and unique. This is the reliable join key.
"""
import json
import sys

# LLM key -> the file it was produced from (relative path in /mnt/drive/docs).
# Established from the sample order at the time of the blind reading.
import re


def load_sample_map():
    """LLM key per absolute path, from the original sample order."""
    sample = [l.strip() for l in open("/tmp/sample100.txt") if l.strip()]
    mine = [l.strip() for l in open("/tmp/llm_keys.txt") if l.strip()]
    return {p.replace("/mnt/drive/docs/", ""): k for p, k in zip(sample, mine) if k != "-"}


def main():
    path_to_llm = load_sample_map()

    entries = {}
    with open("/tmp/entries_in.jsonl", encoding="utf-8") as f:
        for line in f:
            if line.strip():
                e = json.loads(line)
                rel = e.get("fields", {}).get("file", "")
                entries[rel] = e

    out = []
    for rel, llm_key in path_to_llm.items():
        e = entries.get(rel)
        if not e:
            continue
        out.append({"script_key": e["key"], "llm_key": llm_key, "file": rel, "fields": e["fields"]})

    with open("/tmp/aligned.jsonl", "w", encoding="utf-8") as f:
        for r in out:
            f.write(json.dumps(r) + "\n")
    print(f"aligned {len(out)} entries by file path")
    return 0


if __name__ == "__main__":
    sys.exit(main())
