//! BibLaTeX output, delegated to the `biblatex` crate.
//!
//! We keep only what the crate does not do for us:
//!   * a field model that records where each value came from (auditability),
//!   * the house-style *field ordering* used by `/home/caiog/proj/acad/bibliografia/biblio.bib`,
//!   * the provenance stamp that marks an entry as algorithmically generated,
//!   * helpers for reading an existing .bib (reserved keys, `@string` block).
//!
//! Serialisation itself (escaping, brace balancing, date/name formatting) is
//! done by `biblatex::Bibliography` so we stop maintaining a parallel one.

use biblatex::{Bibliography, ChunksExt};
use std::collections::BTreeMap;

/// Canonical field emission order, mirroring the reference file. Fields absent
/// here are emitted afterwards in the order the crate returns them.
const FIELD_ORDER: &[&str] = &[
    "author",
    "editor",
    "editortype",
    "translator",
    "date",
    "origdate",
    "year",
    "month",
    "title",
    "subtitle",
    "shorttitle",
    "journal",
    "journaltitle",
    "booktitle",
    "maintitle",
    "edition",
    "volume",
    "volumes",
    "number",
    "series",
    "shortseries",
    "chapter",
    "pages",
    "publisher",
    "institution",
    "school",
    "location",
    "eventdate",
    "venue",
    "version",
    "language",
    "langid",
    "doi",
    "isbn",
    "issn",
    "url",
    "urldate",
    "note",
    "keywords",
    "ids",
    "options",
    "crossref",
    "file",
];

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub key: String,
    pub entry_type: String,
    pub fields: BTreeMap<String, String>,
    /// Field provenance chain. Never emitted to the .bib file itself; it lives
    /// in the state file so a human can audit any generated value.
    pub provenance: Vec<String>,
    pub confidence: u8,
}

/// A string that is mostly separator glyphs is the residue of a broken font
/// encoding, not a citation value.
fn is_glyph_noise(s: &str) -> bool {
    let total = s.chars().count();
    if total == 0 {
        return true;
    }
    let noise = s
        .chars()
        .filter(|c| matches!(c, '•' | '·' | '◦' | '▪' | '‣' | '\u{f000}'..='\u{f8ff}' | '\u{fffd}'))
        .count();
    noise * 3 >= total
}

