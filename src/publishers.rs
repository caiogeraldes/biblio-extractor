//! Publisher recognition from the text layer.
//!
//! Measured on /mnt/drive/docs: ~54% of documents name a known academic
//! publisher somewhere in the first 12 pages (title page, copyright page,
//! "first published by ..." lines). A curated gazetteer beats any regex
//! heuristic here: publisher imprints are a closed, finite vocabulary.
//!
//! Deliberately non-stochastic: longest-match against a static list, plus a few
//! explicit "published by X" grammatical patterns.

use once_cell::sync::Lazy;
use regex::Regex;

/// Canonical publisher names. Order does not matter; the matcher prefers the
/// longest hit so "Oxford University Press" wins over a bare "Oxford".
///
/// Aliases map onto the canonical spelling used by the reference bibliography.
const GAZETTEER: &[(&str, &[&str])] = &[
    ("Cambridge University Press", &["cambridge university press", "cambridge up", "cup"]),
    ("Oxford University Press", &["oxford university press", "oxford up"]),
    ("Harvard University Press", &["harvard university press"]),
    ("Princeton University Press", &["princeton university press"]),
    ("University of Chicago Press", &["university of chicago press"]),
    ("University of California Press", &["university of california press"]),
    ("University of Texas Press", &["university of texas press"]),
    ("Edinburgh University Press", &["edinburgh university press"]),
    ("Cornell University Press", &["cornell university press"]),
    ("Johns Hopkins University Press", &["johns hopkins university press"]),
    ("University of Toronto Press", &["university of toronto press"]),
    ("John Benjamins Publishing", &["john benjamins", "benjamins publishing", "john benjamins publishing"]),
    ("Walter de Gruyter", &["walter de gruyter", "de gruyter", "gruyter"]),
    ("Brill", &["koninklijke brill", "brill academic", "e. j. brill", "brill"]),
    ("Harrassowitz", &["harrassowitz", "otto harrassowitz"]),
    ("Reichert Verlag", &["reichert verlag", "reichert"]),
    ("B. G. Teubner", &["b. g. teubner", "teubner"]),
    ("Gredos", &["editorial gredos", "gredos"]),
    ("Wiley-Blackwell", &["wiley-blackwell", "wiley blackwell"]),
    ("Blackwell Publishing", &["blackwell publishing", "blackwell publishers", "blackwell"]),
    ("John Wiley & Sons", &["john wiley & sons", "john wiley and sons", "wiley & sons", "wiley"]),
    ("Routledge", &["routledge"]),
    ("Springer", &["springer-verlag", "springer verlag", "springer"]),
    ("Bloomsbury Academic", &["bloomsbury academic", "bloomsbury"]),
    ("Palgrave Macmillan", &["palgrave macmillan", "palgrave"]),
    ("Oxford University Press", &["clarendon press"]),
    ("Linguistic Society of America", &["linguistic society of america"]),
    ("Open Library of Humanities", &["open library of humanities"]),
    ("Elsevier", &["elsevier"]),
    ("Mouton de Gruyter", &["mouton de gruyter", "mouton"]),
    ("Klostermann", &["vittorio klostermann", "klostermann"]),
    ("Winter", &["carl winter", "universitätsverlag winter"]),
    ("Narr Francke Attempto", &["narr francke", "narr verlag"]),
    ("Niemeyer", &["max niemeyer", "niemeyer"]),
    ("Teubner", &["bibliotheca scriptorum"]),
    ("Waxmann", &["waxmann"]),
    ("Peter Lang", &["peter lang"]),
    ("Lit Verlag", &["lit verlag"]),
    ("Indiana University Press", &["indiana university press"]),
    ("Pennsylvania State University Press", &["pennsylvania state university press"]),
    ("Stanford University Press", &["stanford university press"]),
    ("MIT Press", &["mit press"]),
    ("Yale University Press", &["yale university press"]),
    ("Leiden University Press", &["leiden university press"]),
    ("Amsterdam University Press", &["amsterdam university press"]),
];

/// "first published 2005 by Routledge" / "published by Blackwell" / "(c) 2005 X"
static PUBLISHED_BY: Lazy<Regex> = Lazy::new(|| {
    Regex::new(r"(?i)(?:first\s+)?published\s+(?:(?:in\s+)?\d{4}\s+)?by\s+([A-Z][\w&.,'\- ]{3,60})").unwrap()
});
static COPYRIGHT_BY: Lazy<Regex> =
    Lazy::new(|| Regex::new(r"(?i)(?:©|\(c\)|copyright)\s*\d{0,4}\s*,?\s*([A-Z][\w&.,'\- ]{3,50})").unwrap());

pub struct Found {
    pub name: String,
    /// 0..=100, higher for explicit "published by X" phrasing.
    pub score: u8,
}

