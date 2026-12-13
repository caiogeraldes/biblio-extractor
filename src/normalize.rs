//! Value normalisation for fields harvested from messy sources.
//!
//! Everything an automated pipeline pulls out of PDF text, EPUB OPF files or
//! OpenLibrary JSON needs scrubbing before it can sit next to hand-curated
//! entries: HTML entities and inline tags, control characters, "edited by"
//! prefixes, translator notes, and stray punctuation.

use once_cell::sync::Lazy;
use regex::Regex;

static HTML_TAG: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)</?[a-z][a-z0-9]*\s*/?>").unwrap());
static EDITED_BY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)^\s*(?:edited|edited\s+by|eds?\.?|edited\s+by:|by)\s+").unwrap());
static BRACKET_NOTE: Lazy<Regex> = Lazy::new(|| Regex::new(r"\[[^\]]*\]").unwrap());
static MULTI_WS: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s+").unwrap());
/// Trailing dangling separators left by filename splitting: " - ---", " -".
static DANGLE: Lazy<Regex> = Lazy::new(|| Regex::new(r"[\s,\-–—_.]+$").unwrap());
/// A leading dangling separator.
static DANGLE_LEAD: Lazy<Regex> = Lazy::new(|| Regex::new(r"^[\s,\-–—_]+").unwrap());
/// Bare ISBN labels leaking into a name/title.
static ISBN_LABEL: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\bisbn(?:1[03])?\s*:?\s*").unwrap());

/// Decode the handful of HTML entities that actually occur in metadata.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut i = 0usize;
    let bytes_ok = s.is_char_boundary(0);
    debug_assert!(bytes_ok);
    while i < s.len() {
        let Some(rest) = s.get(i..) else { break };
        if !rest.starts_with('&') {
            let ch = rest.chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        // Find the terminating ';' within a short window.
        let semi = rest[1..].find(';').map(|x| x + 1).filter(|&e| e <= 11);
        let Some(e) = semi else {
            out.push('&');
            i += 1;
            continue;
        };
        let ent = &rest[1..e];
        let decoded: Option<String> = match ent.to_ascii_lowercase().as_str() {
            "amp" => Some("&".into()),
            "lt" => Some("<".into()),
            "gt" => Some(">".into()),
            "quot" => Some("\"".into()),
            "apos" => Some("'".into()),
            "nbsp" => Some(" ".into()),
            "ndash" => Some("\u{2013}".into()),
            "mdash" => Some("\u{2014}".into()),
            "hellip" => Some("\u{2026}".into()),
            "rsquo" => Some("\u{2019}".into()),
            "lsquo" => Some("\u{2018}".into()),
            "ldquo" => Some("\u{201c}".into()),
            "rdquo" => Some("\u{201d}".into()),
            "eacute" => Some("\u{e9}".into()),
            "egrave" => Some("\u{e8}".into()),
            "agrave" => Some("\u{e0}".into()),
            "aacute" => Some("\u{e1}".into()),
            "ouml" => Some("\u{f6}".into()),
            "uuml" => Some("\u{fc}".into()),
            "auml" => Some("\u{e4}".into()),
            "szlig" => Some("\u{df}".into()),
            "ccedil" => Some("\u{e7}".into()),
            "iuml" => Some("\u{ef}".into()),
            "euml" => Some("\u{eb}".into()),
            _ => {
                if let Some(num) = ent.strip_prefix('#') {
                    let cp = if let Some(hex) = num.strip_prefix(['x', 'X']) {
                        u32::from_str_radix(hex, 16).ok()
                    } else {
                        num.parse::<u32>().ok()
                    };
                    cp.and_then(char::from_u32).map(|c| c.to_string())
                } else {
                    None
                }
            }
        };
        match decoded {
            Some(text) => {
                out.push_str(&text);
                i += e + 1;
            }
            None => {
                out.push('&');
                i += 1;
            }
        }
    }
    out
}

/// Strip inline markup and control characters, collapse whitespace.
pub fn strip_markup(s: &str) -> String {
    let t = HTML_TAG.replace_all(s, "");
    let t: String = t.chars().filter(|c| !c.is_control() || c.is_whitespace()).collect();
    MULTI_WS.replace_all(&t, " ").trim().to_string()
}

/// A leading "(eds.)- " / "(ed.) " prefix left by a filename join.
static EDS_PREFIX: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)^\s*\((?:eds?|editors?)\.?\)\s*[-–—:]?\s*").unwrap());
/// A trailing " (eds.)" / " eds." note.
static EDS_SUFFIX: Lazy<Regex> = Lazy::new(|| Regex::new(r"(?i)\s*\((?:eds?|editors?)\)\.?\s*$").unwrap());
/// "A - B" debris from splitting a filename on hyphens.
static DASH_JOIN: Lazy<Regex> = Lazy::new(|| Regex::new(r"\s*[-–—]+\s*").unwrap());

