//! User-configured exclusions.
//!
//! Some documents in a library will never be cited — scraper output, unrelated
//! downloads, a folder of error logs. Rather than delete them, they can be
//! listed once and forgotten: both `scan`, the review queue and the service ask
//! this module whether a path is of interest.
//!
//! Patterns are deliberately simple and matched against the path relative to
//! the collection root:
//!
//!   * a plain string  — matched as a substring, so `tmp` excludes `tmp/a.pdf`
//!     and `x/tmp/a.pdf`
//!   * `*.suffix`      — matched as a filename glob, so `*.log` excludes any
//!     `.log` file but not `logger.pdf`
//!   * a trailing `/`  — matched as a directory prefix, so `organizar/bulk/`
//!     excludes that whole subtree
//!
//! Blank lines and lines starting with `#` are ignored, so the file can be
//! commented and kept under version control.

use std::path::Path;

#[derive(Debug, Default, Clone)]
pub struct Ignore {
    patterns: Vec<String>,
}

impl Ignore {
    /// Load from a file of patterns. A missing file simply means "ignore none",
    /// which is the safe default: nothing is silently skipped.
    pub fn from_file(path: &Path) -> Self {
        let Ok(text) = std::fs::read_to_string(path) else {
            return Ignore::default();
        };
        Ignore::from_str(&text)
    }

    pub fn from_str(text: &str) -> Self {
        let patterns = text
            .lines()
            .map(|l| l.trim())
            .filter(|l| !l.is_empty() && !l.starts_with('#'))
            .map(|l| l.replace('\\', "/"))
            .collect();
        Ignore { patterns }
    }

    pub fn is_empty(&self) -> bool {
        self.patterns.is_empty()
    }

    /// Is this path excluded? `rel` should be relative to the collection root.
    pub fn matches(&self, rel: &str) -> bool {
        let rel = rel.replace('\\', "/");
        let rel_l = rel.to_lowercase();
        let name = rel.rsplit('/').next().unwrap_or(&rel).to_lowercase();

        for pat in &self.patterns {
            let p = pat.to_lowercase();

            // "*.ext" -> filename glob
            if let Some(suffix) = p.strip_prefix("*.") {
                if name.ends_with(&format!(".{suffix}")) {
                    return true;
                }
                continue;
            }

            // "dir/" -> that subtree only
            if p.ends_with('/') {
                if rel_l.starts_with(&p) || rel_l.contains(&format!("/{p}")) {
                    return true;
                }
                continue;
            }

            // Anything else: substring of the relative path.
            if rel_l.contains(&p) {
                return true;
            }
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substrings_hit_the_path() {
        let ig = Ignore::from_str("tmp\n");
        assert!(ig.matches("tmp/a.pdf"));
        assert!(ig.matches("linguística/tmp/a.pdf"));
        assert!(!ig.matches("flat/a.pdf"));
    }

    #[test]
    fn glob_suffixes_only_match_that_extension() {
        let ig = Ignore::from_str("*.log\n");
        assert!(ig.matches("logs/x.log"));
        assert!(!ig.matches("logs/logger.pdf"));
    }

    #[test]
    fn directory_prefix_excludes_the_subtree() {
        let ig = Ignore::from_str("organizar/bulk/\n");
        assert!(ig.matches("organizar/bulk/a.pdf"));
        assert!(ig.matches("organizar/bulk/deep/b.pdf"));
        assert!(!ig.matches("organizar/kept.pdf"));
    }

    #[test]
    fn comments_and_blanks_are_ignored() {
        let ig = Ignore::from_str("# scraper output\n\n  tmp  \n");
        assert!(ig.matches("tmp/x.pdf"));
        assert!(!ig.is_empty());
    }

    #[test]
    fn missing_file_ignores_nothing() {
        let ig = Ignore::from_file(Path::new("/nonexistent/ignore.txt"));
        assert!(ig.is_empty());
        assert!(!ig.matches("anything.pdf"));
    }

    #[test]
    fn case_insensitive() {
        let ig = Ignore::from_str("README\n*.PDF\n");
        assert!(ig.matches("docs/readme.txt"));
        assert!(ig.matches("a.PDF"));
    }
}
