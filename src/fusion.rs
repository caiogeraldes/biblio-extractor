//! Evidence fusion: turn raw signals (filename, embedded metadata, text layer,
//! online resolution) into one BibLaTeX entry, recording provenance for each
//! field so the user can audit and trust the result.

use crate::bibtex::Entry;
use crate::nameparse::NameHints;
use crate::resolve::Resolved;

/// Where a field value came from, in decreasing trust order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Source {
    Filename = 1,
    PdfMeta = 2,
    TextLayer = 3,
    Ocr = 4,
    /// Bibliographic database (Crossref/OpenLibrary). Highest trust.
    Online = 5,
}

impl Source {
    pub fn label(self) -> &'static str {
        match self {
            Source::Filename => "name",
            Source::PdfMeta => "pdfmeta",
            Source::TextLayer => "text",
            Source::Ocr => "ocr",
            Source::Online => "online",
        }
    }
}

/// Inputs gathered for one document.
#[derive(Debug, Default)]
pub struct Evidence {
    pub rel_path: String,
    pub ext: String,
    pub hints: NameHints,
    pub pdf_title: Option<String>,
    pub pdf_author: Option<String>,
    pub pdf_year: Option<String>,
    pub pdf_keywords: Option<String>,
    pub text_title: Option<String>,
    pub text_authors: Vec<String>,
    pub text_year: Option<String>,
    pub text_journal: Option<String>,
    /// Publisher recognised in the first pages of text.
    pub text_publisher: Option<String>,
    /// Issues found in the first pages, in priority order.
    pub dois: Vec<String>,
    pub isbns: Vec<String>,
    pub issns: Vec<String>,
    pub text_quality: f32,
    /// Fraction of sampled pages that yielded text.
    pub text_coverage: f32,
    pub used_ocr: bool,
    pub resolved: Option<Resolved>,
    pub page_count: Option<u32>,
}

pub struct Decision {
    pub entry: Entry,
    pub confidence: u8,
    pub provenance: Vec<String>,
    pub needs_review: bool,
}

