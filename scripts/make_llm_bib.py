#!/usr/bin/env python3
"""Render the independent LLM judgements (/tmp/llm_aligned.tsv) as a .bib file
in the same house style as the script's output, so the two can be diffed by eye.

Field order mirrors the script's canonical order. Keys are the script's keys, so
corresponding entries line up between llm.bib and script.bib.
"""
import sys
from collections import defaultdict

FIELDS = ["author", "editor", "title", "subtitle", "journal", "booktitle",
          "date", "volume", "number", "series", "pages", "publisher",
          "location", "doi", "isbn", "issn", "url", "language", "keywords"]

# Which entries are books vs articles, decided from the LLM's own fields.
ART_HINTS = ("journal",)


def esc(v: str) -> str:
    return v.replace("&", r"\&").replace("%", r"\%").replace("#", r"\#").replace("_", r"\_")


def main(tsv: str, out: str) -> int:
    rows = defaultdict(dict)
    with open(tsv, encoding="utf-8") as f:
        for line in f:
            if not line.strip() or line.startswith("#"):
                continue
            p = line.rstrip("\n").split("\t")
            if len(p) >= 3:
                rows[p[0]][p[1]] = p[2]

    lines = []
    lines.append("% Independent LLM judgements for the same 100 sampled documents.")
    lines.append("% Produced by reading each file's metadata and first pages, without")
    lines.append("% consulting script.bib. Keys match script.bib for easy comparison.")
    lines.append("% Generated entries are NOT tagged biblio-generated: this is the")
    lines.append("% reference side of the comparison, not tool output.")
    lines.append("")

    for key in sorted(rows):
        f = rows[key]
        typ = "article" if any(k in f for k in ART_HINTS) else "book"
        lines.append("@%s{%s," % (typ, key))
        for name in FIELDS:
            if name in f and f[name].strip():
                pad = " " * max(1, 14 - len(name))
                lines.append("  %s%s= {%s}," % (name, pad, esc(f[name].strip())))
        lines.append("}")
    with open(out, "w", encoding="utf-8") as fh:
        fh.write("\n".join(lines) + "\n")
    print("wrote", out, "with", len(rows), "entries")
    return 0


if __name__ == "__main__":
    sys.exit(main("/tmp/llm_aligned.tsv", sys.argv[1] if len(sys.argv) > 1 else "/tmp/llm.bib"))
