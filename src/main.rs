//! biblio-extractor: build BibLaTeX entries for a document library.
//!
//! Per file, cheapest evidence first, stopping as soon as something resolves:
//!   1. filename heuristics            (nameparse)
//!   2. embedded metadata              (doc::read_meta)
//!   3. text layer of the first pages  (doc::read_text -> ids, texthints)
//!   4. online resolution              (resolve: Crossref / OpenLibrary)
//!   5. OCR, only when 1-4 gave nothing (extract)

mod backfill;
mod bibtex;
mod citekey;
mod doc;
mod evaluate;
mod extract;
mod fusion;
mod ids;
mod ignore;
mod nameparse;
mod normalize;
mod publishers;
mod resolve;
mod review_ui;
mod serve;
mod state;
mod texthints;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(
    name = "biblio-extractor",
    version,
    about = "Index a folder of documents into a BibLaTeX file",
    long_about = "Walk a folder recursively, read PDF/DJVU/EPUB metadata and text,\n\
                  resolve DOIs and ISBNs online, and write a BibLaTeX (.bib) file.\n\n\
                  Incremental: re-running only processes new or changed files."
)]
struct Cli {
    /// Folder to scan (or a file list when --from-list is used)
    /// [required except for `serve`]
    #[arg(value_name = "INPUT")]
    input: Option<PathBuf>,

    /// BibLaTeX file to write; created or updated in place
    /// [required except for `serve`]
    #[arg(value_name = "OUTPUT_BIB")]
    output: Option<PathBuf>,

    /// Corpus root; the `file` field is written relative to this
    /// [default: INPUT]
    #[arg(long)]
    root: Option<PathBuf>,

    /// Directory for state, cache and generated entries
    /// [default: alongside OUTPUT_BIB, in <output>.d/]
    #[arg(long)]
    workdir: Option<PathBuf>,

    /// Existing .bib whose keys and @string block are reused and reserved
    /// (defaults to OUTPUT_BIB when it already exists)
    #[arg(long)]
    bib: Option<PathBuf>,

    /// Never touch the network
    #[arg(long)]
    offline: bool,

    /// Allow OCR for documents with no text layer (slow)
    #[arg(long)]
    ocr: bool,

    /// Pages of text to sample
    #[arg(long, default_value_t = 10)]
    pages: u32,

    /// Stop after N newly processed files
    #[arg(long)]
    limit: Option<usize>,

    /// Reprocess even if already known
    #[arg(long)]
    force: bool,

    /// Only these extensions, comma separated (pdf,djvu,epub,...)
    #[arg(long)]
    ext: Option<String>,

    /// Process only the files listed in this file (one absolute path per line)
    #[arg(long)]
    from_list: Option<PathBuf>,

    /// Print the provenance of every decision
    #[arg(long)]
    verbose: bool,

    /// File of path patterns to skip (one per line; `#` comments, `*.ext`
    /// globs, `dir/` prefixes). Also read from BIBLIO_IGNORE.
    #[arg(long)]
    ignore: Option<PathBuf>,

