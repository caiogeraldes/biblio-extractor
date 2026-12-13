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
    let dice = (2.0 * common as f32) / ((wa.len() + wb.len()) as f32);
    // Containment: when one title is the other plus a subtitle, every word of
    // the shorter one appears in the longer. "Luwian Identities" against
    // "Luwian Identities: Culture, Language and Religion…" is a match, but Dice
    // scores it 0.4 because the long title adds seven words.
    //
    // Counted over *distinctive* words only: two unrelated titles still share
    // "of" and "the", and a short one would otherwise score a perfect match.
    let da: Vec<&str> = wa.iter().copied().filter(|w| !STOP.contains(w)).collect();
    let db: Vec<&str> = wb.iter().copied().filter(|w| !STOP.contains(w)).collect();
    let containment = if da.is_empty() || db.is_empty() {
        0.0
    } else {
        let shared = da.iter().filter(|w| db.contains(w)).count();
        (shared as f32) / (da.len().min(db.len()) as f32)
    };
    (dice.max(containment)).min(1.0)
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

/// Normalise a file value for "is this path already used" comparison.
fn normalise_file(f: &str) -> String {
    f.replace("\\_", "_")
        .replace('\\', "")
        .trim()
        .trim_start_matches('/')
        .trim_start_matches("mnt/drive/docs/")
        .to_string()
}

/// Does this entry describe a whole multi-volume set rather than one book?
///
/// `@mvbook`/`@mvcollection` are explicitly multi-volume, and an entry with a
/// `volumes` field covers several physical books. Either way each volume is its
/// own document with its own entry, so attaching one PDF to the parent
/// misrepresents the set.
fn is_container(e: &bibtex::Entry, all: &[bibtex::Entry]) -> bool {
    if matches!(
        e.entry_type.as_str(),
        "mvbook" | "mvcollection" | "mvproceedings"
    ) {
        return true;
    }
    if e.get("volumes").is_some() {
        return true;
    }
    // An entry that names its own `volume` is one member of a set, not the set.
    if e.get("volume").is_some() {
        return false;
    }
    // Otherwise: a title shared by numbered siblings makes this their parent.
    let Some(t) = e.get("title") else { return false };
    let mine = fold(t);
    if mine.is_empty() {
        return false;
    }
    let mut siblings = 0;
    for other in all {
        if other.key == e.key {
            continue;
        }
        let Some(ot) = other.get("title") else { continue };
        if fold(ot) == mine && other.get("volume").is_some() {
            siblings += 1;
        }
    }
    siblings >= 1
}

/// Language implied by a title, when it says so outright.
///
/// Kühner wrote a Greek *and* a Latin grammar with near-identical titles, and
/// word overlap alone cannot tell them apart.
fn title_language(title: &str) -> Option<&'static str> {
    let t = fold(title);
    if t.contains("griechisch") || t.contains("greek") {
        return Some("greek");
    }
    if t.contains("lateinisch") || t.contains("latin") {
        return Some("latin");
    }
    None
}

