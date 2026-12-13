//! Staging-directory service.
//!
//! Watches a staging folder for new documents, extracts an entry for each,
//! optionally holds it for review, then files it: the document is moved into
//! the flat directory renamed to `<citekey>.<ext>`, and the entry is merged into
//! the main bibliography with its `file` field rewritten to the new location.
//!
//! Configuration comes from the environment (which is what the systemd unit
//! sets) with `--flag` overrides. The environment is used because the unit is
//! the thing that knows the library paths on a given machine.

use anyhow::{Context as _, Result};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

use crate::{bibtex, citekey, state};

pub struct Config {
    pub collection: PathBuf,
    pub staging: PathBuf,
    pub flat: PathBuf,
    pub bib: PathBuf,
    pub approve: Approve,
    pub min_confidence: u8,
    pub notify: bool,
    pub notify_user: Option<String>,
    pub interval: u64,
    pub ignore: crate::ignore::Ignore,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Approve {
    /// File immediately, unless confidence is below the threshold.
    Auto,
    /// Hold every entry until it is approved through `review`.
    Review,
}

impl Config {
    /// Build from the environment, then apply explicit overrides.
    pub fn from_env(
        collection: Option<PathBuf>,
        staging: Option<PathBuf>,
        flat: Option<PathBuf>,
        bib: Option<PathBuf>,
    ) -> Result<Self> {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());

        let collection = collection
            .or_else(|| env("BIBLIO_COLLECTION").map(PathBuf::from))
            .context(
                "no document collection configured: set BIBLIO_COLLECTION or pass --collection",
            )?;
        let staging = staging
            .or_else(|| env("BIBLIO_STAGING").map(PathBuf::from))
            .unwrap_or_else(|| collection.join("organizar"));
        let flat = flat
            .or_else(|| env("BIBLIO_FLAT").map(PathBuf::from))
            .unwrap_or_else(|| collection.join("flat"));
        let bib = bib
            .or_else(|| env("BIBLIO_BIB").map(PathBuf::from))
            .context("no main bibliography configured: set BIBLIO_BIB or pass --bib")?;

        let approve = match env("BIBLIO_APPROVE").as_deref() {
            Some("auto") => Approve::Auto,
            _ => Approve::Review,
        };
        let min_confidence = env("BIBLIO_MIN_CONFIDENCE")
            .and_then(|v| v.parse().ok())
            .unwrap_or(70);
        let notify = env("BIBLIO_NOTIFY").map(|v| v != "0").unwrap_or(true);
        let interval = env("BIBLIO_WATCH_INTERVAL")
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);

        let ignore = env("BIBLIO_IGNORE")
            .map(PathBuf::from)
            .map(|p| crate::ignore::Ignore::from_file(&p))
            .unwrap_or_default();

        Ok(Config {
            collection,
            staging,
            flat,
            bib,
            approve,
            min_confidence,
            notify,
            notify_user: env("BIBLIO_NOTIFY_USER"),
            interval,
            ignore,
        })
    }

    /// Path written into the `file` field: always relative to the collection
    /// root, so the bibliography stays portable if the library moves.
    fn relative(&self, abs: &Path) -> String {
        abs.strip_prefix(&self.collection)
            .unwrap_or(abs)
            .to_string_lossy()
            .to_string()
    }
}

/// Documents the service considers indexable.
fn is_document(p: &Path) -> bool {
    matches!(
        p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(),
        Some("pdf" | "djvu" | "epub" | "mobi" | "azw3" | "fb2" | "cbz" | "odt")
    )
}

/// Ignore the partial files browsers and cloud clients leave behind while a
/// copy is still in progress; indexing them would produce garbage entries.
fn is_partial(p: &Path) -> bool {
    let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
    name.starts_with('.')
        || name.ends_with(".part")
        || name.ends_with(".crdownload")
        || name.ends_with(".tmp")
        || name.ends_with("~")
}

pub fn run(c: Config) -> Result<()> {
    if !c.staging.exists() {
        std::fs::create_dir_all(&c.staging)
            .with_context(|| format!("creating staging dir {}", c.staging.display()))?;
    }
    std::fs::create_dir_all(&c.flat).ok();

    // Remember what has already been announced so a restart does not spam.
    let seen_path = c
        .staging
        .join(".biblio-seen.jsonl");
    let mut announced: HashSet<String> = std::fs::read_to_string(&seen_path)
        .ok()
        .map(|s| s.lines().map(|l| l.to_string()).collect())
        .unwrap_or_default();

    println!(
        "serving: staging={} flat={} bib={} approve={:?} every {}s",
        c.staging.display(),
        c.flat.display(),
        c.bib.display(),
        c.approve,
        c.interval
    );

    loop {
        match scan_once(&c, &mut announced, &seen_path) {
            Ok(n) if n > 0 => println!("handled {n} document(s)"),
            Ok(_) => {}
            Err(e) => eprintln!("scan error: {e:#}"),
        }
        std::thread::sleep(std::time::Duration::from_secs(c.interval));
    }
}