/// Clean a title value.
pub fn clean_title(s: &str) -> String {
    let t = decode_entities(s);
    let t = strip_markup(&t);
    let mut t = EDS_PREFIX.replace(&t, "").to_string();
    t = EDS_SUFFIX.replace(&t, "").to_string();
    let mut t = DANGLE_LEAD.replace(&t, "").to_string();
    t = DANGLE.replace(&t, "").to_string();
    // Collapse "title - subtitle" style hyphen debris to a proper separator.
    t = t.replace(" - ", ": ");
    let _ = &DASH_JOIN;
    // Drop a trailing lone period.
    if t.ends_with('.') && !t.ends_with("..") {
        t.pop();
    }
    t.trim().to_string()
}

/// Clean a personal-name list ("A and B and C").
pub fn clean_names(s: &str) -> String {
    let t = decode_entities(s);
    let t = strip_markup(&t);
    // Drop bracketed translator/editor notes.
    let t = BRACKET_NOTE.replace_all(&t, "").to_string();
    let mut t = MULTI_WS.replace_all(&t, " ").trim().to_string();
    // Strip leading "edited by" and normalise the joiner.
    loop {
        let new = EDITED_BY.replace(&t, "").to_string();
        if new == t {
            break;
        }
        t = new;
    }
    // "A, B, C" -> BibLaTeX "and" list when commas clearly separate people.
    t = DANGLE.replace(&t, "").to_string();
    if t.ends_with('.') {
        t.pop();
    }
    t.trim().to_string()
}

/// Clean a publisher name.
pub fn clean_publisher(s: &str) -> String {
    let t = decode_entities(s);
    let t = strip_markup(&t);
    let mut t = DANGLE.replace(&t, "").to_string();
    if t.ends_with('.') {
        t.pop();
    }
    t.trim().to_string()
}

/// Remove a leaked "ISBN 978..." fragment from an author field.
pub fn strip_isbn_label(s: &str) -> String {
    let t = ISBN_LABEL.replace(s, " ").to_string();
    // Remove any bare 10/13 digit run too.
    let re = Regex::new(r"\b(?:97[89]\d{10}|\d{9}[\dXx])\b").unwrap();
    let t = re.replace_all(&t, " ").to_string();
    MULTI_WS.replace_all(&t, " ").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_html_entities() {
        assert_eq!(decode_entities("A &amp; B"), "A & B");
        assert_eq!(decode_entities("&lt;I&gt;X&lt;/I&gt;"), "<I>X</I>");
        assert_eq!(decode_entities("don&#8217;t"), "don’t");
    }

    #[test]
    fn strips_inline_tags() {
        assert_eq!(clean_title("Plato's <i>Republic</i>"), "Plato's Republic");
        assert_eq!(clean_title("Aristotle's &lt;I&gt;Ethics&lt;/I&gt;"), "Aristotle's Ethics");
    }

    #[test]
    fn collapses_control_and_whitespace() {
        let t = clean_title("How Do Flies Walk\r\n            \r\n   Upside Down");
        assert_eq!(t, "How Do Flies Walk Upside Down");
    }

    #[test]
    fn strips_edited_by() {
        assert_eq!(clean_names("edited by Glenn R. Bugh."), "Glenn R. Bugh");
        assert_eq!(clean_names("Edited by Michael Gagarin, David Cohen."), "Michael Gagarin, David Cohen");
    }

    #[test]
    fn strips_translator_notes() {
        assert_eq!(
            clean_names("Fritz Leiber. [Ins Dt. u bertr. von Tony Westermayr]"),
            "Fritz Leiber"
        );
    }

    #[test]
    fn strips_dangling_separators() {
        assert_eq!(clean_names("Andreas Markantonatos - ----"), "Andreas Markantonatos");
        assert_eq!(clean_title("Some Title -"), "Some Title");
    }

    #[test]
    fn strips_trailing_period() {
        assert_eq!(clean_names("Mark C. Baker."), "Mark C. Baker");
        assert_eq!(clean_publisher("Wiley."), "Wiley");
    }

    #[test]
    fn removes_isbn_from_author() {
        assert_eq!(strip_isbn_label("isbn13 9780470761205"), "");
        assert_eq!(strip_isbn_label("Smith, J. isbn 9004099891"), "Smith, J.");
    }
}