/// Build proposals for every queued document that plausibly equals a curated
/// entry without a `file` field.
///
/// `queued` is (relative path, Title, Author) as found in the review queue.
pub fn propose(bib: &Path, queued: &[(String, String, String)], floor: u8) -> Vec<Proposal> {
    let Some(entries) = bibtex::read_bibliography(bib) else {
        return Vec::new();
    };

    // Only entries that lack a path can be "found" — one that has a file is
    // already linked to its document.
    // Two exclusions, both learned from proposals that were rejected by hand:
    //
    //  * a container entry (`@mvbook` with `volumes`, or an entry whose title
    //    matches its own children) describes a whole set; each volume is a
    //    separate document and belongs to a child entry, never to the parent;
    //  * a file already claimed by another entry must not be proposed again —
    //    `CHLI3.pdf` belongs to `CHLI3`, not to the umbrella `Hawkins2000`.
    let claimed: Vec<String> = entries
        .iter()
        .filter_map(|e| e.get("file"))
        .map(|f| normalise_file(f))
        .collect();

    let candidates: Vec<_> = entries
        .iter()
        .filter(|e| e.get("file").is_none())
        .filter(|e| !is_container(e, &entries))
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

                // A language named in the titles that disagrees means these are
                // different books, however similar the wording: Kühner wrote a
                // Greek grammar and a Latin one with almost the same name.
                if let (Some(a), Some(b)) = (title_language(title), title_language(bt)) {
                    if a != b {
                        continue;
                    }
                }

                // A doctoral thesis and a later article drawn from it share an
                // author and topic but are distinct works; so are a review and
                // the book it reviews.
                let et = e.entry_type.as_str();
                if matches!(et, "phdthesis" | "mastersthesis" | "thesis") && sim < 0.95 {
                    continue;
                }
                if matches!(et, "review") {
                    continue;
                }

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
                if score >= floor && best.as_ref().map(|b| score > b.score).unwrap_or(true) {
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
    // A path already attached to some entry must not be re-proposed: the
    // document is accounted for, just under a different key.
    out.retain(|p| !claimed.contains(&normalise_file(&p.file)));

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

/// Is this path inside a git work tree with uncommitted changes?
///
/// A dirty bibliography means there are edits not yet in version control; the
/// backup covers that, but the caller is told so it can be mentioned.
pub fn git_dirty(path: &Path) -> bool {
    let Some(dir) = path.parent() else { return false };
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["status", "--porcelain", "--"])
        .arg(path.file_name().unwrap_or_default())
        .output();
    match out {
        Ok(o) => !o.stdout.is_empty(),
        Err(_) => false, // no git installed: nothing to report
    }
}

/// Attach a `file` path to a curated entry, editing the file in place.
///
/// This deliberately does not go through `write_bibliography`: re-rendering
/// drops the `@string` block, the field-name padding and the field order, which
/// is unacceptable in a hand-maintained bibliography. Instead the single entry
/// is rewritten inside the original text and everything else is left byte-for-byte
/// alone.
///
/// Refuses if the entry already has a different `file`, so a mistaken merge
/// cannot overwrite real data.
pub fn apply(bib: &Path, key: &str, file: &str) -> anyhow::Result<()> {
    let src = std::fs::read_to_string(bib)?;

    let (start, end) = find_entry_span(&src, key)
        .ok_or_else(|| anyhow::anyhow!("no entry {key} in {}", bib.display()))?;
    let block = &src[start..end];

    // A `file` that differs from the proposal is somebody's real data.
    if let Some(existing) = existing_field(block, "file") {
        if existing != file {
            anyhow::bail!("{key} already has file = {existing}; refusing to overwrite");
        }
        return Ok(());
    }

    let updated = insert_field(block, "file", file);
    let mut out = String::with_capacity(src.len() + updated.len());
    out.push_str(&src[..start]);
    out.push_str(&updated);
    out.push_str(&src[end..]);

    // Never write something the parser cannot read back.
    if bibtex::read_bibliography_str(&out).is_none() {
        anyhow::bail!("edit would make {} unparseable; nothing written", bib.display());
    }

    // Keep the previous file. A .bib is often the product of years of manual
    // work, and editing it in place is not reversible otherwise.
    let backup = bib.with_extension("bib.bak");
    std::fs::copy(bib, &backup)
        .map_err(|e| anyhow::anyhow!("cannot back up to {}: {e}", backup.display()))?;

    let tmp = bib.with_extension("bib.tmp");
    std::fs::write(&tmp, out)?;
    std::fs::rename(&tmp, bib)?;
    Ok(())
}

/// Byte span of the `@type{key, ... }` block for `key`.
fn find_entry_span(src: &str, key: &str) -> Option<(usize, usize)> {
    let mut from = 0;
    while let Some(at) = src[from..].find('@') {
        let abs = from + at;
        let rest = &src[abs..];
        // Skip @string / @comment / @preamble.
        let head: String = rest[1..].chars().take_while(|c| c.is_alphabetic()).collect();
        if matches!(head.to_lowercase().as_str(), "string" | "comment" | "preamble") {
            from = abs + 1;
            continue;
        }
        let Some(brace) = rest.find('{') else { break };
        let key_start = abs + brace + 1;
        let key_end = src[key_start..].find(',').map(|i| key_start + i)?;
        if src[key_start..key_end].trim() == key {
            // Walk to the matching close brace.
            let mut depth = 0i32;
            let mut i = abs + brace;
            for (off, ch) in src[abs + brace..].char_indices() {
                match ch {
                    '{' => depth += 1,
                    '}' => {
                        depth -= 1;
                        if depth == 0 {
                            i = abs + brace + off + 1;
                            return Some((abs, i));
                        }
                    }
                    _ => {}
                }
            }
            let _ = i;
            return None;
        }
        // Move past this entry.
        let mut depth = 0i32;
        for (off, ch) in src[abs + brace..].char_indices() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        from = abs + brace + off + 1;
                        break;
                    }
                }
                _ => {}
            }
        }
        if from <= abs {
            from = abs + 1;
        }
    }
    None
}

/// Value of a field inside one entry block, if present.
fn existing_field(block: &str, name: &str) -> Option<String> {
    for line in block.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix(name) else { continue };
        let rest = rest.trim_start();
        let Some(v) = rest.strip_prefix('=') else { continue };
        let v = v.trim().trim_end_matches(',').trim();
        let v = v.trim_start_matches('{').trim_end_matches('}');
        return Some(v.to_string());
    }
    None
}

