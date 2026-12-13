# biblio-extractor

Index a folder of documents into a BibLaTeX file.

It walks a directory recursively, reads what metadata each PDF/DJVU/EPUB already
carries, extracts identifiers (DOI, ISBN, ISSN) from the text layer, resolves
them against Crossref and OpenLibrary, and writes a `.bib` file. Re-running only
processes files that are new or changed.

```console
$ biblio-extractor ~/Documents /tmp/library.bib
found 4213 candidate documents
done: 3980 processed, 233 up-to-date, 0 failed
wrote /tmp/library.bib
```

## Install

```console
$ cargo build --release      # binary at target/release/biblio-extractor
```

External tools are optional but improve results when present:

| tool | used for |
|---|---|
| `pdfinfo`, `pdftotext` | PDF metadata and text layer (poppler) |
| `ebook-meta`, `ebook-convert` | EPUB/MOBI metadata and text (calibre) |
| `djvutxt` | DJVU text layer |
| `pdftoppm`, `tesseract` | OCR, only with `--ocr` |

Missing tools degrade gracefully: the tool falls back to filename analysis.

## Usage

```
biblio-extractor [OPTIONS] <INPUT> <OUTPUT_BIB> [COMMAND]
```

Two positional arguments: the folder to scan and the `.bib` file to write.

### Common options

| option | meaning |
|---|---|
| `--offline` | never touch the network; use only local evidence |
| `--ocr` | OCR documents with no text layer (slow, off by default) |
| `--pages <N>` | pages of text to sample per document (default 10) |
| `--limit <N>` | stop after N newly processed files |
| `--force` | reprocess files already indexed |
| `--ext pdf,epub` | restrict to these extensions |
| `--from-list <FILE>` | process exactly the paths listed, one per line |
| `--root <DIR>` | directory the `file` field is written relative to (default `INPUT`) |
| `--workdir <DIR>` | where state and the network cache live |
| `--bib <FILE>` | existing `.bib` whose citekeys are reserved and whose `@string` block is reused |
| `--provenance <MODE>` | how to mark generated entries: `keyword` (default), `options`, `comment`, `off` |
| `-v`, `--verbose` | print how every field was decided |

### Commands

| command | meaning |
|---|---|
| `scan` | **default.** Walk the input and write the output `.bib` |
| `status` | how many files are known, have keys, or need review |
| `review` | list entries that need a human, lowest confidence first |
| `evaluate` | score the heuristics on a sample: per-field fill rates and suspects |
| `dump-text` | print extracted text, for debugging the heuristics |

## Examples

Index a folder:

```console
$ biblio-extractor ~/papers ~/papers/library.bib
```

Re-run later to pick up only new files — already-known files are skipped:

```console
$ biblio-extractor ~/papers ~/papers/library.bib
done: 3 processed, 4120 up-to-date, 0 failed
```

Add to an existing bibliography without reusing its citekeys:

```console
$ biblio-extractor ~/papers ~/papers/library.bib --bib ~/thesis/biblio.bib
```

See which entries need a human:

```console
$ biblio-extractor ~/papers ~/papers/library.bib review
[ 41] linguística/scan_of_old_grammar.pdf
      key=Some("Nx2010") doi=None isbn=None
```

No network (useful on a plane, or for a repeatable run):

```console
$ biblio-extractor ~/papers /tmp/library.bib --offline
```

Check how well it is doing on a sample:

```console
$ biblio-extractor ~/papers /tmp/library.bib --limit 200 evaluate
total: 200
  date         194   97.0%
  title        188   94.0%
  author       148   74.0%
  publisher    106   53.0%
  isbn          38   19.0%
  doi           37   18.5%
```

### Online resolution order

1. **`bib_getter`** — doi.org content negotiation for DOIs, ottobib for ISBNs.
   Returns a ready BibTeX record; this handles the large majority of lookups.
2. **Crossref** (DOI) / **OpenLibrary** (ISBN) — fallback when the above fails.

Responses are cached on disk, so `--offline` reproduces a previous run exactly.

### Unattended operation

The tool is built to survive a corpus full of bad files:

- **Every external tool runs under a hard timeout.** A malformed book cannot
  hang the scan — the child is killed and the file recorded as failed.
- **Per-file work is panic-isolated.** If a heuristic panics on one document,
  that file is recorded as failed and the scan continues. Set
  `BIBLIO_BACKTRACE=1` to see the backtrace.
- **Progress is appended per file**, so a crash or a kill loses at most the
  file in flight; rerunning resumes where it stopped.
- **Nothing bad ever blocks the write.** Field values are sanitized (unbalanced
  braces, lone `$`, stray quotes, control bytes, font-garbage), and any entry
  that still fails to parse is written to `<OUTPUT_BIB>.skipped` with its key,
  file path and the parser's complaint, then skipped. The rest of the
  bibliography is always written.

Two logs beside the output record anything that needs a look:

