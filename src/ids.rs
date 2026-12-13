//! Identifier discovery and validation: DOI, ISBN, ISSN.
//!
//! Strategy is strictly cheapest-first: identifiers already in the filename,
//! then embedded PDF metadata, then the first pages of the text layer. OCR is
//! never used just to hunt for identifiers.

use once_cell::sync::Lazy;
use regex::Regex;

static DOI_RE: Lazy<Regex> = Lazy::new(|| {
    // Trailing punctuation is trimmed afterwards; keep the permissive class.
    Regex::new(r"10\.\d{4,9}/[-._;()/:a-zA-Z0-9<>]+").unwrap()
});
static ISBN_LABELED: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)ISBN(?:-1[03])?\s*[:\-]?\s*((?:97[89][\d\-\s]{10,17})|(?:[\d]{1,5}[\d\-\s]{8,13}[\dXx]))")
        .unwrap()
});
static ISSN_LABELED: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)ISSN\s*[:\-]?\s*(\d{4}[-\s]?\d{3}[\dXx])").unwrap());

/// Trim junk that a greedy DOI regex may swallow at the end.
fn trim_doi(mut s: &str) -> &str {
    while let Some(c) = s.chars().last() {
        if matches!(c, '.' | ',' | ';' | ':' | ')' | ']' | '}' | '>' | '\'' | '"') {
            // keep balanced parens
            if (c == ')' && s.matches('(').count() > s.matches(')').count() - 1)
                || (c == ']' && s.matches('[').count() > s.matches(']').count() - 1)
            {
                break;
            }
            s = &s[..s.len() - c.len_utf8()];
        } else {
            break;
        }
    }
    s
}

pub fn find_dois(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in DOI_RE.find_iter(text) {
        let d = trim_doi(m.as_str()).to_string();
        // A DOI needs a non-empty suffix.
        if d.len() > 8 && !out.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
            out.push(d);
        }
    }
    out
}

/// ISBN-10 check digit (mod 11) or ISBN-13 (mod 10).
pub fn valid_isbn(raw: &str) -> bool {
    let digits: Vec<char> = raw.chars().filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x').collect();
    match digits.len() {
        10 => {
            let mut sum = 0u32;
            for (i, c) in digits.iter().enumerate() {
                let v = match c {
                    'X' | 'x' => 10,
                    d => d.to_digit(10).unwrap_or(999),
                };
                if v > 10 {
                    return false;
                }
                sum += v * (10 - i as u32);
            }
            sum % 11 == 0
        }
        13 => {
            let mut sum = 0u32;
            for (i, c) in digits.iter().enumerate() {
                let v = match c.to_digit(10) {
                    Some(v) => v,
                    None => return false,
                };
                sum += if i % 2 == 0 { v } else { v * 3 };
            }
            sum % 10 == 0
        }
        _ => false,
    }
}

/// Normalise to a bare 10/13-digit string.
pub fn normalize_isbn(raw: &str) -> String {
    raw.chars()
        .filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x')
        .collect::<String>()
        .to_uppercase()
}

pub fn find_isbns(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for c in ISBN_LABELED.captures_iter(text) {
        let n = normalize_isbn(&c[1]);
        if valid_isbn(&n) && !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

pub fn valid_issn(raw: &str) -> bool {
    let d: Vec<char> = raw.chars().filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x').collect();
    if d.len() != 8 {
        return false;
    }
    let mut sum = 0u32;
    for (i, c) in d.iter().take(7).enumerate() {
        match c.to_digit(10) {
            Some(v) => sum += v * (8 - i as u32),
            None => return false,
        }
    }
    let check = (11 - (sum % 11)) % 11;
    match d[7] {
        'X' | 'x' => check == 10,
        c => c.to_digit(10) == Some(check),
    }
}

pub fn find_issns(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for c in ISSN_LABELED.captures_iter(text) {
        let v = c[1].replace(' ', "");
        if valid_issn(&v) && !out.contains(&v) {
            out.push(v);
        }
    }
    out
}

/// OCR-is-artifact heuristic: what fraction of the text is printable words?
pub fn text_quality(text: &str) -> f32 {
    let total = text.chars().count();
    if total == 0 {
        return 0.0;
    }
    let alpha = text.chars().filter(|c| c.is_alphabetic()).count();
    let nonws = text.chars().filter(|c| !c.is_whitespace()).count().max(1);
    // replacement chars and control chars indicate broken encoding
    let junk = text
        .chars()
        .filter(|c| *c == '\u{FFFD}' || (*c as u32) < 0x20 && *c != '\n' && *c != '\t')
        .count();
    let alpha_ratio = alpha as f32 / nonws as f32;
    let junk_ratio = junk as f32 / total as f32;
    (alpha_ratio - junk_ratio).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doi_basic() {
        let d = find_dois("see https://doi.org/10.1016/j.lingua.2008.09.005.");
        assert_eq!(d[0], "10.1016/j.lingua.2008.09.005");
    }

    #[test]
    fn doi_trailing_paren() {
        let d = find_dois("(doi:10.1093/jos/fft008)");
        assert_eq!(d[0], "10.1093/jos/fft008");
    }

    #[test]
    fn isbn13_valid() {
        assert!(valid_isbn("9780262033848"));
        assert!(!valid_isbn("9780262033849"));
    }

    #[test]
    fn isbn10_valid() {
        assert!(valid_isbn("0262033844"));
        assert!(valid_isbn("0306406152"));
        assert!(!valid_isbn("0756683871"));
    }

    #[test]
    fn isbn_labeled() {
        let v = find_isbns("Print ISBN: 978-0-262-03384-8");
        assert_eq!(v[0], "9780262033848");
    }

    #[test]
    fn issn_valid() {
        assert!(valid_issn("0024-3841"));
    }
}