    /// How to mark algorithmically generated entries:
    /// keyword (default), options, comment, or off
    #[arg(long, default_value = "keyword")]
    provenance: String,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Walk the input folder and write the output .bib (default)
    Scan,
    /// Summarise what is already indexed
    Status,
    /// Interactive review of generated entries: open each document, fix the
    /// entry, and save the good ones to a .bib
    Review {
        /// Bibliography of hand-curated entries; its `file` paths are skipped
        #[arg(long, default_value = "/home/caiog/proj/acad/bibliografia/biblio.bib")]
        authoritative: PathBuf,
        /// Where approved entries are collected
        #[arg(long, default_value = "passing.bib")]
        passing: PathBuf,
        /// Port for the local review UI
        #[arg(long, default_value_t = 8777)]
        port: u16,
    },
    /// Run as a service: watch the staging directory, index new documents,
    /// file them into the flat directory, and merge entries into the main .bib
    Serve {
        /// Document collection root; `file` fields are relative to this
        #[arg(long)]
        collection: Option<PathBuf>,
        /// Directory to watch for new documents [default: <collection>/organizar]
        #[arg(long)]
        staging: Option<PathBuf>,
        /// Directory finished documents are moved into [default: <collection>/flat]
        #[arg(long)]
        flat: Option<PathBuf>,
        /// The main .bib that entries are merged into [env: BIBLIO_BIB]
        #[arg(long)]
        bib: Option<PathBuf>,
    },
    /// Propose `file` fields for curated entries that have none, so their
    /// documents stop appearing in the review queue
    Backfill {
        /// Accept every proposal at or above this score without asking
        #[arg(long, default_value_t = 92)]
        yes_at: u8,
        /// Lowest score worth showing. Lower catches more, with more noise
        #[arg(long, default_value_t = 55)]
        floor: u8,
        /// Only show proposals, change nothing
        #[arg(long)]
        dry_run: bool,
    },
    /// Dump extracted text (for debugging heuristics)
    DumpText,
    /// Score the heuristics across a sample and report fill rates
    Evaluate,
}

fn main() -> Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("error")).init();
    // Panics on individual files are caught and recorded as failures further
    // in; silence the default hook so one bad document does not spray a
    // backtrace into an unattended run's log.
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let is_file_panic = std::thread::current().name().map_or(true, |n| n != "main");
        if std::env::var_os("BIBLIO_BACKTRACE").is_some() || !is_file_panic {
            default_hook(info);
        }
    }));
    let cli = Cli::parse();

    // `serve` needs no corpus arguments: everything comes from the environment
    // the systemd unit sets. Dispatch it before deriving paths from INPUT.
    if let Some(Cmd::Serve { collection, staging, flat, bib }) = cli.cmd.as_ref() {
        let cfg = serve::Config::from_env(
            collection.clone(),
            staging.clone(),
            flat.clone(),
            bib.clone(),
        )?;
        return serve::run(cfg);
    }

    let input = cli
        .input
        .clone()
        .context("<INPUT> is required (only `serve` omits it)")?;
    let output = cli
        .output
        .clone()
        .context("<OUTPUT_BIB> is required (only `serve` omits it)")?;

    // Defaults derived from the two positional arguments, so the common case is
    // simply: biblio-extractor <INPUT> <OUTPUT.bib>
    // --root wins; otherwise the INPUT directory is the reference point for the
    // `file` field, even when a --from-list is used (the list is just a filter).
    let root = cli.root.clone().unwrap_or_else(|| {
        if input.is_dir() {
            input.clone()
        } else {
            input.parent().map(|p| p.to_path_buf()).unwrap_or_else(|| std::env::current_dir().unwrap_or_default())
        }
    });
    let workdir = if let Some(w) = cli.workdir.clone() {
        w
    } else {
        let mut s = output.clone().into_os_string();
        s.push(".d");
        PathBuf::from(s)
    };
    // Reserve keys from the output file itself when it already exists.
    // `backfill` must not inherit the scan fallback: it would edit the scan's
    // own output while believing it had the curated bibliography.
    let bib = cli.bib.clone().or_else(|| {
        if cli.cmd.as_ref().map(|c| matches!(c, Cmd::Backfill { .. })).unwrap_or(false) {
            None
        } else if output.exists() {
            Some(output.clone())
        } else {
            None
        }
    });

    let ctx = Ctx {
        root,
        output: output.clone(),
        workdir,
        bib,
        offline: cli.offline,
        ocr: cli.ocr,
        pages: cli.pages,
        limit: cli.limit,
        force: cli.force,
        ext: cli.ext.clone(),
        from_list: cli.from_list.clone(),
        verbose: cli.verbose,
        provenance: cli.provenance.clone(),
        ignore: {
            let path = cli
                .ignore
                .clone()
                .or_else(|| std::env::var_os("BIBLIO_IGNORE").map(PathBuf::from));
            match path {
                Some(p) => {
                    let ig = ignore::Ignore::from_file(&p);
                    if ig.is_empty() && !p.exists() {
                        eprintln!("note: ignore file {} does not exist", p.display());
                    }
                    ig
                }
                None => ignore::Ignore::default(),
            }
        },
    };
    std::fs::create_dir_all(&ctx.workdir).context("creating workdir")?;

    match cli.cmd.as_ref().unwrap_or(&Cmd::Scan) {
        Cmd::Scan => scan(&ctx),
        Cmd::Status => status(&ctx),
        Cmd::Review { authoritative, passing, port } => {
            let opts = review_ui::ReviewOpts {
                root: ctx.root.clone(),
                workdir: ctx.workdir.clone(),
                authoritative: authoritative.clone(),
                passing: passing.clone(),
                port: *port,
                ignore: ctx.ignore.clone(),
            };
            review_ui::run(&opts)
        }
        Cmd::Serve { collection, staging, flat, bib } => {
            let cfg = serve::Config::from_env(
                collection.clone(),
                staging.clone(),
                flat.clone(),
                bib.clone(),
            )?;
            serve::run(cfg)
        }
        Cmd::Backfill { yes_at, floor, dry_run } => backfill_cmd(&ctx, *yes_at, *floor, *dry_run),
        Cmd::DumpText => dump_text(&ctx),
        Cmd::Evaluate => evaluate(&ctx),
    }
}