/// One pass over the staging directory. Returns how many documents were filed.
fn scan_once(c: &Config, announced: &mut HashSet<String>, seen_path: &Path) -> Result<usize> {
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in std::fs::read_dir(&c.staging)? {
        let p = entry?.path();
        if p.is_file() && is_document(&p) && !is_partial(&p) {
            let rel = p.strip_prefix(&c.collection).unwrap_or(&p);
            if !c.ignore.is_empty() && c.ignore.matches(&rel.to_string_lossy()) {
                continue;
            }
            found.push(p);
        }
    }
    found.sort();

    // Announce anything genuinely new.
    let fresh: Vec<&PathBuf> = found
        .iter()
        .filter(|p| !announced.contains(&p.to_string_lossy().to_string()))
        .collect();
    if !fresh.is_empty() && c.notify {
        let names: Vec<String> = fresh
            .iter()
            .filter_map(|p| p.file_name().map(|s| s.to_string_lossy().to_string()))
            .collect();
        notify(
            &format!("{} new document(s) to index", names.len()),
            &names.join("\n"),
            c.notify_user.as_deref(),
        );
        let mut log = String::new();
        for p in &fresh {
            log.push_str(&p.to_string_lossy());
            log.push('\n');
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(seen_path) {
            let _ = f.write_all(log.as_bytes());
        }
        for p in &fresh {
            announced.insert(p.to_string_lossy().to_string());
        }
    }

    let mut filed = 0;
    for path in found {
        match file_one(c, &path) {
            Ok(true) => filed += 1,
            Ok(false) => {}
            Err(e) => eprintln!("cannot file {}: {e:#}", path.display()),
        }
    }
    Ok(filed)
}

/// Extract, decide, then move and record one document.
///
/// Returns false when the document is held for review rather than filed.
fn file_one(c: &Config, path: &Path) -> Result<bool> {
    let workdir = c.staging.join(".biblio-work");
    let decision = crate::extract_entry(&workdir, path, c.collection.clone(), &c.bib)?;

    let manual = c.approve == Approve::Review;
    let unsure = decision.confidence < c.min_confidence;
    if manual || unsure {
        // Leave the file where it is; the reviewer decides its citekey, and
        // moving before that would file it under a wrong name.
        let pending = workdir.join("pending.jsonl");
        std::fs::create_dir_all(&workdir).ok();
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&pending) {
            let _ = writeln!(f, "{}", serde_json::to_string(&decision.entry)?);
        }
        println!(
            "held for review ({}{}): {}",
            decision.confidence,
            if unsure { ", below threshold" } else { "" },
            path.display()
        );
        return Ok(false);
    }

    let key = decision.entry.key.clone();
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("pdf")
        .to_ascii_lowercase();
    let dest = c.flat.join(format!("{key}.{ext}"));

    // Copy then rename, so an interrupted move never loses the only copy.
    let tmp = dest.with_extension(format!("{ext}.part"));
    std::fs::copy(path, &tmp).with_context(|| format!("copying to {}", tmp.display()))?;
    std::fs::rename(&tmp, &dest).with_context(|| format!("renaming to {}", dest.display()))?;

    // Record the new location, relative to the collection root.
    let mut entry = decision.entry.clone();
    entry.set("file", c.relative(&dest));
    append_to_bib(&c.bib, &entry)?;

    std::fs::remove_file(path).ok();
    println!("filed {} -> {}", path.display(), dest.display());
    Ok(true)
}

/// Merge one entry into the main bibliography, keeping it sorted.
pub fn append_to_bib(bib: &Path, entry: &bibtex::Entry) -> Result<()> {
    let mut entries = bibtex::read_bibliography(bib).unwrap_or_default();
    entries.retain(|e| e.key != entry.key);
    entries.push(entry.clone());
    entries.sort_by(|a, b| a.key.to_lowercase().cmp(&b.key.to_lowercase()));
    bibtex::write_bibliography(bib, &entries)
        .with_context(|| format!("writing {}", bib.display()))
}

/// Desktop notification. Runs notify-send as the target user when configured,
/// because a system service has no session of its own.
fn notify(summary: &str, body: &str, user: Option<&str>) {
    let mut cmd = std::process::Command::new("notify-send");
    cmd.args(["--app-name=biblio-extractor", "--icon=document-new", summary, body]);
    if let Some(u) = user {
        let mut c = std::process::Command::new("runuser");
        c.args(["-u", u, "--", "notify-send", "--app-name=biblio-extractor", summary, body]);
        let _ = c.status();
        return;
    }
    let _ = cmd.status();
}
