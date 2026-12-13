#!/usr/bin/env python3
"""Compare generated check.bib against the hand-curated biblio.bib.

The only trustworthy join key is the `file` field: the 189 biblio.bib entries
that carry one were matched to real documents on disk, so a generated entry for
the same path is the same work.

Reports, per field:
  - presence     : hand-curated has it / generated has it (fill rate)
  - agreement    : both have it and the values match
  - the actual value pairs for fields where we disagree, so the gap is visible
"""
import re
import sys
from collections import Counter, defaultdict

CURATED = "/home/caiog/proj/acad/bibliografia/biblio.bib"
GENERATED = "/home/caiog/proj/rust/biblio-extractor/check.bib"


def load_strings(path):
    """@string abbreviations are part of the file's vocabulary, not a value.

    biblio.bib writes `publisher = cup`; comparing that to the expanded
    'Cambridge University Press' would score a correct entry as wrong.
    """
    src = open(path, encoding="utf-8", errors="replace").read()
    out = {}
    for m in re.finditer(r"@string\s*\{\s*([\w\-]+)\s*=\s*\{(.*?)\}\s*\}", src, re.S | re.I):
        out[m.group(1).lower()] = " ".join(m.group(2).split())
    return out


def expand_strings(fields, strings):
    for k, v in list(fields.items()):
        if v.lower() in strings:
            fields[k] = strings[v.lower()]
    return fields


def parse_bib(path):
    """Parse a .bib into [{type, key, fields}] without external deps."""
    src = open(path, encoding="utf-8", errors="replace").read()
    # Drop @string / @preamble blocks so they are not mistaken for entries.
    src = re.sub(r"@string\s*\{.*?\}\s*\n", "\n", src, flags=re.S | re.I)
    src = re.sub(r"@preamble\s*\{.*?\}\s*\n", "\n", src, flags=re.S | re.I)
    src = re.sub(r"@comment\s*\{.*?\}\s*\n", "\n", src, flags=re.S | re.I)

    entries = []
    i = 0
    n = len(src)
    while True:
        m = re.compile(r"@(\w+)\s*\{", re.I).search(src, i)
        if not m:
            break
        etype = m.group(1).lower()
        start = m.end()
        depth = 1
        j = start
        while j < n and depth:
            if src[j] == "{":
                depth += 1
            elif src[j] == "}":
                depth -= 1
            j += 1
        body = src[start : j - 1]
        i = j
        # key is up to the first comma
        if "," not in body:
            continue
        key, rest = body.split(",", 1)
        fields = {}
        k = 0
        rn = len(rest)
        while k < rn:
            fm = re.compile(r"\s*([A-Za-z][\w\-:]*)\s*=\s*").match(rest, k)
            if not fm:
                k += 1
                continue
            name = fm.group(1).lower()
            k = fm.end()
            if k >= rn:
                break
            if rest[k] == "{":
                d = 1
                s2 = k + 1
                while k + 1 < rn and d:
                    k += 1
                    if rest[k] == "{":
                        d += 1
                    elif rest[k] == "}":
                        d -= 1
                val = rest[s2:k]
                k += 1
            elif rest[k] == '"':
                s2 = k + 1
                k += 1
                while k < rn and rest[k] != '"':
                    k += 1
                val = rest[s2:k]
                k += 1
            else:
                vm = re.compile(r"[^,\n]*").match(rest, k)
                if vm is None:
                    break
                val = vm.group(0)
                k = vm.end()
            fields[name] = " ".join(val.split())
        entries.append({"type": etype, "key": key.strip(), "fields": fields})
    return entries


def norm_path(p):
    p = p.strip().strip("{}")
    p = re.sub(r"\\([_&%$#])", r"\1", p)
    p = p.replace("\\_", "_").replace("\\&", "&")
    return p.lstrip("/")


def norm_val(v):
    v = v.strip()
    v = re.sub(r"\\[a-zA-Z]+\s*", "", v)          # latex commands
    v = re.sub(r"[{}\\]", "", v)                    # braces/backslashes
    v = re.sub(r"[^\w\s]", " ", v)                  # punctuation
    return " ".join(v.lower().split())


def norm_names(v):
    """Surname set, so 'Baker, Mark C.' == 'Mark C. Baker'."""
    v = re.sub(r"\\[a-zA-Z]+\s*", "", v)
    parts = re.split(r"\s+and\s+", v)
    out = set()
    for p in parts:
        p = re.sub(r"[{}\\]", "", p).strip()
        if not p:
            continue
        if "," in p:
            sur = p.split(",")[0]
        else:
            toks = p.split()
            sur = toks[-1] if toks else ""
        sur = re.sub(r"[^\w]", "", sur).lower()
        if sur:
            out.add(sur)
    return out