/// Resolved run configuration. Keeps the scan/status/review helpers free of
/// default-derivation logic.
struct Ctx {
    root: PathBuf,
    output: PathBuf,
    workdir: PathBuf,
    bib: Option<PathBuf>,
    offline: bool,
    ocr: bool,
    pages: u32,
    limit: Option<usize>,
    force: bool,
    ext: Option<String>,
    from_list: Option<PathBuf>,
    verbose: bool,
    provenance: String,
    ignore: ignore::Ignore,
}

fn cache_dir(c: &Ctx) -> PathBuf {
    c.workdir.join("cache")
}

fn entries_path(c: &Ctx) -> PathBuf {
    c.workdir.join("entries.jsonl")
}

fn status(c: &Ctx) -> Result<()> {
    let st = state::State::open(&c.workdir)?;
    let total = st.len();
    let ok = st.all().filter(|r| r.error.is_none()).count();
    let review_n = st.all().filter(|r| r.needs_review).count();
    let with_key = st.all().filter(|r| r.citekey.is_some()).count();
    let high = st.all().filter(|r| r.confidence >= 80).count();
    println!("known files : {total}");
    println!("  succeeded : {ok}");
    println!("  errored   : {}", total - ok);
    println!("  with key  : {with_key}");
    println!("  conf>=80  : {high}");
    println!("  to review : {review_n}");
    println!("state file  : {}", st.file().display());
    Ok(())
}

fn review(c: &Ctx) -> Result<()> {
    let st = state::State::open(&c.workdir)?;
    let mut items: Vec<_> = st.all().filter(|r| r.needs_review).collect();
    items.sort_by_key(|r| r.confidence);
    for r in items {
        println!(
            "[{:3}] {}{}\n      key={:?} doi={:?} isbn={:?}",
            r.confidence,
            r.rel_path,
            if r.error.is_some() { "  <ERROR>" } else { "" },
            r.citekey,
            r.doi,
            r.isbn
        );
    }
    Ok(())
}

fn evaluate(c: &Ctx) -> Result<()> {
    let limit = c.limit.unwrap_or(200);
    let mut out = std::io::stdout();
    evaluate::run(&c.root, limit, &mut out)
}

