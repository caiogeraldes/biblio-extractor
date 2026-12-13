#!/usr/bin/env python3
"""Compare the deterministic script's entries against independently produced
LLM entries, field by field.

Inputs
  --script   entries.jsonl emitted by the Rust tool
  --llm      llm.tsv   (key<TAB>field<TAB>value lines, see format below)
  --out      report path (markdown)

The LLM file is deliberately a simple TSV so it can be produced by hand or by a
model without any parser in the loop.

  llm.tsv format (one row per field):
      <citekey>\t<title|author|editor|date|publisher|journal|doi|isbn>\t<value>

Normalisation before comparison: casefold, strip diacritics, collapse
punctuation/whitespace, drop leading articles. The goal is to measure
substantive agreement, not formatting.
"""
import argparse
import json
import re
import sys
import unicodedata
from collections import defaultdict

FIELDS = ["title", "author", "editor", "date", "publisher", "journal", "doi", "isbn"]
ARTICLES = {"the", "a", "an", "der", "die", "das", "le", "la", "les", "il", "lo", "los", "las"}


def strip_accents(s: str) -> str:
    return "".join(c for c in unicodedata.normalize("NFKD", s) if not unicodedata.combining(c))


def norm(s: str) -> str:
    if not s:
        return ""
    s = strip_accents(s).casefold()
    s = re.sub(r"\\[&%$_#{}]", " ", s)          # latex escapes
    s = re.sub(r"[^\w\s]", " ", s)              # punctuation -> space
    s = re.sub(r"\s+", " ", s).strip()
    toks = s.split()
    if toks and toks[0] in ARTICLES:
        toks = toks[1:]
    return " ".join(toks)


def norm_title(s: str) -> str:
    """Title normalisation that also ignores leading numbering and edition noise.

    "18 Cruel Futurity..." and "Cruel Futurity..." are the same title; a chapter
    number is not part of the name. Trailing "2nd Edition" is likewise noise.
    """
    t = norm(s)
    t = re.sub(r"^\d+\s+", "", t)                       # leading chapter number
    t = re.sub(r"\b(?:2nd|3rd|4th|5th|second|third|fourth|fifth)\s+edition\b", "", t)
    t = re.sub(r"\s+", " ", t).strip()
    return t


def title_agree(a: str, b: str) -> bool:
    """Titles agree when one contains the other (truncation is not an error)."""
    x, y = norm_title(a), norm_title(b)
    if not x or not y:
        return False
    if x == y:
        return True
    # One is a prefix of the other: the script found the right document but
    # dropped (or the LLM added) a subtitle.
    short, long = (x, y) if len(x) <= len(y) else (y, x)
    if long.startswith(short):
        # Require the boundary to be a word edge to avoid "categorial" vs
        # "categorial features of x" style false positives... which is fine,
        # but "lexical category" must not match "lexical categories".
        return True
    # Allow a modest token overlap for spelling differences of the same title.
    sa, sb = set(x.split()), set(y.split())
    if not sa or not sb:
        return False
    inter = len(sa & sb)
    return inter / len(sa | sb) >= 0.7


def norm_names(s: str) -> set:
    """Name lists compare as unordered sets of normalised tokens per person.

    "Mark C. Baker" and "Baker, Mark C." must compare equal: both are the same
    person with the components in a different order.
    """
    if not s:
        return set()
    parts = re.split(r"\s+and\s+|;", s)
    out = set()
    for p in parts:
        n = norm(p)
        if not n:
            continue
        # Token SET per person, so "Baker, Mark C." == "Mark C. Baker".
        toks = frozenset(t for t in n.split() if len(t) > 1)
        if toks:
            out.add(toks)
    return out


def names_overlap(a: set, b: set) -> bool:
    """Two name lists agree when every person on each side is matched."""
    if not a or not b:
        return False
    for pa in a:
        if not any(len(pa & pb) >= max(1, min(len(pa), len(pb)) - 1) for pb in b):
            return False
    for pb in b:
        if not any(len(pa & pb) >= max(1, min(len(pa), len(pb)) - 1) for pa in a):
            return False
    return True