/// Main fusion routine.
pub fn decide(ev: &Evidence) -> Decision {
    let mut entry = Entry::default();
    let mut prov: Vec<String> = Vec::new();

    // ---------- 1. Online resolution wins outright --------------
    if let Some(r) = &ev.resolved {
        entry.entry_type = r.entry_type.clone();
        prov.push(format!("type<-{}", r.source));
        let set = |e: &mut Entry, f: &str, v: Option<&String>, src: &str, prov: &mut Vec<String>| {
            if let Some(v) = v {
                if !v.trim().is_empty() {
                    e.set(f, v.clone());
                    prov.push(format!("{f}<-{src}"));
                }
            }
        };
        set(&mut entry, "title", r.title.as_ref(), &r.source, &mut prov);
        set(&mut entry, "subtitle", r.subtitle.as_ref(), &r.source, &mut prov);
        set(&mut entry, "date", r.date.as_ref(), &r.source, &mut prov);
        set(&mut entry, "publisher", r.publisher.as_ref(), &r.source, &mut prov);
        set(&mut entry, "location", r.location.as_ref(), &r.source, &mut prov);
        set(&mut entry, "journal", r.journal.as_ref(), &r.source, &mut prov);
        set(&mut entry, "volume", r.volume.as_ref(), &r.source, &mut prov);
        set(&mut entry, "number", r.number.as_ref(), &r.source, &mut prov);
        set(&mut entry, "pages", r.pages.as_ref(), &r.source, &mut prov);
        set(&mut entry, "doi", r.doi.as_ref(), &r.source, &mut prov);
        set(&mut entry, "isbn", r.isbn.as_ref(), &r.source, &mut prov);
        set(&mut entry, "issn", r.issn.as_ref(), &r.source, &mut prov);
        set(&mut entry, "url", r.url.as_ref(), &r.source, &mut prov);
        set(&mut entry, "language", r.language.as_ref(), &r.source, &mut prov);
        set(&mut entry, "edition", r.edition.as_ref(), &r.source, &mut prov);
        set(&mut entry, "series", r.series.as_ref(), &r.source, &mut prov);
        if !r.authors.is_empty() {
            let a = r.authors.join(" and ");
            // OpenLibrary often returns "edidit R.D. Dawe" / "edited by X" as
            // the by_statement; that is an editorial role, not authorship.
            if crate::fusion::looks_editorial(&a) {
                entry.set("editor", crate::fusion::strip_editorial(&a));
                prov.push("editor<-online".into());
            } else {
                entry.set("author", a);
                prov.push("author<-online".into());
            }
        }
        if !r.editors.is_empty() {
            entry.set("editor", r.editors.join(" and "));
            prov.push("editor<-online".into());
        }
    }

    // ---------- 2. Fill gaps from local evidence ----------------
    // Title
    if !entry.has("title") {
        if let Some(t) = best_title(ev, &mut prov) {
            entry.set("title", t);
        }
    }
    // Authors
    if !entry.has("author") && !entry.has("editor") {
        if let Some(a) = best_author(ev, &mut prov) {
            // "edited by X", "eds. X", "X (eds.)" belong in the editor field.
            if looks_editorial(&a) {
                entry.set("editor", strip_editorial(&a));
                prov.push("editor<-authorship-role".into());
            } else {
                entry.set("author", a);
            }
        }
    }
    // Date
    if !entry.has("date") {
        if let Some(y) = best_year(ev, &mut prov) {
            let d = match y.len() {
                4 => y.clone(),
                7 => y.clone(),
                _ => y.chars().take(4).collect(),
            };
            entry.set("date", d);
        }
    }
    // Publisher / location from the filename tail, then from the text layer.
    if !entry.has("publisher") {
        if let Some(p) = &ev.hints.publisher {
            if p.score >= 55 {
                entry.set("publisher", p.value.clone());
                prov.push(format!("publisher<-name({})", p.score));
            }
        }
    }
    if !entry.has("publisher") {
        if let Some(p) = &ev.text_publisher {
            entry.set("publisher", p.clone());
            prov.push("publisher<-text".into());
        }
    }
    // Volume (Loeb codes etc.)
    if !entry.has("volume") {
        if let Some(v) = &ev.hints.volume {
            if v.score >= 70 {
                entry.set("volume", v.value.clone());
                prov.push(format!("volume<-name({})", v.score));
            }
        }
    }
    // Identifiers not provided by a resolver
    if !entry.has("doi") {
        if let Some(d) = ev.dois.first() {
            entry.set("doi", d.clone());
            prov.push("doi<-local".into());
        }
    }
    if !entry.has("isbn") {
        if let Some(i) = ev.isbns.first() {
            entry.set("isbn", i.clone());
            prov.push("isbn<-local".into());
        }
    }
    if !entry.has("issn") {
        // An ISSN belongs to serials. A book or a thesis carrying one means the
        // text layer picked up the number from a *cited* article, so skip it
        // unless the entry really is an article.
        let is_serial = matches!(entry.entry_type.as_str(), "article" | "inproceedings" | "periodical");
        if is_serial {
            if let Some(i) = ev.issns.first() {
                entry.set("issn", i.clone());
                prov.push("issn<-local".into());
            }
        }
    }

    // ---------- 3. Entry type from evidence ----------------------
    if entry.entry_type.is_empty() {
        entry.entry_type = infer_type(ev).to_string();
        prov.push("type<-heuristic".into());
    }

    // ---------- 4. File link & language --------------------------
    entry.set("file", ev.rel_path.clone());
    prov.push("file<-path".into());
    if !entry.has("language") {
        if let Some(l) = guess_language(ev) {
            entry.set("langid", l);
            prov.push("langid<-guess".into());
        }
    }
    // The physical length of the file is NOT the `pages` field for an article
    // or a chapter: there `pages` is the range inside the journal or book.
    // Writing the page count there produces a plausible-looking wrong answer
    // ("8" instead of "433--439"), so record it as `pagetotal` for standalone
    // works and leave `pages` empty for contributions.
    if !entry.has("pages") && !entry.has("pagetotal") {
        if let Some(p) = ev.page_count {
            let standalone = matches!(
                entry.entry_type.as_str(),
                "book" | "mvbook" | "collection" | "proceedings" | "thesis"
                    | "phdthesis" | "mastersthesis" | "report" | "manual"
            );
            if standalone {
                entry.set("pagetotal", format!("{p}"));
                prov.push("pagetotal<-meta".into());
            }
        }
    }

    // ---------- 6. Normalise every value ----------------
    // Values come from HTML-laden OpenLibrary JSON, browser-printed PDF text
    // and filenames; scrub them before they reach the .bib file.
    clean_fields(&mut entry);

    // ---------- 7. Confidence ------------------------------------
    // Score separately "we know what this document is" (title+author+date)
    // and "we resolved it against a database".
    let mut conf: i32 = 20;
    let mut have_identity = 0;

    if entry.has("title") {
        conf += 18;
        have_identity += 1;
    }
    if entry.has("author") || entry.has("editor") {
        conf += 18;
        have_identity += 1;
    }
    if entry.has("date") {
        conf += 12;
        have_identity += 1;
    }
    if entry.has("publisher") {
        conf += 6;
    }
    if entry.has("journal") {
        conf += 6;
    }
    if entry.has("doi") || entry.has("isbn") {
        conf += 12;
    }

    // A resolver hit is authoritative: a database matched our identifier.
    if let Some(r) = &ev.resolved {
        conf = conf.max(88);
        // Crossref ISBN/DOI match on a bogus identifier is still a real
        // identifier match, so this stays high.
        if r.title.is_some() && (r.doi.is_some() || r.isbn.is_some()) {
            conf = conf.max(94);
        }
    }

    // Penalties.
    if ev.text_quality < 0.35 && !entry.has("doi") && !entry.has("isbn") {
        conf -= 12;
    }
    if ev.hints.source_tag.iter().any(|t| t == "name:placeholder") {
        conf -= 15;
    }
    if have_identity < 2 {
        conf -= 20;
    }
    if ev.used_ocr {
        conf -= 6;
    }

    let confidence = conf.clamp(0, 100) as u8;
    let needs_review = confidence < 65 || have_identity < 2;

    Decision { entry, confidence, provenance: prov, needs_review }
}

