//! Match documents in the review queue against curated entries that have no
//! `file` field.
//!
//! The bibliography has hundreds of entries that were typed in by hand without
//! a `file` path. Those documents therefore look uncurated to the review queue
//! and keep coming back. This module proposes "this document is probably that
//! entry" so the reviewer can confirm the link, and writes the `file` field only
//! when told to.
//!
//! Nothing here writes by itself: a wrong merge silently deletes a citation, so
//! the output is always a proposal for a human decision.

use crate::bibtex;
use std::collections::HashMap;
use std::path::Path;

/// A proposed link between a corpus document and a curated entry.
pub struct Proposal {
    /// Citekey of the curated entry that would receive the `file` field.
    pub key: String,
    /// Path the document would get, relative to the collection root.
    pub file: String,
    /// Document title found in the queue (for display).
    pub doc_title: String,
    /// Curated entry title (for display).
    pub bib_title: String,
    /// 0-100: how sure the matcher is.
    pub score: u8,
    /// Why it matched, in words, so the reviewer can judge quickly.
    pub reasons: Vec<String>,
}

/// Fold a string: strip accents, LaTeX commands and punctuation, lowercase.
fn fold(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            // Drop a LaTeX command and any braces that follow it.
            for n in chars.by_ref() {
                if n.is_alphabetic() {
                    continue;
                }
                break;
            }
            continue;
        }
        for f in c.to_lowercase() {
            out.push(f);
        }
    }
    let mut acc = String::with_capacity(out.len());
    for c in out.chars() {
        match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' | 'å' => acc.push('a'),
            'é' | 'è' | 'ê' | 'ë' => acc.push('e'),
            'í' | 'ì' | 'î' | 'ï' => acc.push('i'),
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => acc.push('o'),
            'ú' | 'ù' | 'û' | 'ü' => acc.push('u'),
            'ç' => acc.push('c'),
            'ñ' => acc.push('n'),
            'ß' => acc.push_str("ss"),
            c if c.is_alphanumeric() => acc.push(c),
            _ => acc.push(' '),
        }
    }
    acc.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Surname set from a BibTeX name list.
fn surnames(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in v.split(" and ") {
        let p = part.replace(['{', '}'], "");
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        let sur = if let Some(i) = p.find(',') {
            p[..i].to_string()
        } else {
            p.split_whitespace().last().unwrap_or("").to_string()
        };
        let sur = fold(&sur);
        if !sur.is_empty() && !out.contains(&sur) {
            out.push(sur);
        }
    }
    out
}

fn years(v: &str) -> Vec<String> {
    v.split(|c: char| !c.is_ascii_digit())
        .filter(|s| s.len() == 4 && s.starts_with("1") || s.len() == 4 && s.starts_with("20"))
        .map(|s| s.to_string())
        .collect()
}

/// Similarity of two titles, 0.0..=1.0, on normalised word multisets.
fn title_similarity(a: &str, b: &str) -> f32 {
    let (fa, fb) = (fold(a), fold(b));
    if fa.is_empty() || fb.is_empty() {
        return 0.0;
    }
    // Deduplicate: a title that repeats a word must not score above 1.0.
    let mut wa: Vec<&str> = fa.split(' ').filter(|w| w.len() > 1).collect();
    let mut wb: Vec<&str> = fb.split(' ').filter(|w| w.len() > 1).collect();
    wa.sort_unstable();
    wa.dedup();
    wb.sort_unstable();
    wb.dedup();
    if wa.is_empty() || wb.is_empty() {
        return 0.0;
    }
    let common = wa.iter().filter(|w| wb.contains(w)).count();
    // Dice coefficient over the two word sets.
    ((2.0 * common as f32) / ((wa.len() + wb.len()) as f32)).min(1.0)
}

/// Title words that say nothing about which work it is.
const STOP: &[&str] = &[
    "the", "a", "an", "of", "in", "on", "and", "or", "to", "for", "with", "de", "la", "le",
    "les", "der", "die", "das", "und", "volume", "vol", "edition", "ed", "edited", "by",
    "new", "studies", "introduction", "handbook", "companion",
];

fn distinctive(title: &str) -> Vec<String> {
    fold(title)
        .split(' ')
        .filter(|w| w.len() > 3 && !STOP.contains(w))
        .map(|w| w.to_string())
        .collect()
}

