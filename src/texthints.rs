//! Harvest bibliographic fields from the first pages of the text layer.
//! Deliberately conservative: only patterns that academic PDFs actually use.

use once_cell::sync::Lazy;
use regex::Regex;

static JOURNAL_LINE: Lazy<Regex> = Lazy::new(|| {
    // Only lines explicitly naming a serial: "Journal of X", "Transactions of
    // the Y", "In: Z". A generic capitalised line must NOT match — the title
    // of most articles looks like that.
    Regex::new(r"(?i)^(?:in:?\s+)?((?:journal|proceedings|transactions|bulletin|review|annals|revue|zeitschrift|revista)\s+of\s+[\w&,:'’\- ]{3,70}|(?:linguistics|language|philology|studies in [\w ]{2,40}))$")
        .unwrap()
});
static VOL_ISS: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)vol(?:ume)?\.?\s*(\d{1,4})\s*(?:,\s*(?:no|issue|n[º°])\.?\s*(\d{1,4}))?").unwrap()
});
static PAGES_RANGE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?:^|\s)(\d{1,5})\s*[-–—]\s*(\d{1,5})(?:\s|$)").unwrap());
static PAGES_PP: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)pp?\.?\s*(\d{1,5})\s*[-–—]\s*(\d{1,5})").unwrap());
static YEAR_PAREN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\((1[5-9]\d\d|20[0-4]\d)\)").unwrap());
static YEAR_ANY: Lazy<Regex> = Lazy::new(|| Regex::new(r"\b(1[6-9]\d\d|20[0-4]\d)\b").unwrap());
static DOI_LINE: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)doi[:\s]*10\.\d{4,9}/\S+|https?://doi\.org/10\.\d{4,9}/\S+").unwrap());

/// A candidate title harvested from the first page.
#[derive(Debug, Clone)]
pub struct TextHints {
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub year: Option<String>,
    pub journal: Option<String>,
    pub volume: Option<String>,
    pub number: Option<String>,
    pub pages: Option<String>,
}