/// Scrub every stored field with the appropriate normaliser.
fn clean_fields(e: &mut Entry) {
    use crate::normalize as n;

    if let Some(v) = e.get("title").map(|s| n::clean_title(s)) {
        e.fields.insert("title".into(), v);
    }
    if let Some(v) = e.get("subtitle").map(|s| n::clean_title(s)) {
        e.fields.insert("subtitle".into(), v);
    }

    for f in ["author", "editor", "translator"] {
        if let Some(v) = e.get(f) {
            let cleaned = n::strip_isbn_label(&n::clean_names(v));
            if cleaned.is_empty() {
                e.fields.remove(f);
            } else {
                e.fields.insert(f.into(), cleaned);
            }
        }
    }

    for f in ["publisher", "institution", "school", "location", "series"] {
        if let Some(v) = e.get(f).map(|s| n::clean_publisher(s)) {
            if v.is_empty() {
                e.fields.remove(f);
            } else {
                e.fields.insert(f.into(), v);
            }
        }
    }

    for f in ["journal", "booktitle"] {
        if let Some(v) = e.get(f).map(|s| n::clean_title(s)) {
            e.fields.insert(f.into(), v);
        }
    }

    // A publisher identical to the journal is a resolver artefact.
    let same = matches!(
        (e.get("journal"), e.get("publisher")),
        (Some(j), Some(p)) if j.eq_ignore_ascii_case(p)
    );
    if same {
        e.fields.remove("publisher");
    }

    // Drop values that vanished during cleaning.
    e.fields.retain(|_, v| !v.trim().is_empty());

    // An entry must not claim the same thing as both author and title.
    let dup = matches!(
        (e.get("author"), e.get("title")),
        (Some(a), Some(t)) if a.eq_ignore_ascii_case(t)
    );
    if dup {
        e.fields.remove("author");
    }
}

/// Does an author string declare an editorial role?
pub fn looks_editorial(s: &str) -> bool {
    let low = s.to_lowercase();
    low.contains("edited by")
        || low.contains("(eds.)")
        || low.contains("(eds)")
        || low.contains("(ed.)")
        || low.contains("(ed)")
        || low.starts_with("eds.")
        || low.starts_with("ed. ")
        || low.contains("herausgegeben von")
        || low.starts_with("herausgegeben")
        || low.ends_with(" hg.")
        || low.contains("a cura di")
        // Latin critical-edition verbs: "edidit", "recensuit", "ediderunt".
        || low.starts_with("edidit")
        || low.starts_with("recensuit")
        || low.starts_with("ediderunt")
        || low.starts_with("edendum curavit")
}