/// Build proposals for every queued document that plausibly equals a curated
/// entry without a `file` field.
///
/// `queued` is (relative path, Title, Author) as found in the review queue.
pub fn propose(bib: &Path, queued: &[(String, String, String)]) -> Vec<Proposal> {
    let Some(entries) = bibtex::read_bibliography(bib) else {
        return Vec::new();
    };

    // Only entries that lack a path can be "found" — one that has a file is
    // already linked to its document.
    let candidates: Vec<_> = entries
        .iter()
        .filter(|e| e.get("file").is_none())
        .collect();

    let mut by_surname: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, e) in candidates.iter().enumerate() {
        let names = e.get("author").or_else(|| e.get("editor")).unwrap_or("");
        for sn in surnames(names) {
            by_surname.entry(sn).or_default().push(i);
        }
    }

    let mut out = Vec::new();
    for (file, title, author) in queued {
        let mut best: Option<Proposal> = None;
        for sn in surnames(author) {
            let Some(idxs) = by_surname.get(&sn) else {
                continue;
            };
            for &ci in idxs {
                let e = candidates[ci];
                let bt = e.get("title").unwrap_or("");
                let sim = title_similarity(title, bt);
                let dy = years(e.get("date").unwrap_or(""));
                let gy = years(&find_year(title));
                let _ = gy;

                let mut score: i32 = 0;
                let mut reasons = Vec::new();
                score += 45;
                reasons.push(format!("author “{sn}” matches"));
                if sim >= 0.75 {
                    score += 40;
                    reasons.push(format!("titles ~{:.0}% alike", sim * 100.0));
                } else if sim >= 0.45 {
                    score += 20;
                    reasons.push(format!("titles ~{:.0}% alike", sim * 100.0));
                } else {
                    score -= 15;
                }
                // A distinctive word (a name, a rare noun) in common is strong.
                let dt: Vec<String> = distinctive(title);
                let db: Vec<String> = distinctive(bt);
                let shared: Vec<&String> = dt.iter().filter(|w| db.contains(w)).collect();
                if shared.len() >= 2 {
                    score += 10;
                    reasons.push(format!("shares {:?}", shared));
                }
                if !dy.is_empty() {
                    reasons.push(format!("entry dated {}", dy[0]));
                }
                let score = score.clamp(0, 100) as u8;
                if score >= 55 && best.as_ref().map(|b| score > b.score).unwrap_or(true) {
                    best = Some(Proposal {
                        key: e.key.clone(),
                        file: file.clone(),
                        doc_title: title.clone(),
                        bib_title: bt.to_string(),
                        score,
                        reasons,
                    });
                }
            }
        }
        if let Some(p) = best {
            out.push(p);
        }
    }
    // One entry can only carry one `file`. When two documents in the corpus
    // match the same curated entry (a duplicate download), keep the better
    // score so the list has one line per entry.
    out.sort_by(|a, b| b.score.cmp(&a.score));
    let mut seen_keys: Vec<String> = Vec::new();
    out.retain(|p| {
        if seen_keys.contains(&p.key) {
            return false;
        }
        seen_keys.push(p.key.clone());
        true
    });
    out
}

fn find_year(s: &str) -> String {
    s.split(|c: char| !c.is_ascii_digit())
        .find(|t| t.len() == 4)
        .unwrap_or("")
        .to_string()
}

/// Attach a `file` path to a curated entry and rewrite the bibliography.
///
/// Refuses if the entry already has a different `file`, so a mistaken merge
/// cannot overwrite real data.
pub fn apply(bib: &Path, key: &str, file: &str) -> anyhow::Result<()> {
    let mut entries = bibtex::read_bibliography(bib)
        .ok_or_else(|| anyhow::anyhow!("cannot parse {}", bib.display()))?;
    let Some(e) = entries.iter_mut().find(|e| e.key == key) else {
        anyhow::bail!("no entry {key} in {}", bib.display());
    };
    if let Some(existing) = e.get("file") {
        if existing != file {
            anyhow::bail!("{key} already has file = {existing}; refusing to overwrite");
        }
        return Ok(());
    }
    e.set("file", file);
    entries.sort_by(|a, b| a.key.to_lowercase().cmp(&b.key.to_lowercase()));
    bibtex::write_bibliography(bib, &entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_accents_and_latex() {
        assert_eq!(fold("Acuña-Fariña"), "acuna farina");
        assert_eq!(fold("de Gruyter"), "de gruyter");
        assert_eq!(fold(r"Vandenhoeck \& Ruprecht"), "vandenhoeck ruprecht");
    }

    #[test]
    fn surnames_handles_both_orders() {
        assert_eq!(surnames("Baker, Mark C."), vec!["baker"]);
        assert_eq!(surnames("Mark C. Baker"), vec!["baker"]);
        let both = surnames("A. Smith and B. Jones");
        assert!(both.contains(&"smith".to_string()) && both.contains(&"jones".to_string()));
    }

    #[test]
    fn title_similarity_is_lenient_but_not_gullible() {
        let s = title_similarity(
            "The Ancient Greek and Latin Dependency Treebanks",
            "Ancient Greek and Latin Dependency Treebanks",
        );
        assert!(s > 0.8, "obvious match scored {s}");
        let d = title_similarity("Autobiography of Red", "The Beauty of the Husband");
        assert!(d < 0.3, "unrelated titles scored {d}");
    }

    #[test]
    fn merge_refuses_to_overwrite_an_existing_file() {
        let tmp = std::env::temp_dir().join("merge_guard.bib");
        std::fs::write(
            &tmp,
            "@book{A,\n  title = {T},\n  file = {flat/original.pdf},\n}\n",
        )
        .unwrap();
        let err = apply(&tmp, "A", "flat/other.pdf").unwrap_err().to_string();
        assert!(err.contains("refusing to overwrite"), "{err}");
        // The original value must survive.
        let after = std::fs::read_to_string(&tmp).unwrap();
        assert!(after.contains("flat/original.pdf"));
    }

    #[test]
    fn merge_sets_file_when_absent() {
        let tmp = std::env::temp_dir().join("merge_ok.bib");
        std::fs::write(&tmp, "@book{A,\n  title = {T},\n}\n").unwrap();
        apply(&tmp, "A", "flat/a.pdf").unwrap();
        let after = std::fs::read_to_string(&tmp).unwrap();
        assert!(after.contains("file = {flat/a.pdf}"), "{after}");
    }
}


#[cfg(test)]
mod similarity_bounds {
    use super::*;
    #[test]
    fn similarity_never_exceeds_one() {
        // Repeated words used to push the Dice score above 1.0.
        let s = title_similarity("a book of the book", "book book book");
        assert!(s <= 1.0, "score {s} > 1");
        let exact = title_similarity(
            "The Book of Why: The New Science of Cause and Effect",
            "The Book of Why: A new Science of Cause and Effect",
        );
        assert!(exact <= 1.0 && exact > 0.7, "{exact}");
    }
}