/// Insert `name = {value},` into an entry block, matching the file's own style.
///
/// Placed before the closing brace and padded to the same column as the other
/// field names, so a hand-formatted bibliography keeps its shape.
fn insert_field(block: &str, name: &str, value: &str) -> String {
    // Learn the padding and indent from an existing line.
    let mut indent = "  ".to_string();
    let mut width = 14usize;
    for line in block.lines() {
        let t = line.trim_start();
        if let Some(eq) = t.find('=') {
            if t.starts_with('@') || t.starts_with('}') || t.starts_with('%') {
                continue;
            }
            let lead = line.len() - t.len();
            indent = line[..lead].to_string();
            let fname = t[..eq].trim_end();
            if fname.chars().all(|c| c.is_alphanumeric() || c == '-') && !fname.is_empty() {
                width = eq;
                break;
            }
        }
    }
    let pad = width.saturating_sub(name.len()).max(1);
    let line = format!("{indent}{name}{}= {{{value}}},\n", " ".repeat(pad));

    // Insert before the final closing brace.
    match block.rfind('}') {
        Some(i) => {
            let (head, tail) = block.split_at(i);
            let head = head.trim_end_matches('\n');
            format!("{head}\n{line}{tail}")
        }
        None => format!("{block}\n{line}"),
    }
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
        // Padded to line up with the other field names in this block.
        assert!(after.contains("file  = {flat/a.pdf}"), "{after}");
        let parsed = bibtex::read_bibliography(&tmp).unwrap();
        assert_eq!(parsed[0].get("file"), Some("flat/a.pdf"));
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

#[cfg(test)]
mod in_place {
    use super::*;

    const SAMPLE: &str = "@string{cup = {Cambridge University Press}}\n@string{oup = {Oxford University Press}}\n\n@book{AbregBailly1a,\n  author        = {Anatole Bailly},\n  date          = {1901},\n  title         = {Abrégé du Dictionnaire},\n  publisher     = {Hachette},\n}\n@book{Adams1982,\n  author        = {J. N. Adams},\n  date          = {1982},\n  file          = {flat/1982_Adams.pdf},\n  title         = {The Latin Sexual Vocabulary},\n}\n";

    fn tmp(name: &str) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(name);
        std::fs::write(&p, SAMPLE).unwrap();
        p
    }

    #[test]
    fn keeps_string_block_padding_and_order() {
        let p = tmp("inplace_style.bib");
        apply(&p, "AbregBailly1a", "flat/bailly.pdf").unwrap();
        let out = std::fs::read_to_string(&p).unwrap();

        // The @string definitions must survive: biblio.bib depends on them.
        assert!(out.contains("@string{cup = {Cambridge University Press}}"), "lost @string");
        assert!(out.contains("@string{oup = {Oxford University Press}}"), "lost @string");

        // Field padding must match the file's own style.
        assert!(out.contains("  author        = {Anatole Bailly}"), "padding changed:\n{out}");

        // The new field is padded to the same column, not glued to the name.
        assert!(out.contains("  file          = {flat/bailly.pdf}"), "bad padding:\n{out}");

        // Existing field order is untouched.
        let t = out.find("title         = {Abrégé").unwrap();
        let pubr = out.find("publisher     = {Hachette}").unwrap();
        assert!(t < pubr, "field order changed");

        // The other entry is untouched entirely.
        assert!(out.contains("  file          = {flat/1982_Adams.pdf}"));

        // And it still parses.
        assert!(bibtex::read_bibliography_str(&out).is_some());
    }

    #[test]
    fn refuses_to_touch_an_entry_that_already_has_a_file() {
        let p = tmp("inplace_guard.bib");
        let before = std::fs::read_to_string(&p).unwrap();
        let err = apply(&p, "Adams1982", "flat/other.pdf").unwrap_err().to_string();
        assert!(err.contains("refusing to overwrite"), "{err}");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), before, "file changed on refusal");
    }

    #[test]
    fn really_adds_the_field() {
        let p = tmp("inplace_add.bib");
        apply(&p, "AbregBailly1a", "flat/bailly.pdf").unwrap();
        let parsed = bibtex::read_bibliography(&p).unwrap();
        let e = parsed.iter().find(|e| e.key == "AbregBailly1a").unwrap();
        assert_eq!(e.get("file"), Some("flat/bailly.pdf"));
    }
}

#[cfg(test)]
mod backup {
    use super::*;