fn normalize(s: &str) -> String {
    s.to_lowercase()
        .replace(',', " ")
        .replace('.', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Find the most likely publisher in a chunk of text.
///
/// `text` should be the first pages of the document. Returns `None` when
/// nothing recognizable appears.
pub fn find(text: &str) -> Option<Found> {
    if text.trim().is_empty() {
        return None;
    }
    let hay = normalize(text);

    // 1. Explicit grammatical patterns score highest.
    for (re, score) in [(&*PUBLISHED_BY, 90u8), (&*COPYRIGHT_BY, 75u8)] {
        for c in re.captures_iter(text) {
            let cand = c[1].trim();
            let norm = normalize(cand);
            // The captured tail may run on; try to anchor it to a gazetteer
            // entry, otherwise accept it only if it looks like a company.
            if let Some((canon, _)) = match_known(&norm) {
                return Some(Found { name: canon, score });
            }
            if norm.contains("press") || norm.contains("verlag") || norm.contains("university") {
                let clipped = clip_at_noise(cand);
                if clipped.split_whitespace().count() <= 8 && clipped.chars().count() >= 5 {
                    return Some(Found { name: clipped, score: score.saturating_sub(15) });
                }
            }
        }
    }

    // 2. Gazetteer, longest match wins.
    if let Some((canon, len)) = match_known(&hay) {
        // A hit that appears among the first ~4000 chars (title/copyright page)
        // is more trustworthy than one buried in a citation. Slice on a char
        // boundary: UTF-8 text (CJK, private-use glyphs) makes a raw byte
        // index panic mid-codepoint.
        let head: &str = match hay.char_indices().nth(4000) {
            Some((i, _)) => &hay[..i],
            None => &hay[..],
        };
        let score = if head.contains(&normalize(&canon)) { 70 } else { 55 };
        let _ = len;
        return Some(Found { name: canon, score });
    }
    None
}

/// Longest gazetteer entry present in `hay` (already normalized).
fn match_known(hay: &str) -> Option<(String, usize)> {
    let mut best: Option<(String, usize)> = None;
    for (canon, aliases) in GAZETTEER {
        for alias in *aliases {
            if hay.contains(alias) {
                // Require word boundaries so "brill" does not match "brilliant".
                if !boundary_ok(hay, alias) {
                    continue;
                }
                let len = alias.len();
                if best.as_ref().map(|(_, l)| len > *l).unwrap_or(true) {
                    best = Some((canon.to_string(), len));
                }
            }
        }
    }
    best
}

fn boundary_ok(hay: &str, needle: &str) -> bool {
    let mut start = 0usize;
    while let Some(pos) = hay[start..].find(needle) {
        let abs = start + pos;
        let before_ok = abs == 0 || !hay.as_bytes()[abs - 1].is_ascii_alphanumeric();
        let end = abs + needle.len();
        let after_ok = end >= hay.len() || !hay.as_bytes()[end].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Trim a captured phrase at the first noise word.
fn clip_at_noise(s: &str) -> String {
    let lowered = s.to_lowercase();
    for stop in [" and ", " in ", " for ", " the ", " of ", " isbn", " printed", " ltd"] {
        if let Some(i) = lowered.find(stop) {
            return s[..i].trim().trim_end_matches([',', '.', '-']).to_string();
        }
    }
    s.trim().trim_end_matches([',', '.', '-']).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_cup_in_title_page() {
        let t = "THE CAMBRIDGE COMPANION TO HOMER\n\nCambridge University Press";
        let f = find(t).unwrap();
        assert_eq!(f.name, "Cambridge University Press");
        assert!(f.score >= 70);
    }

    #[test]
    fn published_by_wins() {
        let t = "First published 2005 by Routledge\n2 Park Square";
        let f = find(t).unwrap();
        assert_eq!(f.name, "Routledge");
        assert!(f.score >= 85, "score {}", f.score);
    }

    #[test]
    fn longest_match_wins() {
        // Both "Oxford University Press" and "Oxford" could match; prefer the
        // longer canonical name.
        let t = "Oxford University Press, Oxford";
        assert_eq!(find(t).unwrap().name, "Oxford University Press");
    }

    #[test]
    fn brill_does_not_match_brilliant() {
        assert!(find("a brilliant analysis of syntax").is_none());
        assert_eq!(find("published by Brill").unwrap().name, "Brill");
    }

    #[test]
    fn de_gruyter_matches() {
        assert!(find("Walter de Gruyter GmbH, Berlin").is_some());
    }

    #[test]
    fn empty_text_is_none() {
        assert!(find("").is_none());
        assert!(find("   ").is_none());
    }

    #[test]
    fn multibyte_text_does_not_panic() {
        // Regression: slicing at a fixed byte offset panicked inside a
        // multi-byte char. A publisher match past a wall of CJK/private-use
        // glyphs must still be found rather than crashing the scan.
        let pad: String = "\u{f644}漢字".repeat(4000);
        let t = format!("{pad} Published by Routledge");
        assert_eq!(find(&t).unwrap().name, "Routledge");

        // And a hit in the first 4000 *chars* still scores as a head hit.
        let head = format!("{}{}", "\u{f644}漢字".repeat(50), "Cambridge University Press");
        assert!(find(&head).unwrap().score >= 70);
    }

    #[test]
    fn no_publisher_in_random_prose() {
        let t = "This chapter examines how genes, culture, and language coevolve.";
        assert!(find(t).is_none());
    }
}