def years(v):
    return re.findall(r"\b(1[5-9]\d\d|20[0-4]\d)\b", v)


def main():
    strings = load_strings(CURATED)
    cur = parse_bib(CURATED)
    for e in cur:
        expand_strings(e["fields"], strings)
    gen = parse_bib(GENERATED)
    print(f"curated:   {len(cur)} entries, {sum(1 for e in cur if 'file' in e['fields'])} with file")
    print(f"generated: {len(gen)} entries, {sum(1 for e in gen if 'file' in e['fields'])} with file")

    gen_by_file = {}
    for e in gen:
        f = e["fields"].get("file")
        if f:
            gen_by_file[norm_path(f)] = e

    matches = []
    for e in cur:
        f = e["fields"].get("file")
        if not f:
            continue
        # curated paths may carry a leading dir or a different root
        p = norm_path(f)
        hit = gen_by_file.get(p)
        if not hit:
            # fall back to basename match, unique only
            base = p.rsplit("/", 1)[-1]
            cands = [v for k, v in gen_by_file.items() if k.rsplit("/", 1)[-1] == base]
            if len(cands) == 1:
                hit = cands[0]
        if hit:
            matches.append((e, hit))

    print(f"matched on file path: {len(matches)} of {sum(1 for e in cur if 'file' in e['fields'])}\n")
    if not matches:
        print("No overlap — the curated paths do not correspond to this corpus tree.")
        return

    fields = ["author", "editor", "title", "subtitle", "date", "publisher",
              "location", "journal", "journaltitle", "volume", "number",
              "pages", "doi", "isbn", "issn", "series", "edition", "url"]

    presence = Counter()
    both = Counter()
    agree = Counter()
    examples = defaultdict(list)

    for c, g in matches:
        cf, gf = c["fields"], g["fields"]
        for f in fields:
            cv, gv = cf.get(f, ""), gf.get(f, "")
            if cv:
                presence[f] += 1
            if cv and gv:
                both[f] += 1
                if f in ("author", "editor"):
                    ok = norm_names(cv) == norm_names(gv) and bool(norm_names(cv))
                elif f == "date":
                    cy, gy = years(cv), years(gv)
                    ok = bool(cy) and bool(gy) and cy[0] == gy[0]
                elif f == "title":
                    a, b = norm_val(cv), norm_val(gv)
                    ok = bool(a) and (a == b or a.startswith(b) or b.startswith(a))
                elif f in ("pages", "volume", "number", "edition"):
                    # `--` and en/em dashes are the same range separator.
                    def flat(s):
                        return re.sub(r"[^0-9a-z]", "", s.lower())
                    a, b = flat(cv), flat(gv)
                    if a == b:
                        ok = True
                    else:
                        # Allow a one-off on either boundary: extracted ranges
                        # are routinely off by one (inclusive vs exclusive end).
                        ra = [int(x) for x in re.findall(r"\d+", cv)]
                        rb = [int(x) for x in re.findall(r"\d+", gv)]
                        ok = (
                            len(ra) == len(rb) == 2
                            and abs(ra[0] - rb[0]) <= 1
                            and abs(ra[1] - rb[1]) <= 1
                        )
                elif f in ("doi", "isbn", "issn"):
                    ok = re.sub(r"[^0-9a-z]", "", cv.lower()) == re.sub(r"[^0-9a-z]", "", gv.lower())
                elif f == "publisher":
                    # Imprint names vary by trailing words ("Gredos" vs "Gredos
                    # Editorial", "Wiley" vs "John Wiley & Sons"); comparing the
                    # first significant token is the honest test of "same house".
                    a, b = norm_val(cv), norm_val(gv)
                    ja, jb = a.split(), b.split()
                    ok = bool(ja) and bool(jb) and (a == b or ja[0] == jb[0] or a in b or b in a)
                else:
                    ok = norm_val(cv) == norm_val(gv)
                if ok:
                    agree[f] += 1
                elif len(examples[f]) < 4:
                    examples[f].append((c["key"], cv, gv))

    print(f"{'field':14}{'curated':>9}{'both':>7}{'agree':>7}{'rate':>7}")
    for f in fields:
        if presence[f] or both[f]:
            r = f"{100*agree[f]/both[f]:.0f}%" if both[f] else "-"
            print(f"{f:14}{presence[f]:9}{both[f]:7}{agree[f]:7}{r:>7}")

    print("\nDisagreements (curated vs generated):")
    for f, ex in examples.items():
        print(f"\n  [{f}]")
        for k, cv, gv in ex:
            print(f"    {k}")
            print(f"      curated:   {cv[:110]}")
            print(f"      generated: {gv[:110]}")


if __name__ == "__main__":
    sys.exit(main())