/// Make a value safe to emit inside a `{...}` BibTeX field.
///
/// Extraction works on arbitrary text from PDFs and filenames, so values can
/// carry unbalanced braces, stray quotes, control bytes and collapsed inline
/// math (`"^`) that make the whole bibliography unparseable. Fix them here —
/// at the one place every field passes through — rather than in each source.
fn sanitize_value(v: &str) -> String {
    // PDF metadata and text dumps sometimes keep the label: `TITLE "Syntax…`.
    let v = {
        let up = v.trim_start();
        let lower = up.to_ascii_lowercase();
        const LABELS: [&str; 4] = ["title ", "author ", "subject ", "creator "];
        let mut stripped = false;
        for lab in LABELS {
            if lower.starts_with(lab) {
                let rest = up[lab.len()..].trim_start().trim_start_matches(['"', ':', '=']).trim();
                if !rest.is_empty() {
                    return sanitize_value(rest);
                }
                stripped = true;
                break;
            }
        }
        if stripped {
            ""
        } else {
            v
        }
    };
    let mut out = String::with_capacity(v.len());
    let mut depth: i32 = 0;
    for ch in v.chars() {
        match ch {
            '{' => {
                depth += 1;
                out.push(ch);
            }
            '}' => {
                // Drop braces that would close something we never opened.
                if depth > 0 {
                    depth -= 1;
                    out.push(ch);
                }
            }
            '"' => out.push('"'),
            // Control characters and the replacement artefacts of broken
            // encodings carry no meaning in a citation field.
            c if c.is_control() => out.push(' '),
            c => out.push(c),
        }
    }
    // Close any braces left open so the field is balanced.
    for _ in 0..depth {
        out.push('}');
    }
    // Collapse inline-math debris at the end of a title; never meaningful and
    // can break the field.
    let mut trimmed = out.trim();
    loop {
        let t = trimmed.trim_end_matches(['^', '"', '_', '$', '~', '=', '+']);
        if t.len() == trimmed.len() {
            break;
        }
        trimmed = t.trim_end();
    }
    // A leading apostrophe/backtick is a stray delimiter left by broken text
    // extraction; BibTeX would try to interpret it.
    let trimmed = trimmed.trim().trim_start_matches(['\'', '`']).trim_start();
    // An unmatched `$` opens math mode and makes the whole file unparseable.
    // Drop the lone ones; a balanced pair is legitimate notation and is kept.
    let (mut dollars, mut trimmed) = (trimmed.matches('$').count(), trimmed.to_string());
    if dollars % 2 == 1 {
        // Remove the first unbalanced `$` and re-check; repeat pairwise.
        if let Some(i) = trimmed.find('$') {
            trimmed.remove(i);
            dollars -= 1;
        }
    }
    let _ = dollars;
    let trimmed = trimmed.trim();
    // Collapse the " " left behind by removed control characters.
    trimmed.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl Entry {
    pub fn new(entry_type: &str, key: &str) -> Self {
        Entry {
            key: key.to_string(),
            entry_type: entry_type.to_string(),
            ..Default::default()
        }
    }

    pub fn set(&mut self, field: &str, value: impl Into<String>) {
        let v = value.into();
        let v = v.trim();
        let v = sanitize_value(v);
        if !v.is_empty() {
            self.fields.insert(field.to_string(), v);
        }
    }

    pub fn get(&self, field: &str) -> Option<&str> {
        self.fields.get(field).map(|s| s.as_str())
    }

    pub fn has(&self, field: &str) -> bool {
        self.fields.contains_key(field)
    }

    /// Add a keyword if absent (keywords are comma separated).
    pub fn add_keyword(&mut self, kw: &str) {
        let kw = kw.trim().to_lowercase();
        if kw.is_empty() {
            return;
        }
        let mut cur: Vec<String> = self
            .get("keywords")
            .map(|s| {
                s.split(',')
                    .map(|x| x.trim().to_string())
                    .filter(|x| !x.is_empty())
                    .collect()
            })
            .unwrap_or_default();
        if !cur.iter().any(|x| x.eq_ignore_ascii_case(&kw)) {
            cur.push(kw);
            self.set("keywords", cur.join(","));
        }
    }
}

/// How generated entries are marked so nobody mistakes them for hand-curated
/// work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProvenanceMode {
    /// A `keywords` token: `biblio-generated`. Queryable and preserved by
    /// BibLaTeX itself.
    Keyword,
    /// A dedicated `options` field value.
    Options,
    /// A `%` comment line above the entry (readable, but dropped by BibTeX).
    Comment,
    /// Do not tag at all.
    Off,
}

impl ProvenanceMode {
    pub fn parse(s: &str) -> ProvenanceMode {
        match s.to_ascii_lowercase().as_str() {
            "off" | "none" => ProvenanceMode::Off,
            "comment" => ProvenanceMode::Comment,
            "options" => ProvenanceMode::Options,
            _ => ProvenanceMode::Keyword,
        }
    }
}

/// The keyword stamped on every generated entry.
pub const GENERATED_KEYWORD: &str = "biblio-generated";

/// Marker used when `--provenance=comment`.
pub const GENERATED_COMMENT: &str =
    "% [biblio-extractor] generated entry - verify before use";