    #[test]
    fn writes_a_backup_before_editing() {
        let p = std::env::temp_dir().join("backup_check.bib");
        let original = "@book{A,\n  title = {T},\n}\n";
        std::fs::write(&p, original).unwrap();
        let _ = std::fs::remove_file(p.with_extension("bib.bak"));

        apply(&p, "A", "flat/a.pdf").unwrap();

        let bak = p.with_extension("bib.bak");
        assert!(bak.exists(), "no backup written");
        assert_eq!(
            std::fs::read_to_string(&bak).unwrap(),
            original,
            "backup does not hold the pre-edit file"
        );
        // And the real file did change.
        let now = std::fs::read_to_string(&p).unwrap();
        assert!(now.contains("flat/a.pdf"));
    }

    #[test]
    fn no_backup_when_the_edit_is_refused() {
        let p = std::env::temp_dir().join("backup_refused.bib");
        std::fs::write(&p, "@book{A,\n  title = {T},\n  file = {keep.pdf},\n}\n").unwrap();
        let _ = std::fs::remove_file(p.with_extension("bib.bak"));
        assert!(apply(&p, "A", "other.pdf").is_err());
        assert!(!p.with_extension("bib.bak").exists(), "backup made on a refusal");
    }
}

#[cfg(test)]
mod rejection_cases {
    use super::*;

    fn e(t: &str, k: &str) -> bibtex::Entry {
        let mut x = bibtex::Entry::new(t, k);
        x
    }

    #[test]
    fn mvbook_is_a_container() {
        let mut mv = e("mvbook", "Aufs");
        mv.set("title", "Aufsätze zur Indoiranistik");
        mv.set("volumes", "3");
        let mut v1 = e("book", "AufsI");
        v1.set("title", "Aufsätze zur Indoiranistik");
        v1.set("volume", "1");
        let mut v2 = e("book", "AufsII");
        v2.set("title", "Aufsätze zur Indoiranistik");
        v2.set("volume", "2");
        let all = vec![mv.clone(), v1, v2];
        assert!(is_container(&mv, &all), "@mvbook with volumes is a container");
    }

    #[test]
    fn a_parent_of_volume_entries_is_a_container() {
        // No volumes field, but the title is shared with numbered siblings.
        let mut parent = e("book", "P");
        parent.set("title", "Collected Works");
        let mut a = e("book", "A");
        a.set("title", "Collected Works");
        a.set("volume", "1");
        let mut b = e("book", "B");
        b.set("title", "Collected Works");
        b.set("volume", "2");
        let all = vec![parent.clone(), a, b];
        assert!(is_container(&parent, &all));
    }

    #[test]
    fn an_ordinary_book_is_not_a_container() {
        let mut b = e("book", "B");
        b.set("title", "A History of Rome");
        let all = vec![b.clone()];
        assert!(!is_container(&b, &all));
    }

    #[test]
    fn greek_and_latin_grammars_are_distinguished() {
        assert_eq!(
            title_language("Ausführliche Grammatik der griechischen Sprache"),
            Some("greek")
        );
        assert_eq!(
            title_language("Ausführliche Grammatik der lateinischen Sprache"),
            Some("latin")
        );
        assert_ne!(
            title_language("Ausführliche Grammatik der griechischen Sprache"),
            title_language("Ausführliche Grammatik der lateinischen Sprache"),
        );
    }

    #[test]
    fn claimed_files_are_normalised_the_same_way() {
        assert_eq!(
            normalise_file("/mnt/drive/docs/flat/x.pdf"),
            normalise_file("flat/x.pdf")
        );
        assert_eq!(normalise_file("a\\_b.pdf"), "a_b.pdf");
    }
}

#[cfg(test)]
mod real_bib_containers {
    use super::*;
    #[test]
    fn hoffmannauf_is_treated_as_a_container() {
        let p = std::path::Path::new("/home/caiog/proj/acad/bibliografia/biblio.bib");
        if !p.exists() { return; }
        let all = bibtex::read_bibliography(p).unwrap();
        let entry = all.iter().find(|e| e.key == "HoffmannAufs");
        if let Some(entry) = entry {
            assert!(
                is_container(entry, &all),
                "HoffmannAufs (@{}) with volumes={:?} should be a container",
                entry.entry_type, entry.get("volumes")
            );
            // Its children carry the files and must not be containers.
            for k in ["HoffmannAufsI", "HoffmannAufsII", "HoffmannAufsIII"] {
                if let Some(c) = all.iter().find(|e| e.key == k) {
                    assert!(!is_container(c, &all), "{k} wrongly called a container");
                    assert!(c.get("file").is_some(), "{k} should hold a file");
                }
            }
        }
    }
}