/// Interactive `backfill`: propose `file` links for path-less curated entries.
///
/// Reads the queue from the workdir, asks `backfill::propose` what it thinks,
/// then walks the proposals one at a time. Nothing is written without a `y`
/// (or a score at or above `--yes-at`), because a wrong merge attaches a
/// citation to the wrong document and is easy to miss later.
fn backfill_cmd(c: &Ctx, yes_at: u8, floor: u8, dry_run: bool) -> Result<()> {
    let p = c.workdir.join("entries.jsonl");
    if !p.exists() {
        anyhow::bail!(
            "no entries at {} — run `scan` first, or point --workdir at an existing run",
            p.display()
        );
    }
    let mut queued: Vec<(String, String, String)> = Vec::new();
    for line in std::fs::read_to_string(&p)?.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(e) = serde_json::from_str::<bibtex::Entry>(line) {
            let Some(file) = e.get("file") else { continue };
            queued.push((
                file.to_string(),
                e.get("title").unwrap_or("").to_string(),
                e.get("author").or_else(|| e.get("editor")).unwrap_or("").to_string(),
            ));
        }
    }

    // Never silently fall back to the scan's own output: `backfill` is about
    // the curated bibliography, and defaulting to check.bib finds no path-less
    // entries and reports a clean result, which reads like success.
    let bib = c.bib.clone().ok_or_else(|| {
        anyhow::anyhow!(
            "backfill needs the curated bibliography: pass --bib /path/to/biblio.bib"
        )
    })?;
    if !bib.exists() {
        anyhow::bail!("{} does not exist", bib.display());
    }
    let props = backfill::propose(&bib, &queued, floor);
    if props.is_empty() {
        println!(
            "no proposals — every queued document looks unrelated to the path-less entries in {}",
            bib.display()
        );
        return Ok(());
    }
    println!(
        "{} proposal(s) against {}\n",
        props.len(),
        bib.display()
    );
    if !dry_run && backfill::git_dirty(&bib) {
        println!(
            "note: {} has uncommitted changes; a .bib.bak is written before each edit\n",
            bib.display()
        );
    }

    let mut applied = 0usize;
    let mut skipped = 0usize;
    for (n, pr) in props.iter().enumerate() {
        let auto = pr.score >= yes_at;
        println!(
            "[{}/{}] score {}  {}\n   document : {}\n   entry    : {} — {}\n   attach   : {}",
            n + 1,
            props.len(),
            pr.score,
            if auto { "(auto)" } else { "" },
            pr.doc_title,
            pr.key,
            pr.bib_title,
            pr.file
        );
        for r in &pr.reasons {
            println!("   · {r}");
        }
        let accept = if dry_run {
            false
        } else if auto {
            true
        } else {
            use std::io::Write;
            print!("   attach? [y/N] ");
            std::io::stdout().flush().ok();
            let mut line = String::new();
            std::io::stdin().read_line(&mut line)?;
            matches!(line.trim().to_ascii_lowercase().as_str(), "y" | "yes")
        };

        if !accept {
            skipped += 1;
            if !dry_run {
                println!();
            }
            continue;
        }
        match backfill::apply(&bib, &pr.key, &pr.file) {
            Ok(()) => {
                applied += 1;
                println!("   attached to {}\n", pr.key);
            }
            Err(e) => println!("   not applied: {e:#}\n"),
        }
    }

    if dry_run {
        println!("\ndry run: {} proposal(s) shown, nothing written", props.len());
    } else {
        println!("\n{applied} attached, {skipped} skipped");
    }
    Ok(())
}

fn dump_text(c: &Ctx) -> Result<()> {
    let mut n = 0usize;
    for entry in walkdir::WalkDir::new(&c.root).into_iter().filter_map(|e| e.ok()) {
        if !entry.file_type().is_file() {
            continue;
        }
        let p = entry.path();
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).unwrap_or_default();
        if !matches!(ext.as_str(), "pdf" | "djvu" | "epub") {
            continue;
        }
        println!("===== {}", p.display());
        match extract::process_file(p) {
            Ok(t) => {
                let head: String = t.chars().take(4000).collect();
                println!("{head}");
            }
            Err(e) => println!("ERROR: {e:#}"),
        }
        n += 1;
        if let Some(l) = c.limit {
            if n >= l {
                break;
            }
        }
    }
    Ok(())
}