/// Remove the editorial phrase, leaving the people.
pub fn strip_editorial(s: &str) -> String {
    let mut t = s.to_string();
    for pat in [
        "(eds.)", "(eds)", "(ed.)", "(ed)", "eds.", "ed.",
        "edited by", "Edited by", "herausgegeben von", "a cura di", "hg.",
        "edidit", "Edidit", "recensuit", "Recensuit", "ediderunt", "Ediderunt",
    ] {
        t = t.replace(pat, " ");
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ").trim_matches([',', ';', ' ']).to_string()
}

/// Pick the most complete title among the candidates.
///
/// A very common failure is picking a short form ("Euripides IV") when a
/// fuller one exists ("Euripides IV: Helen, the Phoenician Women, Orestes").
/// When one candidate is a prefix of another, the longer one wins: it carries
/// strictly more information about the same document.
fn prefer_fullest_title(cands: &[String]) -> Option<String> {
    let cleaned: Vec<String> = cands
        .iter()
        .map(|c| crate::normalize::clean_title(c))
        .filter(|c| !c.is_empty())
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    let mut best = cleaned[0].clone();
    for c in &cleaned {
        let (a, b) = (best.to_lowercase(), c.to_lowercase());
        let is_prefix = b.starts_with(&a) && b.len() > a.len();
        // Allow "Title" -> "Title: Subtitle" (a separator right after the stem).
        let subtitle_ext = b.starts_with(&a)
            && b.chars().nth(a.len()).map(|ch| {
                ch == ':' || ch == '-' || ch == '(' || ch == ',' || ch == ';'
            }).unwrap_or(false);
        if is_prefix || subtitle_ext {
            best = c.clone();
        }
        // Otherwise keep the current best: two different strings are unrelated
        // documents, and adopting the longer one blindly swaps a correct short
        // title for a wrong long one.
    }
    Some(best)
}

fn best_title(ev: &Evidence, prov: &mut Vec<String>) -> Option<String> {
    // Gather every plausible candidate first, then pick the most complete one.
    // First-wins loses subtitles when PDF metadata holds a short title and the
    // text layer holds the full one.
    let mut cands: Vec<String> = Vec::new();
    if let Some(t) = &ev.pdf_title {
        if is_plausible_title(t) {
            cands.push(t.clone());
        }
    }
    if let Some(t) = &ev.text_title {
        if is_plausible_title(t) {
            cands.push(t.clone());
        }
    }
    if let Some(t) = &ev.hints.title {
        if is_plausible_title(&t.value) {
            cands.push(t.value.clone());
        }
    }
    if let Some(best) = prefer_fullest_title(&cands) {
        let src = if ev.pdf_title.as_deref().map(|t| t == best).unwrap_or(false) {
            "pdfmeta"
        } else if ev.text_title.as_deref().map(|t| t == best).unwrap_or(false) {
            "text"
        } else {
            "name"
        };
        prov.push(format!("title<-{src}"));
        return Some(best);
    }
    // Weak fallbacks: an informative PDF title is still better than nothing.
    if let Some(t) = ev.pdf_title.as_ref().filter(|t| is_informative(t)) {
        prov.push("title<-pdfmeta(weak)".into());
        return Some(t.clone());
    }
    None
}

/// Legacy first-wins selector, kept for reference by tests.
#[allow(dead_code)]
fn best_title_first_wins(ev: &Evidence, prov: &mut Vec<String>) -> Option<String> {
    if let Some(t) = &ev.pdf_title {
        if is_plausible_title(t) {
            prov.push("title<-pdfmeta".into());
            return Some(t.clone());
        }
    }
    if let Some(t) = &ev.text_title {
        if is_plausible_title(t) {
            prov.push("title<-text".into());
            return Some(t.clone());
        }
    }
    if let Some(t) = &ev.hints.title {
        if is_plausible_title(&t.value) {
            prov.push(format!("title<-name({})", t.score));
            return Some(t.value.clone());
        }
    }
    // Weak fallbacks: prefer an informative PDF title, then the filename.
    if let Some(t) = ev.pdf_title.as_ref().filter(|t| is_informative(t)) {
        prov.push("title<-pdfmeta(weak)".into());
        return Some(t.clone());
    }
    None
}

fn best_author(ev: &Evidence, prov: &mut Vec<String>) -> Option<String> {
    if let Some(a) = &ev.pdf_author {
        if is_plausible_author(a) && !a.contains(';') {
            prov.push("author<-pdfmeta".into());
            return Some(a.clone());
        }
    }
    for a in &ev.text_authors {
        if is_plausible_author(a) {
            prov.push("author<-text".into());
            return Some(a.clone());
        }
    }
    if let Some(a) = &ev.hints.author {
        if is_plausible_author(&a.value) {
            prov.push(format!("author<-name({})", a.score));
            return Some(a.value.clone());
        }
    }
    None
}

fn best_year(ev: &Evidence, prov: &mut Vec<String>) -> Option<String> {
    if let Some(y) = &ev.text_year {
        prov.push("date<-text".into());
        return Some(y.clone());
    }
    if let Some(y) = &ev.pdf_year {
        prov.push("date<-pdfmeta".into());
        return Some(y.clone());
    }
    if let Some(y) = &ev.hints.year {
        prov.push(format!("date<-name({})", y.score));
        return Some(y.value.clone());
    }
    None
}

/// Reject useless metadata values.
pub fn is_informative(s: &str) -> bool {
    let t = s.trim();
    if t.len() < 3 {
        return false;
    }
    let lower = t.to_lowercase();
    const BAD: &[&str] = &[
        "untitled",
        "scanned document",
        "document",
        "microsoft word",
        "no title",
        "unknown",
        "pdf",
        "||",
        "\\",
        "-",
        "editor",
        "editors",
        "author",
        "authors",
        "anonymous",
        "admin",
        "administrator",
        "user",
        "and",
        "or",
        "the",
    ];
    if BAD.iter().any(|b| lower == *b) {
        return false;
    }
    if lower.starts_with("microsoft word") || lower.starts_with("untitled") {
        return false;
    }
    // pure digits or all-caps gibberish of a single token
    let alnum = t.chars().filter(|c| c.is_alphanumeric()).count();
    if alnum < 3 {
        return false;
    }
    true
}

/// Does this look like a real person name rather than a placeholder or a
/// shouty running head?
pub fn is_plausible_author(s: &str) -> bool {
    let t = s.trim();
    if !is_informative(t) {
        return false;
    }
    // Collapse letter-spaced words: "a n d" -> "and", "IAN M ORRIS" stays.
    let collapsed = collapse_spaced_letters(t);
    let letters: Vec<char> = collapsed.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() < 2 {
        return false;
    }
    // ALL CAPS (after collapsing letter spacing) is a running head, not a name.
    let upper = letters.iter().filter(|c| c.is_uppercase()).count() as f32 / letters.len() as f32;
    if upper > 0.85 {
        return false;
    }
    // A plausible name has at least 2 tokens or a comma form.
    let tokens = collapsed.split_whitespace().count();
    if tokens < 2 && !collapsed.contains(',') {
        return false;
    }
    // Reject corporate/placeholder words.
    let low = collapsed.to_lowercase();
    const BAD_WORDS: &[&str] = &[
        "editor", "author", "archive", "university", "press", "department", "institute",
        "center", "centre", "society", "association", "committee", "staff", "team",
        "group", "board", "council", "office", "library", "museum", "review", "companion",
        "(eds", "(ed", "eds.)",
    ];
    if BAD_WORDS.iter().any(|w| low.contains(*w)) {
        return false;
    }
    // A name made only of stop words ("By", "Edited By") is not a person.
    const STOP: &[&str] = &["by", "edited", "and", "or", "the", "of", "in", "with", "for"];
    let all_stop = low.split_whitespace().all(|w| STOP.contains(&w));
    if all_stop {
        return false;
    }
    true
}

/// Join single-letter tokens that form a word: "a n d" -> "and".
pub fn collapse_spaced_letters(s: &str) -> String {
    let toks: Vec<&str> = s.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    let mut run: Vec<&str> = Vec::new();
    for t in toks {
        let is_single = t.chars().count() == 1 && t.chars().all(|c| c.is_alphabetic());
        if is_single {
            run.push(t);
        } else {
            if run.len() >= 2 {
                let word: String = run.concat();
                // Only collapse when it forms a plausible word.
                if word.len() <= 4 && matches!(word.to_lowercase().as_str(), "and" | "van" | "von" | "der" | "de" | "la") {
                    out.push(word);
                } else {
                    out.push(run.join(" "));
                }
            } else if run.len() == 1 {
                out.push(run[0].to_string());
            }
            run.clear();
            out.push(t.to_string());
        }
    }
    if !run.is_empty() {
        out.push(run.join(" "));
    }
    out.join(" ")
}

/// A title must not be a running head / series blurb / compositor debris.
pub fn is_plausible_title(s: &str) -> bool {
    let t = s.trim();
    if !is_informative(t) {
        return false;
    }
    // Text recovered through a broken font encoding turns into bullets and
    // separator glyphs. Such a string is not a title, and emitting it makes the
    // .bib unparseable, so refuse it here rather than patch it later.
    let glyph_noise = t
        .chars()
        .filter(|c| matches!(c, '•' | '·' | '◦' | '▪' | '\u{f000}'..='\u{f8ff}' | '\u{fffd}'))
        .count();
    if glyph_noise * 3 >= t.chars().count() {
        return false;
    }
    let low = t.to_lowercase();

    // Printing/compositing debris that appears in the text layer of typeset PDFs.
    const DEBRIS: &[&str] = &[
        "compositor name",
        "7:24pm",
        "iso 15930",
        "electronic document file format",
        "prepress digital data exchange",
        "reproduced from",
        "downloaded from",
        "all rights reserved",
        "printed in",
        "page ",
        "contents",
    ];
    if DEBRIS.iter().any(|d| low.contains(d)) {
        return false;
    }

    // Editorial blurbs announcing a series.
    const BLURB: &[&str] = &[
        "this series provides",
        "blackwell companions",
        "the series provides",
        "edited by",
    ];
    if BLURB.iter().any(|b| low.starts_with(b)) && t.split_whitespace().count() > 6 {
        return false;
    }

    if t.chars().count() > 220 {
        return false;
    }

    // A fragment of an ALL-CAPS running head ("SPECTACLE IN THE",
    // "A COMPANION TO GREEK AND"). A legitimate title may be all-caps but it
    // does not end in a stop word.
    let letters: Vec<char> = t.chars().filter(|c| c.is_alphabetic()).collect();
    let all_caps = !letters.is_empty() && letters.iter().all(|c| c.is_uppercase());
    if all_caps {
        const STOP: &[&str] = &["the", "and", "of", "to", "in", "a", "an", "for", "on", "with"];
        let last_word = low.split_whitespace().last().unwrap_or("");
        if STOP.contains(&last_word) {
            return false;
        }
        if t.split_whitespace().count() <= 5 {
            return false;
        }
    }

    // Filename-shaped titles ("A_Companion_to_Greek_Rhetoric-Blackwell...")
    if t.contains('_') && t.matches('_').count() >= 3 {
        return false;
    }
    // A title that swallowed multiple "-" components reads as a whole filename.
    if t.matches(" - ").count() >= 2 || t.matches('-').count() >= 4 {
        return false;
    }
    true
}

fn infer_type(ev: &Evidence) -> &'static str {
    if ev.text_journal.is_some() || ev.issns.first().is_some() {
        return "article";
    }
    if ev.rel_path.contains("/artigos/") || ev.rel_path.contains("/artigos ") {
        return "article";
    }
    if ev.hints.volume.is_some() || ev.rel_path.contains("/loeb/") {
        return "book";
    }
    if ev.rel_path.contains("/tese") || ev.rel_path.contains("/teses") || ev.rel_path.contains("dissert") {
        return "phdthesis";
    }
    if ev.ext == "epub" || ev.ext == "mobi" || ev.ext == "azw3" {
        return "book";
    }
    if ev.isbns.first().is_some() || ev.hints.publisher.as_ref().map(|p| p.score >= 55).unwrap_or(false) {
        return "book";
    }
    "misc"
}