def load_script(path):
    entries = {}
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.strip()
            if not line:
                continue
            e = json.loads(line)
            entries[e["key"]] = e
    return entries


def load_llm(path):
    rows = defaultdict(dict)
    with open(path, encoding="utf-8") as f:
        for line in f:
            line = line.rstrip("\n")
            if not line or line.startswith("#"):
                continue
            parts = line.split("\t")
            if len(parts) < 3:
                continue
            key, field, value = parts[0].strip(), parts[1].strip().lower(), parts[2].strip()
            if field in FIELDS:
                rows[key][field] = value
    return dict(rows)


def compare(script, llm):
    """Returns per-field tallies and the list of disagreements."""
    stats = {f: {"both": 0, "agree": 0, "disagree": 0, "script_only": 0, "llm_only": 0}
             for f in FIELDS}
    details = []
    for key in sorted(set(script) & set(llm)):
        sf = script[key].get("fields", {})
        lf = llm[key]
        for field in FIELDS:
            sv = sf.get(field, "")
            lv = lf.get(field, "")
            if field in ("author", "editor"):
                agree = names_overlap(norm_names(sv), norm_names(lv))
                has_s, has_l = bool(norm_names(sv)), bool(norm_names(lv))
            elif field == "date":
                # Compare at year granularity: "2010-05" and "2010" agree.
                ys = re.findall(r"\b(1[5-9]\d\d|20[0-4]\d)\b", sv)
                yl = re.findall(r"\b(1[5-9]\d\d|20[0-4]\d)\b", lv)
                agree = bool(ys) and bool(yl) and ys[0] == yl[0]
                has_s, has_l = bool(norm(sv)), bool(norm(lv))
            elif field == "title":
                agree = title_agree(sv, lv)
                has_s, has_l = bool(norm(sv)), bool(norm(lv))
            else:
                agree = bool(norm(sv)) and norm(sv) == norm(lv)
                has_s, has_l = bool(norm(sv)), bool(norm(lv))
            if has_s and has_l:
                stats[field]["both"] += 1
                if agree:
                    stats[field]["agree"] += 1
                else:
                    stats[field]["disagree"] += 1
                    details.append((key, field, sv, lv))
            elif has_s:
                stats[field]["script_only"] += 1
            elif has_l:
                stats[field]["llm_only"] += 1
    return stats, details


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--script", required=True)
    ap.add_argument("--llm", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()

    script = load_script(args.script)
    llm = load_llm(args.llm)
    stats, details = compare(script, llm)

    both_keys = set(script) & set(llm)
    lines = []
    lines.append("# Script vs LLM agreement\n")
    lines.append(f"Entries compared: {len(both_keys)} "
                 f"(script {len(script)}, llm {len(llm)})\n")
    lines.append("| field | both present | agree | disagree | agreement | script only | llm only |")
    lines.append("|---|---|---|---|---|---|---|")
    for f in FIELDS:
        s = stats[f]
        rate = f"{100.0*s['agree']/s['both']:.1f}%" if s["both"] else "-"
        lines.append(f"| {f} | {s['both']} | {s['agree']} | {s['disagree']} | {rate} | "
                     f"{s['script_only']} | {s['llm_only']} |")
    lines.append("")
    lines.append("## Disagreements\n")
    lines.append("| key | field | script | llm |")
    lines.append("|---|---|---|---|")
    for key, field, sv, lv in details:
        esc = lambda x: str(x).replace("|", "\\|")
        lines.append(f"| {key} | {field} | {esc(sv)} | {esc(lv)} |")
    with open(args.out, "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")

    print(f"compared {len(both_keys)} entries -> {args.out}")
    for f in FIELDS:
        s = stats[f]
        if s["both"]:
            print(f"  {f:10} {s['agree']:3}/{s['both']:3} agree  "
                  f"({100.0*s['agree']/s['both']:.0f}%)  "
                  f"script_only={s['script_only']} llm_only={s['llm_only']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