fn scan(c: &Ctx) -> Result<()> {
    let mut st = state::State::open(&c.workdir)?;
    let resolver = resolve::Resolver::new(cache_dir(c), c.offline)?;

    // Reserve every key already in the target .bib and in our own history so
    // nothing is ever reused.
    let mut taken: HashSet<String> = HashSet::new();
    if let Some(bib) = &c.bib {
        if let Ok(s) = std::fs::read_to_string(bib) {
            for k in bibtex::existing_keys(&s) {
                taken.insert(k);
            }
        }
    }
    for r in st.all() {
        if let Some(k) = &r.citekey {
            taken.insert(k.clone());
        }
    }

    let exts: Option<HashSet<String>> = c.ext.as_ref().map(|e| {
        e.split(',').map(|x| x.trim().to_lowercase()).filter(|x| !x.is_empty()).collect()
    });

    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(list) = &c.from_list {
        // Explicit file list: process exactly these, ignoring the walk.
        let content = std::fs::read_to_string(list)
            .with_context(|| format!("reading --from-list {}", list.display()))?;
        for line in content.lines() {
            let p = line.trim();
            if p.is_empty() || p.starts_with('#') {
                continue;
            }
            let pb = PathBuf::from(p);
            if pb.is_file() {
                files.push(pb);
            } else {
                eprintln!("skip (missing): {p}");
            }
        }
    } else {
        for entry in walkdir::WalkDir::new(&c.root).follow_links(false).into_iter().filter_map(|e| e.ok()) {
            if !entry.file_type().is_file() {
                continue;
            }
            let p = entry.path();
            let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).unwrap_or_default();
            if !doc::is_supported(&ext) {
                continue;
            }
            if let Some(f) = &exts {
                if !f.contains(&ext) {
                    continue;
                }
            }
            files.push(p.to_path_buf());
        }
    }
    // Drop anything the user has said they will never cite.
    if !c.ignore.is_empty() {
        let before = files.len();
        files.retain(|p| {
            let rel = p.strip_prefix(&c.root).unwrap_or(p);
            !c.ignore.matches(&rel.to_string_lossy())
        });
        let dropped = before - files.len();
        if dropped > 0 {
            eprintln!("ignoring {dropped} path(s) per the ignore list");
        }
    }
    files.sort();
    eprintln!("found {} candidate documents", files.len());

    let (mut processed, mut skipped, mut failed) = (0usize, 0usize, 0usize);

    for path in files {
        if let Some(lim) = c.limit {
            if processed >= lim {
                eprintln!("reached --limit {lim}");
                break;
            }
        }
        let meta = match std::fs::metadata(&path) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let size = meta.len();
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let abs = path.to_string_lossy().to_string();

        if !c.force && st.up_to_date(&abs, size, mtime) {
            skipped += 1;
            continue;
        }

        let rel = path.strip_prefix(&c.root).unwrap_or(&path).to_string_lossy().to_string();
        let ext = path.extension().and_then(|e| e.to_str()).map(|e| e.to_lowercase()).unwrap_or_default();
        let fp = state::fingerprint(&path, size).unwrap_or_default();

        if c.verbose {
            if let Some(prev) = st.find_by_fingerprint(&fp) {
                if prev.path != abs {
                    eprintln!("note: {} has same content as {}", abs, prev.path);
                }
            }
        }

        // A panic in any extraction heuristic must not abort a multi-hour
        // scan. Catch it and record the file as failed, exactly like an Err.
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            process_one(c, &resolver, &path, &rel, &ext)
        }))
        .unwrap_or_else(|payload| {
            let msg = payload
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| payload.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            Err(anyhow::anyhow!("panic while processing: {msg}"))
        });

        match outcome {
            Ok((mut decision, doi, isbn)) => {
                let fallback = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().to_string())
                    .unwrap_or_default();
                // Strip hash/ISBN debris from the fallback so a download id can
                // never become part of a citekey.
                let fallback = {
                    let re_hex = regex::Regex::new(r"[0-9a-f]{16,}").unwrap();
                    let cleaned = re_hex.replace_all(&fallback, " ").to_string();
                    cleaned.split_whitespace().collect::<Vec<_>>().join("_")
                };
                let base = citekey::base_key(
                    decision.entry.get("author").or_else(|| decision.entry.get("editor")),
                    decision.entry.get("date"),
                    &fallback,
                );
                let key = citekey::disambiguate(&base, &taken);
                taken.insert(key.clone());
                decision.entry.key = key.clone();
                decision.entry.provenance = decision.provenance.clone();
                // Stamp the entry as algorithmically generated so it can never
                // be mistaken for hand-curated work.
                bibtex::tag_generated(
                    &mut decision.entry,
                    bibtex::ProvenanceMode::parse(&c.provenance),
                    decision.confidence,
                    decision.needs_review,
                );

                let rec = state::FileRecord {
                    path: abs.clone(),
                    rel_path: rel.clone(),
                    size,
                    mtime,
                    fingerprint: fp,
                    ext,
                    citekey: Some(key.clone()),
                    confidence: decision.confidence,
                    needs_review: decision.needs_review,
                    processed_at: state::now(),
                    provenance: decision.provenance.clone(),
                    doi,
                    isbn,
                    error: None,
                };
                append_entry(c, &decision.entry)?;
                st.record(rec)?;

                if c.verbose {
                    eprintln!(
                        "OK [{:3}] {:<12} {:<44} {}",
                        decision.confidence,
                        decision.entry.entry_type,
                        rel.chars().take(44).collect::<String>(),
                        key
                    );
                    for pr in &decision.provenance {
                        eprintln!("        {pr}");
                    }
                    if let Some(t) = decision.entry.get("title") {
                        eprintln!("        title = {t}");
                    }
                }
                processed += 1;
            }
            Err(e) => {
                eprintln!("FAIL {}: {e:#}", abs);
                // Keep a machine-readable trail of failures, including the file
                // path, so a long unattended run can be triaged afterwards.
                let log = entries_path(c).with_file_name("failures.log");
                if let Ok(mut f) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&log)
                {
                    let _ = writeln!(f, "{}\t{:#}", abs, e);
                }
                st.record(state::FileRecord {
                    path: abs.clone(),
                    rel_path: rel,
                    size,
                    mtime,
                    fingerprint: fp,
                    ext,
                    citekey: None,
                    confidence: 0,
                    needs_review: true,
                    processed_at: state::now(),
                    provenance: vec![],
                    doi: None,
                    isbn: None,
                    error: Some(format!("{e:#}")),
                })?;
                failed += 1;
            }
        }
    }

    st.compact()?;
    eprintln!("done: {processed} processed, {skipped} up-to-date, {failed} failed");

    // Write the requested .bib file. Entries are serialised by the biblatex
    // crate and the result is re-parsed, so a corrupt file cannot be produced
    // silently.
    write_output(c)?;
    eprintln!("wrote {}", c.output.display());
    Ok(())
}

