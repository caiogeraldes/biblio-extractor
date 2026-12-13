//! Filename-based metadata heuristics.
//!
//! The corpus has almost no usable embedded PDF metadata ("Scanned Document"),
//! but filenames are information-dense and follow a small number of grammars.
//! Observed shapes (from /mnt/drive/docs):
//!
//!   Author-Title-Year, Publisher-libgen.li.pdf
//!   Series-Author-editor-Title-Year, Publisher-doi-libgen.li.pdf
//!   Title-Author-Year, Publisher-libgen.li.pdf
//!   1988_Adcock.pdf                                  year_author
//!   2005_MichaelaMahlberg_GeneralNouns.pdf           year_author_title
//!   L357-Dionysius_of_Halicarnassus_...pdf           Loeb volume
//!   10.1016j.lingua.2008.09.005.pdf                  mangled DOI
//!   fft008.pdf / 1-s2.0-S0749596X23000943-main.pdf   publisher ids
//!
//! Underscores are intra-word spaces; hyphens separate components. The year is
//! the strongest anchor: the component that *starts* with a 4-digit year is
//! `Year, Publisher`, and everything before it is `[Series-][Author-][Title]`.

use once_cell::sync::Lazy;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NameHints {
    pub title: Option<Scored>,
    pub author: Option<Scored>,
    pub year: Option<Scored>,
    pub publisher: Option<Scored>,
    pub volume: Option<Scored>,
    pub doi: Option<String>,
    pub isbn: Option<String>,
    pub source_tag: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scored {
    pub value: String,
    pub score: u8,
}

impl Scored {
    fn new(v: impl Into<String>, s: u8) -> Self {
        Scored { value: v.into(), score: s }
    }
}

static YEAR: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(1[5-9]\d\d|20[0-4]\d)").unwrap());
static YEAR_ANY: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b(1[5-9]\d\d|20[0-4]\d)\b").unwrap());
static DOI_UNDERSCORE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(10\.\d{4,9})_([a-zA-Z0-9][\w./-]{2,})$").unwrap());
static DOI_MANGLED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(10\.\d{4,9})([a-zA-Z][\w./-]{2,})$").unwrap());
static ISBN_RE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b(97[89]\d{10}|\d{9}[\dXx])\b").unwrap());
/// "isbn13_9780470761205" / "isbn_9004099891"
static ISBN_LABELED: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)isbn(?:1[03])?[_-]?(97[89]\d{10}|\d{9}[\dXx])").unwrap());
static LIBGEN: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)[-_](?:libgen|bookzz|bookfi|booksee|z-lib|zlib|annas?-archive|annas_archive|book4you).*$").unwrap()
});
/// Anna's Archive appends "<md5>-<md5>-Anna’s_Archive" or "anna’s archive".
static ANNAS: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)[-_]?(?:anna['’]?s[_ ]archive).*$").unwrap());
/// Long md5-ish hex runs used as download ids.
static MD5ISH: Lazy<Regex> = Lazy::new(|| Regex::new(r"[0-9a-f]{24,}").unwrap());
static LOEB: Lazy<Regex> = Lazy::new(|| Regex::new(r"^(L\d{3})").unwrap());
static PLACEHOLDER: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)^(main|scan|document|untitled|book|file|\d{1,8}|[a-f0-9]{16,}|.+-\d{5,}-main)$").unwrap()
});
static PUBLISHER_HINT: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(University Press|Universit[aä]tsverlag|Verlag|Press|Editions?|GmbH|Publishing|Editora|Brill|Harrassowitz|Teubner|Gredos|Wiley|Routledge|Blackwell|Springer|Bloomsbury|Harvard|Oxford|Cambridge)")
        .unwrap()
});
static PUBLISHER_TAIL: Lazy<Regex> = Lazy::new(|| {
    // after the year: "_Publisher[, Country]" possibly followed by identifiers
    Regex::new(r"^([A-Z][A-Za-z&'’,.\- ]+?)(?:[,\-]\s*(?:libgen|10\.|\d{6,}|[A-Z]{2,}\b).*)?$").unwrap()
});
/// Words that mark the preceding component as an editor tag, not a person.
static EDITOR_TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)(^|_)editors?($|_)").unwrap());