fn guess_language(ev: &Evidence) -> Option<String> {
    let t = ev.text_title.as_deref().unwrap_or("");
    let sample = format!("{} {}", t, ev.hints.title.as_ref().map(|h| h.value.clone()).unwrap_or_default());
    let latin = sample.chars().filter(|c| c.is_alphabetic()).count();
    for (needle, lang) in [
        ("\u{03b1}", "greek"),
        ("\u{0430}", "russian"),
    ] {
        if sample.contains(needle) {
            return Some(lang.to_string());
        }
    }
    if latin == 0 {
        return None;
    }
    // Coarse marker-word voting on the title is unreliable; leave unset rather
    // than guess wrong. Directory hints are more trustworthy.
    for seg in ev.rel_path.split('/') {
        match seg {
            "grego" | "griego" | "ancient-greek" => return Some("greek".into()),
            "lituano" => return Some("lithuanian".into()),
            "germânico" | "germanico" | "alemanha" => return Some("german".into()),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nameparse::NameHints;

    fn base_ev() -> Evidence {
        Evidence {
            rel_path: "flat/1988_Adcock.pdf".into(),
            ext: "pdf".into(),
            hints: NameHints {
                year: Some(crate::nameparse::Scored { value: "1988".into(), score: 90 }),
                title: Some(crate::nameparse::Scored { value: "Bayesian Approach".into(), score: 60 }),
                author: Some(crate::nameparse::Scored { value: "Adcock, C. J.".into(), score: 65 }),
                ..Default::default()
            },
            text_quality: 0.8,
            ..Default::default()
        }
    }

    #[test]
    fn filename_only_entry() {
        let ev = base_ev();
        let d = decide(&ev);
        assert_eq!(d.entry.get("date"), Some("1988"));
        assert_eq!(d.entry.get("file"), Some("flat/1988_Adcock.pdf"));
    }

    #[test]
    fn online_beats_filename() {
        let mut ev = base_ev();
        ev.resolved = Some(Resolved {
            source: "crossref:doi".into(),
            entry_type: "article".into(),
            title: Some("The real title".into()),
            authors: vec!["Adcock, C. J.".into()],
            date: Some("1988".into()),
            journal: Some("The Statistician".into()),
            doi: Some("10.1/x".into()),
            ..Default::default()
        });
        let d = decide(&ev);
        assert_eq!(d.entry.get("title"), Some("The real title"));
        assert_eq!(d.entry.entry_type, "article");
        assert!(d.confidence >= 60);
    }

    #[test]
    fn scanned_document_title_rejected() {
        let mut ev = base_ev();
        ev.pdf_title = Some("Scanned Document".into());
        let d = decide(&ev);
        assert_ne!(d.entry.get("title"), Some("Scanned Document"));
    }

    #[test]
    fn placeholder_lowers_confidence() {
        let mut ev = base_ev();
        ev.hints.source_tag = vec!["name:placeholder".into()];
        let d = decide(&ev);
        assert!(d.needs_review || d.confidence < 70);
    }
}

#[cfg(test)]
mod fullmatch_tests {
    use super::*;

    #[test]
    fn prefers_fullest_title() {
        let c = vec!["Euripides IV".to_string(),
                     "Euripides IV: Helen, the Phoenician Women, Orestes".to_string()];
        assert_eq!(prefer_fullest_title(&c).unwrap(),
                   "Euripides IV: Helen, the Phoenician Women, Orestes");
    }

    #[test]
    fn prefers_fullest_regardless_of_order() {
        let c = vec!["Interpreting a Classic: Demosthenes and His Ancient Commentators".to_string(),
                     "Interpreting a Classic".to_string()];
        assert_eq!(prefer_fullest_title(&c).unwrap(),
                   "Interpreting a Classic: Demosthenes and His Ancient Commentators");
    }

    #[test]
    fn does_not_merge_unrelated_titles() {
        let c = vec!["Categorial Features".to_string(),
                     "Armenian historical phonology II".to_string()];
        assert_eq!(prefer_fullest_title(&c).unwrap(), "Categorial Features");
    }

    #[test]
    fn detects_editorial_role() {
        assert!(looks_editorial("edited by Michael Gagarin, David Cohen"));
        assert!(looks_editorial("George Boys-Stones (eds.)"));
        assert!(looks_editorial("herausgegeben von Joachim Latacz"));
        assert!(!looks_editorial("Baker, Mark C."));
        assert_eq!(strip_editorial("edited by Glenn R. Bugh"), "Glenn R. Bugh");
    }
}