/// Serialise every collected entry to `c.output`, preserving any existing
/// @string block and refusing to produce a file that does not re-parse.
fn write_output(c: &Ctx) -> Result<()> {
    // entries.jsonl is append-only, so a reprocessed file leaves its previous
    // entry behind. Collapse to one entry per citekey, keeping the last written
    // (the newest result).
    let mut by_key: std::collections::BTreeMap<String, bibtex::Entry> = std::collections::BTreeMap::new();
    let p = entries_path(c);
    if p.exists() {
        for line in std::fs::read_to_string(&p)?.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(e) = serde_json::from_str::<bibtex::Entry>(line) {
                by_key.insert(e.key.clone(), e);
            }
        }
    }
    // A document that was renamed gets a new citekey but the same content, so
    // also collapse on the `file` field, keeping one entry per document path.
    let mut seen_files: std::collections::HashSet<String> = std::collections::HashSet::new();
    let entries: Vec<bibtex::Entry> = by_key
        .into_values()
        .filter(|e| match e.get("file") {
            Some(f) => seen_files.insert(f.to_string()),
            None => true,
        })
        .collect();
    let mut strings: Vec<(String, String)> = Vec::new();
    if let Some(bib) = &c.bib {
        if let Ok(s) = std::fs::read_to_string(bib) {
            strings = bibtex::existing_strings(&s);
        }
    }
    // Render entry by entry and quarantine anything that will not parse, so a
    // single corrupt document can never block the whole bibliography. The bad
    // ones are written to <output>.skipped with the reason and the file path.
    let mut rendered = String::new();
    for (k, v) in &strings {
        rendered.push_str(&format!("@string{{{k} = {{{v}}}}}\n"));
    }
    if !strings.is_empty() {
        rendered.push('\n');
    }
    let mut sorted: Vec<&bibtex::Entry> = entries.iter().collect();
    sorted.sort_by(|a, b| {
        a.key.to_lowercase()
            .cmp(&b.key.to_lowercase())
            .then(a.key.cmp(&b.key))
    });

    let skipped_path = c.output.with_extension("skipped");
    let mut skipped = String::new();
    let mut ok = 0usize;
    for e in sorted {
        let one = bibtex::render_entry(e);
        if bibtex::parses(&one) {
            rendered.push_str(&one);
            ok += 1;
        } else {
            let why = bibtex::parse_error(&one).unwrap_or_else(|| "unparseable".into());
            let file = e.get("file").unwrap_or("<no file field>");
            skipped.push_str(&format!("{}\t{}\t{}\n", e.key, file, why));
        }
    }
    if !skipped.is_empty() {
        let _ = std::fs::write(&skipped_path, &skipped);
        eprintln!(
            "warning: {} entries could not be rendered and were skipped; see {}",
            skipped.lines().count(),
            skipped_path.display()
        );
    }
    eprintln!("wrote {ok} entries");
    let _ = &skipped_path;
    if let Some(parent) = c.output.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let tmp = c.output.with_extension("bib.tmp");
    std::fs::write(&tmp, rendered)?;
    std::fs::rename(&tmp, &c.output)?;
    Ok(())
}