fn clean(s: &str) -> String {
    s.replace('_', " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn tidy(s: &str) -> String {
    clean(s)
        .trim_matches(|c: char| !c.is_alphanumeric() && c != '"' && c != '\'')
        .to_string()
}

/// "McClure, Laura K.editor" -> "McClure, Laura K."
fn strip_editor_tag(s: &str) -> String {
    let t = EDITOR_TAG.replace(s, "_");
    t.trim_matches(|c: char| c == '_' || c == ' ' || c == ',').to_string()
}

/// Does this component read like one or more personal names?
fn looks_like_names(s: &str) -> bool {
    let t = s.trim();
    if t.is_empty() || t.chars().count() > 120 {
        return false;
    }
    if PUBLISHER_HINT.is_match(t) || YEAR_ANY.is_match(t) && t.chars().count() < 8 {
        return false;
    }
    // A person-name block is a handful of tokens. Six or more words joined by
    // underscores is a title with a subtitle, not authors.
    let word_count = t.split('_').map(|p| p.split_whitespace().count()).sum::<usize>();
    if word_count > 9 {
        return false;
    }
    // Title-ish vocabulary rules out a name.
    let low = t.to_lowercase();
    for bad in ["companion", "handbook", "tragedy", "history", "introduction", "guide", "studies"] {
        if low.contains(bad) {
            return false;
        }
    }
    // Whitespace-separated tokens joined by `_` are separate names.
    let parts: Vec<&str> = t.split('_').filter(|p| !p.is_empty()).collect();
    let mut plausible = 0;
    for p in &parts {
        let p = p.trim();
        if p.is_empty() {
            continue;
        }
        // "McClure, Laura K." / "John Miles Foley" / "Foley" / "P.E.Easterling"
        let has_comma = p.contains(',');
        let words = p.split_whitespace().count();
        let capitals = p
            .split_whitespace()
            .filter(|w| w.chars().next().map(|c| c.is_uppercase()).unwrap_or(false))
            .count();
        let name_like = (has_comma && words >= 1)
            || (words >= 2 && capitals * 2 >= words && p.split_whitespace().all(|w| w.chars().count() <= 20))
            || (words == 1 && p.chars().count() > 2 && p.chars().next().map(|c| c.is_uppercase()).unwrap_or(false) && !PUBLISHER_HINT.is_match(p));
        if name_like {
            plausible += 1;
        }
    }
    plausible > 0 && plausible * 2 >= parts.len()
}

pub fn from_path(path: &str) -> NameHints {
    let mut hints = NameHints::default();

    let file = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    let mut stem = file.rsplit_once('.').map(|(a, _)| a).unwrap_or(&file).to_string();

    // Strip download-site suffixes FIRST: they corrupt DOI/number extraction.
    // "...-libgen.li" / "...-Anna’s_Archive" -> "..."
    if LIBGEN.is_match(&stem) {
        hints.source_tag.push("name:libgen".into());
        stem = LIBGEN.replace(&stem, "").to_string();
    }
    if ANNAS.is_match(&stem) {
        hints.source_tag.push("name:annas".into());
        stem = ANNAS.replace(&stem, "").to_string();
    }

    // ---- identifiers embedded in the name -------------------------------
    if let Some(c) = DOI_UNDERSCORE.captures(&stem).or_else(|| DOI_MANGLED.captures(&stem)) {
        let tail = c[2].trim_end_matches(|ch: char| ch == '-' || ch == '_' || ch == '.' || ch == ',');
        // 10.1002_9781119257530 -> 10.1002/9781119257530
        if tail.len() > 3 {
            hints.doi = Some(format!("{}/{}", &c[1], tail));
            hints.source_tag.push("name:doi".into());
        }
    }
    // "isbn13_9780470761205" / "isbn_9004099891" is the most reliable form.
    if let Some(c) = ISBN_LABELED.captures(&stem) {
        let cand = c[1].to_string();
        if crate::ids::valid_isbn(&cand) {
            hints.isbn = Some(crate::ids::normalize_isbn(&cand));
            hints.source_tag.push("name:isbn".into());
        }
    }
    if hints.isbn.is_none() {
        if let Some(m) = ISBN_RE.find(&stem) {
            if crate::ids::valid_isbn(m.as_str()) {
                hints.isbn = Some(crate::ids::normalize_isbn(m.as_str()));
                hints.source_tag.push("name:isbn".into());
            }
        }
    }

    // Drop md5 download ids: they are noise, never metadata.
    if MD5ISH.is_match(&stem) {
        hints.source_tag.push("name:md5-stripped".into());
        stem = MD5ISH.replace_all(&stem, "").to_string();
        stem = stem.trim_matches(|c: char| c == '-' || c == '_').to_string();
    }

    // ---- normalise separators -------------------------------------------
    let mut base = stem.clone();
    base = base.replace(['[', ']', '(', ')'], " ");
    // a trailing mangled DOI or numeric id
    base = base
        .trim_end_matches(|c: char| c == '-' || c == '_' || c == ',' || c == ' ')
        .to_string();

    if PLACEHOLDER.is_match(base.trim()) {
        hints.source_tag.push("name:placeholder".into());
        return enrich_from_dirs(path, hints);
    }

    // Loeb volume code L357-
    if let Some(c) = LOEB.captures(&base) {
        hints.volume = Some(Scored::new(c[1].to_string(), 70));
        hints.source_tag.push("name:loeb".into());
        base = base[c[1].len()..].trim_start_matches(['-', '_', ' ']).to_string();
    }

    // ---- component split ------------------------------------------------
    let parts: Vec<String> = base.split('-').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect();

    // Find the component that starts with the year -> that is "Year, Publisher".
    let year_idx = parts.iter().position(|p| YEAR.is_match(p));

    match year_idx {
        Some(yi) => {
            let y = YEAR.captures(&parts[yi]).map(|c| c[1].to_string()).unwrap();
            hints.year = Some(Scored::new(y, 90));
            hints.source_tag.push("name:year".into());

            // Publisher: the remainder of that component after "YYYY, ".
            let rest = parts[yi]
                .split_once(',')
                .map(|(_, p)| p.trim())
                .unwrap_or("")
                .to_string();
            if !rest.is_empty() {
                // cut off a trailing mangled DOI / long id
                let pub_only = rest
                    .split_once("10.").map(|(a, _)| a.to_string()).unwrap_or(rest.clone());
                let pub_only = pub_only.trim_end_matches(|c: char| c == ',' || c == '-').trim().to_string();
                if !pub_only.is_empty() && pub_only.split_whitespace().count() <= 8 {
                    hints.publisher = Some(Scored::new(clean(&pub_only), 70));
                    hints.source_tag.push("name:publisher".into());
                }
            }

            assign_title_author(&mut hints, &parts[..yi]);
        }
        None => {
            // YYYY_Name_Title form
            let us: Vec<&str> = base.split('_').collect();
            if let Some(first) = us.first() {
                if let Some(c) = YEAR.captures(first) {
                    hints.year = Some(Scored::new(c[1].to_string(), 85));
                    hints.source_tag.push("name:year".into());
                    let rest: Vec<String> = us[1..].iter().map(|s| s.to_string()).collect();
                    assign_title_author(&mut hints, &rest);
                }
            }
            if hints.title.is_none() {
                assign_title_author(&mut hints, &parts);
            }
        }
    }

    // If the publisher sits in a component *after* the year one, pick it up.
    if hints.publisher.is_none() {
        if let Some(yi) = year_idx {
            if let Some(next) = parts.get(yi + 1) {
                let cand = tidy(next);
                if !cand.is_empty() && PUBLISHER_HINT.is_match(&cand) {
                    hints.publisher = Some(Scored::new(cand, 60));
                    hints.source_tag.push("name:publisher".into());
                }
            }
        }
    }

    if hints.title.is_none() && !base.is_empty() {
        // Do NOT emit the whole filename as a title: it is a concatenation of
        // author/title/publisher and reads as garbage. Leave it unset so the
        // entry is flagged for human review instead.
        hints.source_tag.push("name:no-title".into());
    }

    enrich_from_dirs(path, hints)
}

/// Given the components preceding the year, pick the title and the author.
///
/// The common order is `[Series-]Author-Title`, so the *last* component is
/// normally the title and an earlier person-name component the author. When
/// only one component remains it is ambiguous; prefer the title unless the
/// text is obviously a person.
fn assign_title_author(hints: &mut NameHints, parts: &[String]) {
    if parts.is_empty() {
        return;
    }

    // Drop series names appearing at either end:
    //   "Blackwell_Companions_to_the_Ancient_World-" (leading)
    //   "-Blackwell_Companions_to_the_Ancient_World" (trailing)
    // A *series* name is a bare collection title: "Blackwell_Companions_to_the
    // _Ancient_World", "Oxford_Handbook_Series", "Routledge_Revivals". It is
    // NOT a real book title that merely mentions Handbook/Companion.
    let is_series = |p: &str| -> bool {
        let low = p.to_lowercase();
        let generic = low.contains("companions to")
            || low.contains("companion to")
            || low.contains("handbook series")
            || low.ends_with("series")
            || low.contains("revivals")
            || low.contains("guides to")
            || low.contains("companions_to");
        // A genuine series component carries no article-specific subtitle and
        // is usually short-ish (< 8 words).
        generic && p.split_whitespace().count() <= 8
    };

    let mut start = 0usize;
    while start + 1 < parts.len() && is_series(&parts[start]) {
        hints.source_tag.push("name:series-skipped".into());
        start += 1;
    }
    let mut end = parts.len();
    while end > start + 1 && is_series(&parts[end - 1]) {
        hints.source_tag.push("name:series-skipped".into());
        end -= 1;
    }
    // An "editors"/"editor" component marks the end of the author block and
    // the start of the title: "...-authors-editors-The_Title" -> the title is
    // whatever follows. Also handles a trailing tag.
    let mut kept: Vec<String> = parts[start..end].to_vec();
    let tag_pos = kept.iter().position(|p| {
        matches!(p.to_lowercase().as_str(), "editor" | "editors" | "ed." | "eds.")
    });
    if let Some(tp) = tag_pos {
        hints.source_tag.push("name:editors".into());
        if tp + 1 < kept.len() {
            // Authors are before the tag; title is after it.
            let body: Vec<String> = kept[tp + 1..].to_vec();
            let authors = kept[..tp].join("_");
            kept = body;
            if looks_like_names(&authors) {
                hints.author = Some(Scored::new(tidy(&authors), 72));
                hints.source_tag.push("name:author".into());
            }
        } else {
            // Trailing tag: fold it into the last author component.
            kept.remove(tp);
            if !kept.is_empty() {
                let i = kept.len() - 1;
                kept[i] = format!("{}_editors", kept[i]);
            }
        }
    }
    let parts = &kept[..];
    if parts.is_empty() {
        return;
    }

    // Drop trailing publisher ids: "114022854", "92719229", "-main", "libgen".
    let mut parts: Vec<String> = parts.to_vec();
    while parts.len() > 1 {
        let last = parts[parts.len() - 1].trim().to_string();
        let numeric = !last.is_empty() && last.chars().all(|c| c.is_ascii_digit()) && last.len() >= 4;
        let junk = matches!(last.to_lowercase().as_str(), "main" | "libgen" | "li" | "pdf") || last.len() <= 2;
        if numeric || junk {
            parts.pop();
        } else {
            break;
        }
    }
    let parts = &parts[..];
    if parts.is_empty() {
        return;
    }

    if parts.len() == 1 {
        let only = &parts[0];
        let t = tidy(only);
        // If an editor tag already gave us the authors, this is the title.
        if hints.author.is_some() {
            hints.title = Some(Scored::new(t, 70));
            hints.source_tag.push("name:title".into());
        } else if looks_like_names(only) && only.split_whitespace().count() <= 4 && !t.contains(':') {
            hints.author = Some(Scored::new(strip_editor_tag(&t), 55));
            hints.source_tag.push("name:author".into());
        } else {
            hints.title = Some(Scored::new(t, 55));
            hints.source_tag.push("name:title".into());
        }
        return;
    }

    // Two orders occur in the corpus:
    //   "Author-Title"   (John_Miles_Foley-A_Companion_to_Ancient_Epic)
    //   "Title-Author"   (The_Cambridge_Companion_to_Greek_Tragedy-P.E.Easterling)
    // Decide by which end reads like a person name.
    let is_person = |p: &str| -> bool {
        let t = p.trim();
        if t.is_empty() || t.chars().count() > 60 {
            return false;
        }
        let words = t.split_whitespace().count();
        if words > 5 {
            return false;
        }
        if PUBLISHER_HINT.is_match(t) || YEAR_ANY.is_match(t) {
            return false;
        }
        let low = t.to_lowercase();
        for bad in ["companion", "handbook", "tragedy", "history", "introduction", "guide", "studies", "series", "ancient"] {
            if low.contains(bad) {
                return false;
            }
        }
        // "Foley", "P.E.Easterling", "John Miles Foley", "McClure, Laura K."
        let caps = t
            .split_whitespace()
            .filter(|w| w.chars().next().map(|c| c.is_uppercase()).unwrap_or(false))
            .count();
        (t.contains(',') && words >= 1) || (words >= 2 && caps * 2 >= words) || (words == 1 && t.chars().count() > 2)
    };

    let first = &parts[0];
    let last = &parts[parts.len() - 1];
    let first_is_name = is_person(first);
    let last_is_name = is_person(last);

    let (title_src, author_src) = if first_is_name && !last_is_name {
        // Author-Title order.
        let a = parts[..parts.len() - 1].join("_");
        (last.clone(), a)
    } else if last_is_name && !first_is_name {
        // Title-Author order.
        let t = parts[..parts.len() - 1].join("-");
        (t, last.clone())
    } else if last_is_name && first_is_name {
        // Ambiguous: Author-Title is the most common shape in this corpus.
        let a = parts[..parts.len() - 1].join("_");
        (last.clone(), a)
    } else {
        (parts.join("-"), String::new())
    };

    let title_tidy = tidy(&title_src);
    let title_ok = title_tidy.split_whitespace().count() >= 2 || title_tidy.chars().count() > 25;

    if !author_src.is_empty() {
        let a = tidy(&strip_editor_tag(&author_src));
        if !a.is_empty() && a.chars().count() <= 120 && a.split_whitespace().count() <= 12 {
            hints.author = Some(Scored::new(a, 70));
            hints.source_tag.push("name:author".into());
        }
    }

    if title_ok {
        hints.title = Some(Scored::new(title_tidy, 70));
        hints.source_tag.push("name:title".into());
    } else {
        let all = parts.join("-");
        hints.title = Some(Scored::new(tidy(&all), 45));
        hints.source_tag.push("name:title".into());
    }
}

/// Directory names like `textos/grego/homerus/crítica` add subject signal.
fn enrich_from_dirs(path: &str, mut hints: NameHints) -> NameHints {
    let dirs: Vec<String> = std::path::Path::new(path)
        .parent()
        .map(|p| {
            p.components()
                .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
                .filter(|s| s.len() > 2)
                .collect()
        })
        .unwrap_or_default();
    for d in dirs.iter().rev().take(6) {
        if matches!(d.as_str(), "docs" | "mnt" | "drive" | "pdf" | "pdfs" | "tmp" | "flat") {
            continue;
        }
        hints.source_tag.push(format!("dir:{d}"));
    }
    hints
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_author() {
        let h = from_path("/x/flat/1988_Adcock.pdf");
        assert_eq!(h.year.as_ref().unwrap().value, "1988");
    }

    #[test]
    fn author_title_year_publisher() {
        let h = from_path("/x/companions/John_Miles_Foley-A_Companion_to_Ancient_Epic-Blackwell_Companions_to_the_Ancient_World-2005,_Wiley-Blackwell.pdf");
        assert_eq!(h.year.as_ref().unwrap().value, "2005");
        let a = h.author.as_ref().unwrap().value.clone();
        assert!(a.contains("Foley"), "author={a}");
        let t = h.title.as_ref().unwrap().value.clone();
        assert!(t.contains("Companion"), "title={t}");
        assert!(t.contains("Ancient Epic"), "title={t}");
        let p = h.publisher.as_ref().unwrap().value.clone();
        assert!(p.contains("Wiley"), "publisher={p}");
    }

    #[test]
    fn series_author_editor_title() {
        let h = from_path("/x/companions/Oxford_Handbook_Series-George_Boys-Stones,_Barbara_Graziosi,_Phiroze_Vasunia-editors-The_Oxford_Handbook_of_Hellenic_Studies-2009,_Oxford_University_Press,_USA-libgen.li.pdf");
        assert_eq!(h.year.as_ref().unwrap().value, "2009");
        let t = h.title.as_ref().unwrap().value.clone();
        assert!(t.contains("Hellenic"), "title={t}");
        let p = h.publisher.as_ref().unwrap().value.clone();
        assert!(p.contains("Oxford"), "publisher={p}");
    }

    #[test]
    fn mangled_doi_underscore() {
        let h = from_path("/x/McClure,_Laura_K.editor-A_Companion_to_Euripides-2016,_John_Wiley_and_Sons,_Inc.10.1002_9781119257530-libgen.li.pdf");
        assert_eq!(h.doi.as_deref(), Some("10.1002/9781119257530"));
    }

    #[test]
    fn mangled_doi_dot() {
        let h = from_path("/x/flat/10.1016j.lingua.2008.09.005.pdf");
        assert_eq!(h.doi.as_deref(), Some("10.1016/j.lingua.2008.09.005"));
    }

    #[test]
    fn placeholder_is_rejected() {
        // A bare hash name carries no metadata.
        let h = from_path("/x/linguística/6e6fe8222c245c82c0e8f75884462a3f.pdf");
        assert!(
            h.title.is_none() || h.source_tag.iter().any(|t| t == "name:placeholder"),
            "tags={:?} title={:?}",
            h.source_tag,
            h.title
        );
    }

    #[test]
    fn loeb_volume() {
        let h = from_path("/x/L357-Dionysius_of_Halicarnassus_Roman_Antiquities_III.pdf");
        assert_eq!(h.volume.as_ref().unwrap().value, "L357");
    }

    #[test]
    fn title_first_then_author() {
        let h = from_path("/x/The_Cambridge_Companion_to_Greek_Tragedy-P.E.Easterling-1997,_Cambridge_University_Press-114022854-libgen.li.pdf");
        assert_eq!(h.year.as_ref().unwrap().value, "1997");
        let a = h.author.as_ref().unwrap().value.clone();
        assert!(a.contains("Easterling"), "author={a}");
        let t = h.title.as_ref().unwrap().value.clone();
        assert!(t.contains("Greek Tragedy"), "title={t}");
    }


}