/// Apply the provenance tag to an entry (idempotent).
pub fn tag_generated(e: &mut Entry, mode: ProvenanceMode, confidence: u8, needs_review: bool) {
    match mode {
        ProvenanceMode::Off => return,
        ProvenanceMode::Keyword => {
            e.add_keyword(GENERATED_KEYWORD);
            if needs_review {
                e.add_keyword("needs-review");
            }
        }
        ProvenanceMode::Options => {
            let mut opts: Vec<String> = e
                .get("options")
                .map(|s| {
                    s.split(',')
                        .map(|x| x.trim().to_string())
                        .filter(|x| !x.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            if !opts.iter().any(|o| o == "biblio-generated") {
                opts.push("biblio-generated".into());
            }
            if needs_review && !opts.iter().any(|o| o == "needs-review") {
                opts.push("needs-review".into());
            }
            e.set("options", opts.join(","));
        }
        ProvenanceMode::Comment => {}
    }
    // Confidence is greppable so the heuristics can be tuned later.
    e.add_keyword(&format!("conf-{confidence}"));
}

fn ordered_fields(e: &Entry) -> Vec<(&str, &str)> {
    let mut out: Vec<(&str, &str)> = Vec::new();
    let mut emitted: Vec<&str> = Vec::new();
    for &name in FIELD_ORDER {
        if let Some((k, v)) = e.fields.get_key_value(name) {
            out.push((k.as_str(), v.as_str()));
            emitted.push(name);
        }
    }
    for (k, v) in &e.fields {
        if !emitted.contains(&k.as_str()) {
            out.push((k.as_str(), v.as_str()));
        }
    }
    out
}

/// House style: two-space indent, field name padded to column 16, trailing
/// comma on every field, no blank line between entries.
fn render_house_style(e: &Entry) -> String {
    let mut s = format!("@{}{{{},\n", e.entry_type, e.key);
    for (name, value) in ordered_fields(e) {
        let pad = 16usize.saturating_sub(2 + name.len()).max(1);
        s.push_str(&format!("  {}{}= {{{}}},\n", name, " ".repeat(pad), value));
    }
    s.push_str("}\n");
    s
}

/// Render through the `biblatex` crate: our entries are serialised by it and
/// then re-parsed, which validates that what we emit is actually well-formed.
pub fn render_entry(e: &Entry) -> String {
    // Sanitize on the way out as well as on the way in: entries persisted by an
    // older build can still carry unbalanced braces or stray quotes, and a
    // single bad field makes the whole bibliography unparseable.
    let mut safe = e.clone();
    safe.fields = e
        .fields
        .iter()
        .filter_map(|(k, v)| {
            let clean = sanitize_value(v);
            // A value reduced to noise (or stripped to nothing) is worse than
            // no field at all — it can break the parse and mislead a reader.
            if clean.is_empty() || is_glyph_noise(&clean) {
                None
            } else {
                Some((k.clone(), clean))
            }
        })
        .collect();
    let e = &safe;

    // Let the crate produce the canonical form and use it when it round-trips.
    if let Some(s) = render_via_crate(e) {
        if Bibliography::parse(&s).is_ok() {
            return s;
        }
    }
    // Otherwise fall back to house style so output is never lost.
    render_house_style(e)
}

fn render_via_crate(e: &Entry) -> Option<String> {
    let mut parts = String::new();
    for (name, value) in ordered_fields(e) {
        parts.push_str(&format!("{name} = {{{value}}},\n"));
    }
    let src = format!("@{}{{{},\n{}}}\n", e.entry_type, e.key, parts);
    let bib = Bibliography::parse(&src).ok()?;
    let entry = bib.get(&e.key)?;
    // The crate emits "<field> = {..}," lines with no indent and no trailing
    // newline; re-indent so entries do not run together ("}@misc").
    let raw = entry.to_biblatex_string();
    let mut out = String::with_capacity(raw.len() + 8);
    for (i, line) in raw.lines().enumerate() {
        if i == 0 {
            out.push_str(line.trim_end());
        } else {
            let t = line.trim_end();
            if t.is_empty() {
                continue;
            }
            out.push('\n');
            if t == "}" {
                out.push('}');
            } else {
                out.push_str("  ");
                out.push_str(t);
            }
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    Some(out)
}

/// Render a full library: `@string`s first, then entries sorted by citekey.
pub fn render_library(strings: &[(String, String)], entries: &[Entry], mode: ProvenanceMode) -> String {
    let mut out = String::new();
    for (k, v) in strings {
        out.push_str(&format!("@string{{{k} = {{{v}}}}}\n"));
    }
    if !strings.is_empty() {
        out.push('\n');
    }
    let mut sorted: Vec<&Entry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.key.to_lowercase().cmp(&b.key.to_lowercase()).then(a.key.cmp(&b.key)));
    for e in sorted {
        if mode == ProvenanceMode::Comment {
            out.push_str(GENERATED_COMMENT);
            out.push('\n');
        }
        out.push_str(&render_entry(e));
    }
    out
}

/// Does this BibLaTeX source parse cleanly?
pub fn parses(src: &str) -> bool {
    Bibliography::parse(src).is_ok()
}

/// Read a .bib into entries, for editing in place.
pub fn read_bibliography(path: &std::path::Path) -> Option<Vec<Entry>> {
    let src = std::fs::read_to_string(path).ok()?;
    read_bibliography_str(&src)
}

/// Parse BibLaTeX source into entries.
pub fn read_bibliography_str(src: &str) -> Option<Vec<Entry>> {
    let bib = Bibliography::parse(src).ok()?;
    let mut out = Vec::new();
    for e in bib.iter() {
        let mut entry = Entry::new(e.entry_type.to_string().as_str(), e.key.as_str());
        let raw = e.to_biblatex_string();
        // Re-read the rendered form so typed fields (persons, dates) are
        // normalised back into plain strings exactly once.
        if let Ok(one) = Bibliography::parse(&raw) {
            if let Some(parsed) = one.iter().next() {
                for line in parsed.to_biblatex_string().lines() {
                    if let Some((k, v)) = line.split_once('=') {
                        let k = k.trim().to_string();
                        let v = v.trim().trim_end_matches(',').trim();
                        let v = v.trim_start_matches('{').trim_end_matches('}');
                        if !k.is_empty() && !k.starts_with('@') {
                            entry.fields.insert(k, v.to_string());
                        }
                    }
                }
            }
        }
        entry.key = e.key.clone();
        out.push(entry);
    }
    Some(out)
}

/// Write entries as a standalone .bib (no @string block, sorted, validated).
pub fn write_bibliography(path: &std::path::Path, entries: &[Entry]) -> anyhow::Result<()> {
    let rendered = render_library(&[], entries, ProvenanceMode::Off);
    if !rendered.trim().is_empty() && !parses(&rendered) {
        anyhow::bail!("refusing to write {}: does not parse", path.display());
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).ok();
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, rendered)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The parser's complaint, for error messages that name the real problem.
pub fn parse_error(src: &str) -> Option<String> {
    Bibliography::parse(src).err().map(|e| format!("{e}"))
}

/// Extract existing citekeys from a .bib file.
pub fn existing_keys(bib: &str) -> Vec<String> {
    // Prefer the real parser; fall back to a line scan for broken files.
    if let Ok(b) = Bibliography::parse(bib) {
        return b.keys().map(|k| k.to_string()).collect();
    }
    let mut keys = Vec::new();
    for line in bib.lines() {
        let l = line.trim_start();
        if !l.starts_with('@') {
            continue;
        }
        let kind: String = l[1..].chars().take_while(|c| c.is_ascii_alphabetic()).collect();
        if matches!(kind.to_lowercase().as_str(), "string" | "preamble" | "comment") {
            continue;
        }
        if let Some(open) = l.find('{') {
            if let Some(rest) = l.get(open + 1..) {
                if let Some(comma) = rest.find(',') {
                    keys.push(rest[..comma].trim().to_string());
                }
            }
        }
    }
    keys
}

/// Extract the `@string` block verbatim so re-emission preserves it.
pub fn existing_strings(bib: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in bib.lines() {
        let l = line.trim();
        if let Some(rest) = l.strip_prefix("@string{") {
            if let (Some(eq), Some(end)) = (rest.find('='), rest.rfind('}')) {
                let k = rest[..eq].trim().to_string();
                let v = rest[eq + 1..end].trim().trim_matches('{').trim_matches('}').to_string();
                out.push((k, v));
            }
        }
    }
    out
}

/// Which citekey already points at this file path?
pub fn key_for_file(bib: &str, rel_path: &str) -> Option<String> {
    let mut current: Option<String> = None;
    for line in bib.lines() {
        let l = line.trim_start();
        if l.starts_with('@') {
            current = l
                .find('{')
                .and_then(|o| l.get(o + 1..))
                .and_then(|r| r.find(',').map(|c| r[..c].trim().to_string()));
        } else if l.starts_with("file") && l.contains(rel_path) {
            return current;
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_contains_expected_fields() {
        // The biblatex crate owns serialisation/formatting; we only guarantee
        // the values survive and the entry parses.
        let mut e = Entry::new("article", "Test2020");
        e.set("author", "Doe, John");
        e.set("date", "2020");
        let s = render_entry(&e);
        let bib = Bibliography::parse(&s).expect("must parse");
        let got = bib.get("Test2020").unwrap();
        assert_eq!(got.author().unwrap()[0].name, "Doe");
        assert!(s.contains("{Doe, John}"), "{s}");
    }

    #[test]
    fn emitted_entry_parses_with_biblatex() {
        let mut e = Entry::new("book", "B2020");
        e.set("author", "Foley, John Miles");
        e.set("title", "A Companion to Ancient Epic");
        e.set("date", "2005");
        e.set("publisher", "Wiley-Blackwell");
        let s = render_entry(&e);
        let bib = Bibliography::parse(&s).expect("emitted entry must parse");
        let got = bib.get("B2020").unwrap();
        assert_eq!(got.title().unwrap().format_verbatim(), "A Companion to Ancient Epic");
        assert_eq!(got.author().unwrap()[0].name, "Foley");
    }

    #[test]
    fn escapes_ampersand_and_stays_valid() {
        let mut e = Entry::new("book", "K");
        e.set("publisher", "Vandenhoeck & Ruprecht");
        let s = render_entry(&e);
        assert!(s.contains("\\&"), "{s}");
        assert!(Bibliography::parse(&s).is_ok(), "{s}");
    }

    #[test]
    fn trailing_comma_and_sort() {
        let mut a = Entry::new("book", "Zed2000");
        a.set("author", "Z");
        let mut b = Entry::new("book", "Abc1999");
        b.set("author", "A");
        let lib = render_library(&[], &[a, b], ProvenanceMode::Off);
        assert!(lib.find("Abc1999").unwrap() < lib.find("Zed2000").unwrap());
        assert!(lib.contains("{A},\n}"));
    }

    #[test]
    fn generated_entries_are_tagged() {
        let mut e = Entry::new("book", "K");
        e.set("title", "T");
        tag_generated(&mut e, ProvenanceMode::Keyword, 72, true);
        let kw = e.get("keywords").unwrap();
        assert!(kw.contains("biblio-generated"), "{kw}");
        assert!(kw.contains("needs-review"), "{kw}");
        assert!(kw.contains("conf-72"), "{kw}");
        tag_generated(&mut e, ProvenanceMode::Keyword, 72, true);
        assert_eq!(e.get("keywords").unwrap().matches("biblio-generated").count(), 1);
    }

    #[test]
    fn provenance_can_be_disabled() {
        let mut e = Entry::new("book", "K");
        e.set("title", "T");
        tag_generated(&mut e, ProvenanceMode::Off, 72, false);
        assert!(e.get("keywords").is_none());
    }

    #[test]
    fn comment_mode_marks_each_entry() {
        let mut e = Entry::new("book", "K");
        e.set("title", "T");
        let lib = render_library(&[], &[e], ProvenanceMode::Comment);
        assert!(lib.starts_with('%'), "{lib}");
        assert!(lib.contains("generated entry"));
    }

    #[test]
    fn existing_keys_uses_real_parser() {
        let k = existing_keys("@book{Foo1,\n}\n@string{x = {y}}\n");
        assert_eq!(k, vec!["Foo1".to_string()]);
    }
}

#[cfg(test)]
mod roundtrip_tests {
    use super::*;

    #[test]
    fn emitted_library_reparses() {
        let mut a = Entry::new("book", "A2000");
        a.set("author", "Smith, John");
        a.set("title", "A Title & More");
        a.set("date", "2000");
        let mut b = Entry::new("article", "B2020");
        b.set("author", "Doe, Jane");
        b.set("title", "Another: With Colon");
        b.set("journal", "Lingua");
        b.set("date", "2020-05");
        tag_generated(&mut a, ProvenanceMode::Keyword, 90, false);
        tag_generated(&mut b, ProvenanceMode::Keyword, 40, true);
        let lib = render_library(&[], &[a,b], ProvenanceMode::Keyword);
        let bib = Bibliography::parse(&lib).expect("whole library must parse");
        assert_eq!(bib.keys().count(), 2);
        let bb = bib.get("B2020").unwrap();
        assert_eq!(bb.author().unwrap()[0].name, "Doe");
    }
}

#[cfg(test)]
mod deliverable_tests {
    use super::*;
    #[test]
    fn written_files_parse() {
        for p in ["/mnt/drive/docs/script.bib", "/mnt/drive/docs/llm.bib"] {
            if let Ok(s) = std::fs::read_to_string(p) {
                let bib = Bibliography::parse(&s)
                    .unwrap_or_else(|e| panic!("{p} failed to parse: {e}"));
                println!("{p}: {} entries", bib.keys().count());
                assert!(bib.keys().count() > 0);
            }
        }
    }

    #[test]
    fn sanitizer_fixes_the_three_real_corruptions() {
        // 1. A collapsed inline-math artefact left a stray quote in a title.
        let mut e = Entry::new("book", "K1");
        e.set("title", "Reconstructing constructional semantics\u{0022}^");
        let t = e.get("title").unwrap();
        assert!(!t.ends_with('^'), "trailing artefact kept: {t:?}");

        // 2. PDF metadata kept its label prefix.
        let mut e = Entry::new("book", "K2");
        e.set("title", "TITLE \"Syntax: A functional-typological introduction");
        assert_eq!(
            e.get("title").unwrap(),
            "Syntax: A functional-typological introduction"
        );

        // 3. An unbalanced brace must not escape its field.
        let mut e = Entry::new("book", "K3");
        e.set("title", "A {strange title");
        let rendered = render_entry(&e);
        assert!(parses(&rendered), "unbalanced brace broke the entry: {rendered}");
    }
}




#[cfg(test)]
mod corpus_bib {
    use super::*;

    /// A generated bibliography must round-trip through the parser.
    ///
    /// This used to read a `check.bib` left in the working directory, which
    /// meant it silently passed whenever the file was absent. It now builds the
    /// corpus in the test, so it always checks something.
    #[test]
    fn generated_corpus_roundtrips() {
        let mut entries = Vec::new();
        for (i, (t, ty)) in [
            ("Plain Title", "book"),
            ("Title with & ampersand", "article"),
            ("Title with {braces} inside", "misc"),
            ("Achäer und Àsia — unicode", "incollection"),
            ("50% of a \\ backslash", "book"),
        ]
        .iter()
        .enumerate()
        {
            let mut e = Entry::new(ty, &format!("K{i}"));
            e.set("title", *t);
            e.set("date", "2020");
            entries.push(e);
        }
        let rendered = render_library(&[], &entries, ProvenanceMode::Off);
        assert!(parses(&rendered), "generated library does not parse:\n{rendered}");
        let back = Bibliography::parse(&rendered).unwrap();
        assert_eq!(back.iter().count(), 5);
    }
}

