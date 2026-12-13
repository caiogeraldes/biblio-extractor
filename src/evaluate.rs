//! Batch evaluation harness (dev tool).
//!
//! Scores the extraction heuristics against the corpus so changes can be
//! measured instead of guessed. Prints per-field fill rates and flags values
//! that look wrong.

use anyhow::Result;
use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;

#[derive(Default, serde::Serialize)]
pub struct FieldStats {
    pub total: usize,
    pub present: HashMap<String, usize>,
    pub suspicious: HashMap<String, Vec<String>>,
}

pub fn run(root: &PathBuf, limit: usize, out: &mut dyn Write) -> Result<()> {
    use crate::{doc, fusion, ids, nameparse, publishers, texthints};

    let mut files: Vec<PathBuf> = walkdir::WalkDir::new(root)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
        .map(|e| e.path().to_path_buf())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| matches!(e.to_lowercase().as_str(), "pdf" | "epub" | "djvu"))
                .unwrap_or(false)
        })
        .collect();
    files.sort();
    files.truncate(limit);

    let mut stats = FieldStats::default();
    for p in &files {
        let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy().to_string();
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_lowercase())
            .unwrap_or_default();

        let mut ev = fusion::Evidence {
            rel_path: rel.clone(),
            ext: ext.clone(),
            hints: nameparse::from_path(&rel),
            ..Default::default()
        };
        if let Ok(m) = doc::read_meta(p, &ext) {
            ev.pdf_title = m.title;
            ev.pdf_author = m.author;
            ev.pdf_year = m.year;
            ev.page_count = m.pages;
        }
        let dt = doc::read_text(p, &ext, false, 4).unwrap_or_default();
        ev.text_quality = ids::text_quality(&dt.text);
        ev.text_coverage = dt.coverage;
        if !dt.text.trim().is_empty() {
            let head: String = dt.text.chars().take(60_000).collect();
            ev.dois = ids::find_dois(&head);
            ev.isbns = ids::find_isbns(&head);
            ev.issns = ids::find_issns(&head);
            let th = texthints::harvest(&head);
            ev.text_title = th.title;
            ev.text_authors = th.authors;
            ev.text_year = th.year;
            ev.text_journal = th.journal;
            ev.text_publisher = publishers::find(&head).map(|f| f.name);
        }

        let d = fusion::decide(&ev);
        stats.total += 1;
        for f in ["title", "author", "editor", "date", "publisher", "journal", "doi", "isbn"] {
            if d.entry.has(f) {
                *stats.present.entry(f.to_string()).or_insert(0) += 1;
            }
        }
        // Flag values that look broken.
        if let Some(t) = d.entry.get("title") {
            let bad = t.chars().count() < 3
                || t.to_lowercase().contains("compositor")
                || t.contains("___")
                || t.matches('-').count() >= 4;
            if bad {
                stats
                    .suspicious
                    .entry("title".into())
                    .or_default()
                    .push(format!("{rel} -> {t}"));
            }
        }
        if let Some(a) = d.entry.get("author") {
            let low = a.to_lowercase();
            let bad = a.chars().count() < 3
                || low.contains("edited by")
                || low.starts_with("isbn")
                || low == "by"
                || a.matches('_').count() >= 2;
            if bad {
                stats
                    .suspicious
                    .entry("author".into())
                    .or_default()
                    .push(format!("{rel} -> {a}"));
            }
        }
    }

    writeln!(out, "total: {}", stats.total)?;
    let mut keys: Vec<(&String, &usize)> = stats.present.iter().collect();
    keys.sort_by(|a, b| b.1.cmp(a.1));
    for (k, v) in keys {
        let pct = (*v as f64 / stats.total.max(1) as f64) * 100.0;
        writeln!(out, "  {k:10} {v:5}  {pct:5.1}%")?;
    }
    writeln!(out)?;
    for (field, items) in &stats.suspicious {
        writeln!(out, "SUSPICIOUS {field}: {}", items.len())?;
        for i in items.iter().take(15) {
            writeln!(out, "   {i}")?;
        }
    }
    Ok(())
}