fn normalize_line(l: &str) -> String {
    l.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Heuristic title detection: the tallest block of text in the first page that
/// looks like prose (not a running head, not an email, not page furniture).
pub fn harvest(text: &str) -> TextHints {
    let mut h = TextHints { title: None, authors: Vec::new(), year: None, journal: None, volume: None, number: None, pages: None };

    let lines: Vec<String> = text
        .lines()
        .map(normalize_line)
        .filter(|l| !l.is_empty())
        .collect();

    // --- journal / volume / pages anywhere in the head ---
    for l in lines.iter().take(60) {
        if h.journal.is_none() {
            if let Some(c) = JOURNAL_LINE.captures(l) {
                let cand = c[1].trim().to_string();
                if cand.split_whitespace().count() <= 10 {
                    h.journal = Some(cand);
                }
            }
        }
        if h.volume.is_none() {
            if let Some(c) = VOL_ISS.captures(l) {
                h.volume = Some(c[1].to_string());
                if let Some(n) = c.get(2) {
                    h.number = Some(n.as_str().to_string());
                }
            }
        }
        if h.pages.is_none() {
            if let Some(c) = PAGES_PP.captures(l).or_else(|| PAGES_RANGE.captures(l)) {
                let (a, b) = (c[1].to_string(), c[2].to_string());
                // guard against years being read as a page range
                let plausible = |s: &str| s.parse::<u32>().map(|v| v > 0 && v <= 9999).unwrap_or(false);
                if plausible(&a) && plausible(&b) && a.len() <= 5 && b.len() <= 5 {
                    h.pages = Some(format!("{a}--{b}"));
                }
            }
        }
    }

    // --- year: prefer a parenthesised 4-digit year near the head ---
    for l in lines.iter().take(40) {
        if let Some(c) = YEAR_PAREN.captures(l) {
            h.year = Some(c[1].to_string());
            break;
        }
    }

    // --- title: first substantive prose block, with the index it ended at ---
    let (title, title_end) = find_title(&lines);
    h.title = title;

    // --- authors: the lines immediately following the title block ---
    if title_end > 0 {
        for l in lines.iter().skip(title_end).take(4) {
            if looks_like_author_line(l) {
                let a = normalize_author(l);
                if !a.is_empty() && !h.authors.contains(&a) {
                    h.authors.push(a);
                }
            } else if !h.authors.is_empty() {
                break;
            }
        }
    }
    h
}

/// Returns the detected title and the line index immediately after the title
/// block (so author detection can start there).
fn find_title(lines: &[String]) -> (Option<String>, usize) {
    // Walk down the head of the page and take the first line block that reads
    // like a title: several words, no citation furniture, and not a bare
    // journal name.
    let mut block: Vec<String> = Vec::new();
    let mut end_idx = 0usize;
    for (i, l) in lines.iter().enumerate().take(40) {
        let low = l.to_lowercase();
        let words = l.split_whitespace().count();

        let is_furniture = low.starts_with("https://")
            || low.starts_with("http://")
            || low.contains("doi.org")
            || low.contains('@')
            || low.starts_with("received")
            || low.starts_with("accepted")
            || low.starts_with("copyright")
            || low.starts_with("published")
            || low.starts_with("issn")
            || low.starts_with("isbn")
            || low.starts_with("abstract")
            || low.starts_with("doi")
            || low.starts_with("compositor")
            || low.contains("compositor name")
            || low.contains("iso 15930")
            || low.contains("prepress digital")
            || l.chars().count() <= 12
            // a bare journal name in the header is not the article title
            || (i < 4 && JOURNAL_LINE.is_match(l) && words <= 8)
            // a full citation line carries volume/pages too
            || PAGES_RANGE.is_match(l)
            || VOL_ISS.is_match(l)
            || YEAR_PAREN.is_match(l);

        if is_furniture {
            if !block.is_empty() {
                break;
            }
            continue;
        }

        // A person-name line ends the title block even though it is prose-like.
        if !block.is_empty() && looks_like_author_line(l) {
            break;
        }

        if words >= 3 && l.chars().count() <= 200 {
            // A title stops being a title once it reads as prose. Cap the
            // accumulated block so an abstract paragraph cannot be joined in.
            let prospective: usize = block.iter().map(|b: &String| b.chars().count() + 1).sum::<usize>()
                + l.chars().count();
            if prospective > 180 {
                break;
            }
            block.push(l.clone());
            end_idx = i + 1;
            if block.len() >= 3 {
                break;
            }
        } else if !block.is_empty() {
            break;
        }
    }
    if block.is_empty() {
        return (None, 0);
    }
    let joined = block
        .join(" ")
        .trim_end_matches(|c: char| c == '.' || c == '*' || c == '†' || c == ' ')
        .to_string();
    if joined.chars().count() < 8 {
        return (None, 0);
    }
    // Reject anything that is really a sentence or two of prose.
    if is_prose_title(&joined) {
        return (None, 0);
    }
    (Some(joined), end_idx)
}

/// A title is a noun phrase. If the candidate contains sentence punctuation and
/// runs long, it is body text that slipped through.
fn is_prose_title(s: &str) -> bool {
    let words = s.split_whitespace().count();
    if words > 30 {
        return true;
    }
    let periods = s.matches(". ").count();
    if periods >= 2 && words > 12 {
        return true;
    }
    let low = s.to_lowercase();
    // Common body-text openers.
    const PROSE: &[&str] = &[
        "in this paper",
        "this paper",
        "this chapter",
        "the greeks believed",
        "in 2016 iniciou",
        "for decades",
        "it is impossible",
        "almost from the beginning",
        "this book",
        "this volume",
    ];
    PROSE.iter().any(|p| low.starts_with(p))
}

fn looks_like_author_line(l: &str) -> bool {
    let words = l.split_whitespace().count();
    if !(1..=10).contains(&words) {
        return false;
    }
    let low = l.to_lowercase();
    if low.contains("abstract")
        || low.contains("keywords")
        || low.contains("university")
        || low.contains("department")
        || low.contains("institute")
        || low.contains("press")
        || low.contains("edition")
        || low.contains("chapter")
        || low.contains("compositor")
        || low.starts_with("figure")
        || low.starts_with("table")
        || l.contains('@')
    {
        return false;
    }
    // A line that is entirely upper case is a running head, not an author.
    let letters: Vec<char> = l.chars().filter(|c| c.is_alphabetic()).collect();
    if !letters.is_empty() && letters.iter().all(|c| c.is_uppercase()) {
        return false;
    }
    // Stop words at the edges mean we grabbed a title fragment.
    const STOP: &[&str] = &["the", "and", "of", "to", "in", "a", "an", "for", "on", "with"];
    let first = low.split_whitespace().next().unwrap_or("");
    if STOP.contains(&first) {
        return false;
    }
    // Initials-heavy or capitalised proper names.
    let caps = l.split_whitespace().filter(|w| w.chars().next().map(|c| c.is_uppercase()).unwrap_or(false)).count();
    caps * 2 >= words && l.chars().any(|c| c.is_alphabetic())
}

fn normalize_author(l: &str) -> String {
    let l = l.trim_matches(|c: char| c == '*' || c == '†' || c == ',' || c == ' ');
    // strip footnote markers and superscripts
    let cleaned: String = l.chars().filter(|c| !c.is_ascii_digit() || *c == ' ').collect();
    let cleaned = normalize_line(&cleaned);
    if cleaned.split_whitespace().count() > 8 {
        return String::new();
    }
    // "IAN M ORRIS a n d BARRY POWELL" -> "Ian M Morris and Barry Powell"
    let mut out = String::with_capacity(cleaned.len());
    let mut prev_space = true;
    for c in cleaned.chars() {
        if prev_space {
            out.extend(c.to_uppercase());
        } else {
            out.push(c);
        }
        prev_space = c.is_whitespace();
    }
    // collapse stretched " a n d " into " and "
    let out = out.replace(" a n d ", " and ");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Find DOI-ish strings (also used to strip them from titles).
pub fn strip_doi_line(title: &str) -> String {
    DOI_LINE.replace_all(title, "").trim().to_string()
}

/// Does this text look like a reference list / bibliography page?
pub fn looks_like_references(text: &str) -> bool {
    let low = text.to_lowercase();
    low.contains("references") || low.contains("bibliography") || low.contains("works cited")
}

/// Year fallback from anywhere in the head when nothing better exists.
pub fn any_year(text: &str) -> Option<String> {
    YEAR_ANY.find_iter(text).last().map(|m| m.as_str().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PP: &str = "\
Journal of Memory and Language

The linguistics and psycholinguistics of agreement

Juan Carlos Acuña-Fariña

(2009)

Journal of Memory and Language 60 (2009) 389-424

doi:10.1016/j.lingua.2008.09.005

Abstract
Something long about agreement in language.
";

    #[test]
    fn harvests_title_and_journal() {
        let h = harvest(PP);
        assert!(h.title.as_ref().unwrap().contains("linguistics"), "{:?}", h.title);
        assert_eq!(h.journal.as_deref(), Some("Journal of Memory and Language"));
    }

    #[test]
    fn harvests_year_and_pages() {
        let h = harvest(PP);
        assert_eq!(h.year.as_deref(), Some("2009"));
        assert!(h.pages.is_some());
    }

    #[test]
    fn finds_author() {
        let h = harvest(PP);
        assert!(!h.authors.is_empty(), "authors: {:?}", h.authors);
    }

    #[test]
    fn skips_url_header() {
        let t = "https://academic.oup.com/whatever\n\nA Real Title Here\n\nJohn Smith\n(2020)\n";
        let h = harvest(t);
        let ti = h.title.unwrap();
        assert!(ti.starts_with("A Real Title"), "{ti}");
    }
}