fn append_entry(c: &Ctx, e: &bibtex::Entry) -> Result<()> {
    let p = entries_path(c);
    let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&p)?;
    writeln!(f, "{}", serde_json::to_string(e)?)?;
    Ok(())
}

/// Extract one document into an entry, for the service.
///
/// Reuses the exact pipeline `scan` uses, so a document filed by the service is
/// identical to one produced by a batch run.
pub fn extract_entry(
    workdir: &Path,
    path: &Path,
    collection: PathBuf,
    bib: &Path,
) -> Result<fusion::Decision> {
    let ctx = Ctx {
        root: collection,
        output: workdir.join("serve.bib"),
        workdir: workdir.to_path_buf(),
        bib: None,
        offline: false,
        ocr: false,
        pages: 10,
        limit: None,
        force: true,
        ext: None,
        from_list: None,
        verbose: false,
        provenance: "keyword".into(),
        ignore: crate::ignore::Ignore::default(),
    };
    std::fs::create_dir_all(workdir).ok();
    let resolver = resolve::Resolver::new(workdir.join("cache"), false)?;
    let rel = path.to_string_lossy().to_string();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let (mut decision, _, _) = process_one(&ctx, &resolver, path, &rel, &ext)?;

    // Give the entry the same citekey a batch run would: Author+Year with
    // disambiguation against the main bibliography. Without this the service
    // would file every document under an empty key.
    let existing: Vec<String> = bibtex::read_bibliography(&bib)
        .map(|v| v.into_iter().map(|e| e.key).collect())
        .unwrap_or_default();
    let taken: std::collections::HashSet<String> = existing.into_iter().collect();

    let fallback = path
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let fallback = {
        let re_hex = regex::Regex::new(r"[0-9a-f]{16,}").unwrap();
        let cleaned = re_hex.replace_all(&fallback, " ").to_string();
        cleaned.split_whitespace().collect::<Vec<_>>().join("_")
    };
    let base = citekey::base_key(
        decision.entry.get("author").or_else(|| decision.entry.get("editor")),
        decision.entry.get("date"),
        &fallback,
    );
    let key = citekey::disambiguate(&base, &taken);
    decision.entry.key = key;
    decision.entry.provenance = decision.provenance.clone();
    bibtex::tag_generated(
        &mut decision.entry,
        bibtex::ProvenanceMode::Keyword,
        decision.confidence,
        decision.needs_review,
    );
    Ok(decision)
}