| file | contents |
|---|---|
| `<OUTPUT_BIB>.skipped` | entries that could not be rendered: `citekey<TAB>file<TAB>reason` |
| `<OUTPUT_BIB>.d/failures.log` | files that failed extraction: `path<TAB>error` |

So a long run is safe to start under `nohup`/`setsid` and leave alone. Monitor
with the file count in `<OUTPUT_BIB>.d/state.jsonl`, and read the two logs
above when it finishes.

## Reviewing what was generated

`scan` produces entries you should not trust blindly. `review` walks them one at
a time in a local web UI: the document on the left, its BibLaTeX source on the
right, editable in place.

```bash
biblio-extractor /mnt/drive/docs ./docs.bib review
# 2557 entries to review
# open http://127.0.0.1:8777/ in a browser
```

Options:

| flag | default | meaning |
|---|---|---|
| `--authoritative` | `biblio.bib` | bibliography of hand-curated entries; any document already described there is **skipped**, since curated data wins |
| `--passing` | `passing.bib` | where approved entries are collected |
| `--port` | `8777` | port for the UI |

Behaviour worth knowing:

- Entries are ordered **lowest confidence first**, so your attention goes where
  the risk is.
- **The entry is edited as raw BibLaTeX source** in a text area beside the
  document. Nothing is parsed into form fields: you type the entry, so any
  entry type and any field — `venue`, `entrysubtype`, `ids`, whatever the
  document needs — is accepted verbatim. `Tab` indents two spaces and
  `Ctrl/Cmd+S` saves.
- **`ignore` dismisses a document you will never cite.** The path is appended
  to `<workdir>/ignored.txt` and the entry leaves the queue immediately and on
  every future run. The file is plain text, one relative path per line, in the
  same format `--ignore` reads, so it can be inspected or edited by hand.
- An edit that does not parse is **refused and reported**; nothing is written.
  You cannot accidentally save a broken entry.
- Pressing **save good** writes that entry to `--passing`. Re-saving the same
  citekey replaces the earlier version rather than duplicating it.
- Saving strips the generated markers (`biblio-generated`, `conf-N`,
  `needs-review`) from `keywords`: once you have checked an entry it is no
  longer a guess.
- Nothing is written until you press save, so closing the tool loses nothing.
- **open in viewer** hands the document to your desktop's own PDF reader when
  the embedded one is not enough.

The `file` field is what ties an entry to a document, so it is also what decides
whether an entry is considered already curated.

### Excluding documents you will never cite

Some files in a library are not worth an entry. List them once in an ignore
file and `scan`, `review` and the service all skip them:

```
# ~/.config/biblio-ignore.txt
tmp/                    # a directory subtree
scraped-*.pdf           # substring match
*.log                   # filename suffix
```

| form | matches |
|---|---|
| `tmp` | any path containing it (`tmp/a.pdf`, `x/tmp/a.pdf`) |
| `*.log` | filenames ending in `.log` (not `logger.pdf`) |
| `dir/` | that directory and everything under it |

Blank lines and lines starting with `#` are ignored. Matching is
case-insensitive against the path relative to the collection root.

Enable it with `--ignore FILE` or `BIBLIO_IGNORE=FILE`; on NixOS set
`services.biblio-extractor.ignore`. The count of skipped paths is reported
(`ignoring 2 path(s) per the ignore list`) so the file never silently hides
more than you expect.

### Backfilling missing `file` fields

A curated entry typed in by hand often has no `file` field, so its document
looks uncurated to the review queue and keeps coming back. `backfill` proposes
the link:

```bash
biblio-extractor /mnt/drive/docs ./check.bib \
  --bib /home/caiog/proj/acad/bibliografia/biblio.bib backfill --dry-run
```

It matches queued documents against entries lacking a `file` on **author
surname + title similarity**, and shows each proposal with its reasons:

```
[1/73] score 95  (auto)
   document : The Book of Why: The New Science of Cause and Effect
   entry    : BookOfWhy2018 — The Book of Why: A new Science of Cause and Effect
   attach   : calibre/Judea_Pearl/The_Book_of_Why_ca…-Judea_Pearl.mobi
   · author “mackenzie” matches
   · titles ~100% alike
   · shares ["book", "science", "cause", "effect"]
```

| flag | meaning |
|---|---|
| `--dry-run` | show proposals, write nothing |
| `--yes-at N` | accept everything scoring N+ without asking (default 92) |

Everything below the threshold is asked one at a time; answering anything but
`y` leaves the entry untouched. A proposal is refused outright if the entry
already has a *different* `file`, so a mistaken merge cannot overwrite real
data.

The score is a prompt for your judgement, not a verdict: a thesis and the book
later published from it share an author and often a title, and only you can tell
them apart.

## What it produces

Every entry is stamped so it is never mistaken for hand-curated work. With the
default `--provenance keyword`:

```bibtex
@book{Foley2005,
  author = {Foley, John Miles},
  title = {A Companion to Ancient Epic},
  date = {2005},
  publisher = {Blackwell Publishing},
  keywords = {biblio-generated,conf-74},
  file = {companions/Foley-A_Companion_to_Ancient_Epic-2005,_Blackwell.pdf},
}
```

- `biblio-generated` marks the entry as algorithmically produced.
- `conf-N` records the confidence (0–100) so weak entries are greppable.
- `needs-review` appears when confidence is low or a required field is missing.
- `file` is the path relative to `INPUT`, so the entry points at the document.

`--provenance options` puts the marker in an `options` field instead;
`--provenance comment` writes a `%` line above each entry; `--provenance off`
disables marking.

Output is serialised by the [`biblatex`](https://docs.rs/biblatex) crate and
re-parsed before the file is written, so a malformed `.bib` cannot be produced
silently — the write is refused instead.

## How it decides

Cheapest evidence first, stopping as soon as something resolves:

1. **Filename** — the highest-yield signal, since embedded PDF metadata is
   usually empty or useless. Handles `Author-Title-Year, Publisher-libgen.li.pdf`
   and `Title-Author-Year, Publisher.pdf` shapes, `1988_Adcock.pdf`,
   ISBN/DOI embedded in the name, and download-site suffixes.
2. **Embedded metadata** — `pdfinfo` / `ebook-meta`.
3. **Text layer** — first N pages: DOIs, ISBNs, ISSNs, title, author, year, and
   publisher by matching a gazetteer of academic imprints.
4. **Online resolution** — Crossref by DOI, OpenLibrary by ISBN. Responses are
   cached on disk, so a re-run costs no network calls.
5. **OCR** — only with `--ocr`, and only when 1–4 produced nothing.

Evidence is merged by confidence and each field records where it came from
(`--verbose` shows the chain).

## Accuracy, honestly

Measured on a blind 100-file sample drawn across subfolders, compared against
an independent reading of each document (80 entries where both sides produced a
judgement, aligned by file path):

| field | agreement | note |
|---|---|---|
| DOI | **100%** | content negotiation via `bib_getter`; exact when found |
| ISBN | **92%** | `bib_getter` (ottobib) primary, OpenLibrary fallback |
| author | **76%** | meets the ~75% target |
| title | **70%** | most residual gaps are dropped subtitles |
| publisher | **67%** | gazetteer-driven |
| date | **53%** | edition vs reprint years are genuinely ambiguous |

Only ~19% of a typical corpus exposes a DOI or ISBN, so that is the ceiling for
fully automatic, fully correct entries. Everything else is a best-effort
skeleton. Typical agreement lands at 65–75% per field, which is useful as a
starting point but is not a substitute for review — use `review` to find the
weak entries.

On a clean cache, **244 of 258** online lookups (95%) go through `bib_getter`;
the rest fall back to OpenLibrary or Crossref.

The tool also reports its own uncertainty, which is the point of `conf-N` and
`needs-review`: a low-confidence entry is a request for a human, not a claim.

Note that the *fill rates* printed by `evaluate` are higher than these agreement
rates because they measure whether a field was populated, not whether an
independent reader would agree with the value.

## Incremental state

State lives in `<OUTPUT_BIB>.d/state.jsonl` (override with `--workdir`). Each
record stores path, size, mtime and a content fingerprint, so:

- unchanged files are skipped;
- edited files are reprocessed;
- **moved or renamed files are detected** by fingerprint, so they are not
  duplicated.

Network responses are cached in `<workdir>/cache/`.

## Exit behaviour

- A file that cannot be read is recorded with an error and skipped; one bad
  document does not abort the run.
- The `.bib` is written atomically (temp file, then rename).
- If the generated BibLaTeX fails to re-parse, the write is refused with an
  error naming the output file.

## Development

```console
$ cargo test                       # 60 unit tests
$ cargo build --release
```

Source layout:

| file | responsibility |
|---|---|
| `main.rs` | CLI, orchestration, output writing |
| `nameparse.rs` | filename heuristics |
| `doc.rs` | PDF/EPUB/DJVU metadata and text readers |
| `texthints.rs` | title/author/year/journal harvest from text |
| `publishers.rs` | publisher gazetteer |
| `ids.rs` | DOI/ISBN/ISSN extraction and validation |
| `resolve.rs` | Crossref and OpenLibrary clients + `bib_getter` bridge, disk cache |
| `fusion.rs` | merges evidence into one entry, computes confidence |
| `normalize.rs` | HTML/entity/whitespace scrubbing |
| `citekey.rs` | `SurnameYear` keys with letter disambiguation |
| `bibtex.rs` | entry model; serialisation via the `biblatex` crate |
| `state.rs` | incremental state and fingerprints |
| `evaluate.rs` | coverage/suspects report |

Comparison harness used to produce the accuracy table, in `scripts/`:
`sample.py` (stratified sample), `evidence.sh` (per-file evidence sheets),
`compare.py` (field agreement), `make_llm_bib.py` (reference `.bib`).

## Licence

GPL-3.0-or-later.
