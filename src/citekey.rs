//! Citekey generation following the house convention observed in biblio.bib:
//! `SurnameYear` (e.g. AcuñaFaria2009), with a letter suffix when taken
//! (Baldi2010a, ArcheFabregasMarin2019b).
//!
//! Unicode is preserved (`AcuñaFaria2009`) because the reference file uses it,
//! but characters that break BibTeX keys are stripped.

use std::collections::HashSet;

const MAX_SURNAME_CHARS: usize = 28;

/// Take the first surname out of a BibLaTeX name list ("A and B and C").
pub fn first_surname(names: &str) -> Option<String> {
    let first = names.split(" and ").next()?.trim();
    if first.is_empty() {
        return None;
    }
    // Reject non-name values that leaked into the author field.
    let low = first.to_lowercase();
    if low.starts_with("isbn") || low == "edited by" {
        return None;
    }
    if first.chars().all(|c| c.is_ascii_digit() || c == ' ' || c == '-') {
        return None;
    }
    // "Acuña-Fariña, Juan Carlos" -> "Acuña-Fariña"
    if let Some((surname, _)) = first.split_once(',') {
        let s = surname.trim();
        return if s.is_empty() { None } else { Some(s.to_string()) };
    }
    // "John Miles Foley" -> "Foley"
    let words: Vec<&str> = first.split_whitespace().collect();
    words.last().filter(|w| w.chars().any(|c| c.is_alphabetic())).map(|s| s.to_string())
}

fn sanitize(s: &str) -> String {
    let t: String = s
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '\'' || *c == '_')
        .filter(|&c| {
            // keep letters from any script, drop combining noise
            !c.is_control()
        })
        .take(MAX_SURNAME_CHARS)
        .collect();
    // Strip leading/trailing separators so "Andreas Markantonatos - ----"
    // cannot yield "----".
    t.trim_matches(|c: char| c == '-' || c == '_' || c == '\'').to_string()
}

/// A fallback stem for the key when no author is known. Pure numbers (an ISBN,
/// a download id) make useless keys, so pick the longest alphabetic token from
/// the filename instead.
fn fallback_token(fallback: &str) -> String {
    let cleaned: String = fallback
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect();
    let best = cleaned
        .split_whitespace()
        .filter(|t| t.chars().filter(|c| c.is_alphabetic()).count() >= 3)
        .filter(|t| !t.chars().all(|c| c.is_ascii_digit()))
        .max_by_key(|t| t.chars().count());
    match best {
        Some(t) => sanitize(t),
        // Everything was numeric: keep the digits but prefix them.
        None => format!("N{}", sanitize(&cleaned.split_whitespace().next().unwrap_or("x"))),
    }
}

/// Build the base key (no disambiguation yet).
pub fn base_key(authors: Option<&str>, date: Option<&str>, fallback: &str) -> String {
    let year = date
        .and_then(|d| {
            let digits: String = d.chars().filter(|c| c.is_ascii_digit()).take(4).collect();
            if digits.len() == 4 { Some(digits) } else { None }
        })
        .unwrap_or_default();

    let surname = authors.and_then(first_surname).map(|s| sanitize(&s)).filter(|s| !s.is_empty());
    match (surname, year.is_empty()) {
        (Some(s), false) => format!("{s}{year}"),
        (Some(s), true) => s,
        (None, false) => format!("{}{}", fallback_token(fallback), year),
        (None, true) => fallback_token(fallback),
    }
}

/// Append `a`, `b`, ... until unique. `existing` is the set of taken keys.
pub fn disambiguate(base: &str, existing: &HashSet<String>) -> String {
    if base.is_empty() {
        return disambiguate("Untitled", existing);
    }
    if !existing.contains(base) {
        return base.to_string();
    }
    for c in 'a'..='z' {
        let cand = format!("{base}{c}");
        if !existing.contains(&cand) {
            return cand;
        }
    }
    // Fall back to numeric suffixes.
    for n in 1..1000 {
        let cand = format!("{base}-{n}");
        if !existing.contains(&cand) {
            return cand;
        }
    }
    format!("{base}-dup")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surname_from_comma_form() {
        assert_eq!(first_surname("Acuña-Fariña, Juan Carlos"), Some("Acuña-Fariña".into()));
    }

    #[test]
    fn surname_from_natural_form() {
        assert_eq!(first_surname("John Miles Foley"), Some("Foley".into()));
    }

    #[test]
    fn surname_multi_author() {
        assert_eq!(first_surname("Bamman, David and Gregory Crane"), Some("Bamman".into()));
    }

    #[test]
    fn base_key_comma() {
        assert_eq!(base_key(Some("Acuña-Fariña, Juan Carlos"), Some("2009-03"), "x"), "Acuña-Fariña2009");
    }

    #[test]
    fn sanitize_apostrophe() {
        assert_eq!(base_key(Some("O'Brien"), Some("1999"), "x"), "O'Brien1999");
    }

    #[test]
    fn disambiguate_suffix() {
        let mut taken = HashSet::new();
        taken.insert("Baldi2010".to_string());
        assert_eq!(disambiguate("Baldi2010", &taken), "Baldi2010a");
        taken.insert("Baldi2010a".to_string());
        assert_eq!(disambiguate("Baldi2010", &taken), "Baldi2010b");
    }

    #[test]
    fn empty_authors_uses_fallback() {
        assert_eq!(base_key(None, Some("1999"), "1988_Adcock"), "Adcock1999");
    }

    #[test]
    fn numeric_fallback_is_avoided() {
        // A bare ISBN must not become the citekey stem.
        let k = base_key(None, Some("2025"), "9780472222155");
        assert!(!k.starts_with("9780"), "key was {k}");
    }
}