fn process_one(
    c: &Ctx,
    resolver: &resolve::Resolver,
    path: &Path,
    rel: &str,
    ext: &str,
) -> Result<(fusion::Decision, Option<String>, Option<String>)> {
    let mut ev = fusion::Evidence {
        rel_path: rel.to_string(),
        ext: ext.to_string(),
        hints: nameparse::from_path(rel),
        ..Default::default()
    };

    // Step 2: embedded metadata.
    if let Ok(m) = doc::read_meta(path, ext) {
        ev.pdf_title = m.title;
        ev.pdf_author = m.author;
        ev.pdf_year = m.year;
        ev.pdf_keywords = m.keywords;
        ev.page_count = m.pages;
        if let Some(i) = &m.isbn {
            if ids::valid_isbn(i) {
                ev.isbns.push(ids::normalize_isbn(i));
            }
        }
    }

    // Step 3: text layer of the first pages.
    let dt = doc::read_text(path, ext, c.ocr, c.pages).unwrap_or_default();
    ev.text_quality = ids::text_quality(&dt.text);
    ev.used_ocr = dt.from_ocr;
    ev.text_coverage = dt.coverage;
    if !dt.text.trim().is_empty() {
        let head: String = dt.text.chars().take(60_000).collect();
        ev.dois = ids::find_dois(&head);
        ev.isbns.extend(ids::find_isbns(&head));
        ev.issns = ids::find_issns(&head);
        let th = texthints::harvest(&head);
        ev.text_title = th.title.map(|t| texthints::strip_doi_line(&t));
        ev.text_authors = th.authors;
        ev.text_year = th.year;
        ev.text_journal = th.journal;
        ev.text_publisher = publishers::find(&head).map(|f| f.name);
    }

    // Choose the identifier to resolve: filename first, then text.
    let mut doi = ev.hints.doi.clone().or_else(|| ev.dois.first().cloned());
    let mut isbn = ev.hints.isbn.clone().or_else(|| ev.isbns.first().cloned());
    if let Some(i) = &isbn {
        if !ids::valid_isbn(i) {
            isbn = None;
        }
    }
    if let Some(d) = &doi {
        if ids::find_dois(d).is_empty() {
            doi = None;
        }
    }

    // Step 4: online resolution. bib_getter (doi.org / ottobib) first, because
    // it returns a ready record; OpenLibrary/Crossref only as a fallback.
    if let Some(d) = &doi {
        if let Some(r) = resolver.resolve_doi_preferred(d) {
            ev.resolved = Some(r);
        }
    }
    if ev.resolved.is_none() {
        if let Some(i) = &isbn {
            if let Some(r) = resolver.resolve_isbn_preferred(i) {
                ev.resolved = Some(r);
            }
        }
    }

    let decision = fusion::decide(&ev);
    Ok((decision, doi, isbn))
}
