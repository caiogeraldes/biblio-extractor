//! Online metadata resolution. Cheapest identifier first:
//! DOI -> Crossref, ISBN -> OpenLibrary. Everything is cached on disk so a
//! re-run costs no network calls. No LLM, no fuzzy model: just JSON fields.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const UA: &str = "biblio-extractor/0.1 (https://codeberg.org/caiogeraldes; mailto:caio.geraldes@usp.br)";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Resolved {
    pub source: String,
    pub entry_type: String,
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub authors: Vec<String>,
    pub editors: Vec<String>,
    pub year: Option<String>,
    pub date: Option<String>,
    pub publisher: Option<String>,
    pub location: Option<String>,
    pub journal: Option<String>,
    pub volume: Option<String>,
    pub number: Option<String>,
    pub pages: Option<String>,
    pub doi: Option<String>,
    pub isbn: Option<String>,
    pub issn: Option<String>,
    pub url: Option<String>,
    pub language: Option<String>,
    pub series: Option<String>,
    pub edition: Option<String>,
    pub raw: Option<serde_json::Value>,
}

pub struct Resolver {
    cache_dir: PathBuf,
    offline: bool,
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .user_agent(UA)
        .build()
        .into()
}

impl Resolver {
    pub fn new(cache_dir: impl AsRef<Path>, offline: bool) -> Result<Self> {
        let cache_dir = cache_dir.as_ref().to_path_buf();
        fs::create_dir_all(&cache_dir)?;
        Ok(Resolver { cache_dir, offline })
    }

    fn cache_path(&self, kind: &str, id: &str) -> PathBuf {
        let safe: String = id
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' })
            .collect();
        self.cache_dir.join(format!("{kind}-{safe}.json"))
    }

    fn get_json(&self, kind: &str, id: &str, url: &str) -> Result<Option<serde_json::Value>> {
        let cp = self.cache_path(kind, id);
        if cp.exists() {
            let s = fs::read_to_string(&cp)?;
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&s) {
                return Ok(if v.is_null() { None } else { Some(v) });
            }
        }
        if self.offline {
            return Ok(None);
        }
        let a = agent();
        let resp = match a.get(url).call() {
            Ok(r) => r,
            Err(e) => {
                // Negative-cache 404s so we don't retry forever; ignore transient errors.
                let msg = format!("{e}");
                if msg.contains("404") {
                    fs::write(&cp, "null")?;
                }
                return Ok(None);
            }
        };
        let body = resp.into_body().read_to_string().context("reading body")?;
        let v: serde_json::Value = serde_json::from_str(&body).context("parsing json")?;
        fs::write(&cp, serde_json::to_string(&v)?)?;
        Ok(Some(v))
    }

    /// Resolve a DOI, preferring `bib_getter` (doi.org content negotiation,
    /// which returns a ready BibTeX record) and falling back to Crossref.
    pub fn resolve_doi_preferred(&self, doi: &str) -> Option<Resolved> {
        if let Some(r) = self.resolve_doi_via_bibgetter(doi) {
            return Some(r);
        }
        self.resolve_doi(doi).ok().flatten()
    }

    /// Resolve an ISBN, preferring `bib_getter` (ottobib) over OpenLibrary.
    pub fn resolve_isbn_preferred(&self, isbn: &str) -> Option<Resolved> {
        if let Some(r) = self.resolve_isbn_via_bibgetter(isbn) {
            return Some(r);
        }
        self.resolve_isbn(isbn).ok().flatten()
    }

    /// doi.org -> BibTeX via `bib_getter`, cached on disk like everything else.
    fn resolve_doi_via_bibgetter(&self, doi: &str) -> Option<Resolved> {
        let cp = self.cache_path("bg-doi", doi);
        if let Some(r) = read_cached(&cp) {
            return r;
        }
        if self.offline {
            return None;
        }
        let out = bib_getter::doi_to_bib_entry(doi).ok().and_then(|e| entry_to_resolved(&e, "bib_getter:doi", Some(doi), None));
        write_cached(&cp, out.as_ref());
        out
    }

    /// ottobib -> BibTeX via `bib_getter`.
    fn resolve_isbn_via_bibgetter(&self, isbn: &str) -> Option<Resolved> {
        let n = norm_isbn(isbn);
        let cp = self.cache_path("bg-isbn", &n);
        if let Some(r) = read_cached(&cp) {
            return r;
        }
        if self.offline {
            return None;
        }
        let out = bib_getter::isbn_to_bib_entry(&n)
            .ok()
            .and_then(|e| entry_to_resolved(&e, "bib_getter:isbn", None, Some(&n)));
        write_cached(&cp, out.as_ref());
        out
    }

    pub fn resolve_doi(&self, doi: &str) -> Result<Option<Resolved>> {
        let url = format!("https://api.crossref.org/works/{}", urlencode(doi));
        let Some(v) = self.get_json("doi", doi, &url)? else {
            return Ok(None);
        };
        let m = &v["message"];
        if m.is_null() {
            return Ok(None);
        }
        let mut r = Resolved { source: "crossref:doi".into(), doi: Some(doi.to_string()), ..Default::default() };

        r.title = m["title"][0].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
        r.subtitle = m["subtitle"][0].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
        r.journal = m["container-title"][0].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
        r.publisher = m["publisher"].as_str().map(|s| s.to_string()).filter(|s| !s.is_empty());
        r.volume = m["volume"].as_str().map(|s| s.to_string());
        r.number = m["issue"].as_str().map(|s| s.to_string());
        r.pages = m["page"].as_str().map(|s| s.to_string());
        r.isbn = m["ISBN"][0].as_str().map(norm_isbn);
        r.issn = m["ISSN"][0].as_str().map(|s| s.to_string());
        r.language = m["language"].as_str().map(map_lang).filter(|s| !s.is_empty());
        r.url = m["URL"].as_str().map(|s| s.to_string());
        r.edition = m["edition-number"].as_str().map(|s| s.to_string());
        r.series = m["container-title"][0]
            .as_str()
            .filter(|_| m["type"].as_str() == Some("book-chapter"))
            .map(|s| s.to_string());

        // date
        let dp = &m["issued"]["date-parts"][0];
        if let Some(parts) = dp.as_array() {
            let y = parts.first().and_then(|x| x.as_i64());
            let mo = parts.get(1).and_then(|x| x.as_i64());
            if let Some(y) = y {
                r.year = Some(format!("{y}"));
                r.date = Some(match mo {
                    Some(mo) if (1..=12).contains(&mo) => format!("{y}-{mo:02}"),
                    _ => format!("{y}"),
                });
            }
        }

        // authors / editors
        if let Some(arr) = m["author"].as_array() {
            for a in arr {
                if let Some(n) = crossref_name(a) {
                    r.authors.push(n);
                }
            }
        }
        if let Some(arr) = m["editor"].as_array() {
            for a in arr {
                if let Some(n) = crossref_name(a) {
                    r.editors.push(n);
                }
            }
        }

        // type mapping
        r.entry_type = match m["type"].as_str().unwrap_or("") {
            "journal-article" => "article",
            "book" => "book",
            "monograph" => "book",
            "edited-book" => "book",
            "book-chapter" => "incollection",
            "proceedings-article" => "inproceedings",
            "proceedings" => "proceedings",
            "dissertation" => "phdthesis",
            "report" => "report",
            "dataset" => "dataset",
            "reference-entry" => "incollection",
            _ => "misc",
        }
        .to_string();
        r.raw = Some(v);
        Ok(Some(r))
    }

    pub fn resolve_isbn(&self, isbn: &str) -> Result<Option<Resolved>> {
        let n = norm_isbn(isbn);
        // OpenLibrary first: clean, free, no key.
        let url = format!("https://openlibrary.org/isbn/{n}.json");
        if let Some(v) = self.get_json("isbn", &n, &url)? {
            if !v.is_null() {
                let mut r = Resolved {
                    source: "openlibrary:isbn".into(),
                    entry_type: "book".into(),
                    isbn: Some(n.clone()),
                    ..Default::default()
                };
                r.title = v["title"].as_str().map(|s| s.to_string());
                r.subtitle = v["subtitle"].as_str().map(|s| s.to_string());
                if let Some(ps) = v["publishers"].as_array() {
                    r.publisher = ps.first().and_then(|p| p.as_str()).map(|s| s.to_string());
                }
                if let Some(pl) = v["publish_places"].as_array() {
                    r.location = pl.first().and_then(|p| p.as_str()).map(|s| s.to_string());
                }
                r.date = v["publish_date"].as_str().map(|s| s.to_string());
                r.year = r.date.as_ref().and_then(|d| find_year(d));
                if r.date.is_some() {
                    r.date = r.year.clone();
                }
                if let Some(s) = v["number_of_pages"].as_i64() {
                    if s > 0 {
                        r.pages = Some(format!("{s}"));
                    }
                }
                if let Some(names) = v["by_statement"].as_str() {
                    // OpenLibrary by_statement can carry junk like
                    // "isbn13 9780470761205" or "edited by X".
                    let cleaned = names
                        .replace(['[', ']'], " ")
                        .split(" and ")
                        .map(|s| s.trim().to_string())
                        .filter(|s| {
                            !s.is_empty()
                                && !s.to_lowercase().starts_with("isbn")
                                && s.chars().any(|c| c.is_alphabetic())
                        })
                        .map(|s| {
                            // Drop "edidit"/"edited by" prefixes that OpenLibrary
                            // puts in by_statement; the role is captured elsewhere.
                            let low = s.to_lowercase();
                            for p in ["edidit ", "recensuit ", "edited by ", "ediderunt "] {
                                if low.starts_with(p) {
                                    return s[p.len()..].trim().to_string();
                                }
                            }
                            s
                        })
                        .collect::<Vec<_>>();
                    r.authors = cleaned;
                }
                r.raw = Some(v);
                if r.title.is_some() {
                    return Ok(Some(r));
                }
            }
        }
        // Fallback: OpenLibrary books API with data jscmd (gives authors+publishers).
        let url2 = format!("https://openlibrary.org/api/books?bibkeys=ISBN:{n}&format=json&jscmd=data");
        if let Some(v) = self.get_json("isbndata", &n, &url2)? {
            let k = format!("ISBN:{n}");
            let b = &v[k];
            if !b.is_null() {
                let mut r = Resolved {
                    source: "openlibrary:isbn-data".into(),
                    entry_type: "book".into(),
                    isbn: Some(n.clone()),
                    ..Default::default()
                };
                r.title = b["title"].as_str().map(|s| s.to_string());
                r.subtitle = b["subtitle"].as_str().map(|s| s.to_string());
                if let Some(a) = b["authors"].as_array() {
                    for x in a {
                        if let Some(nm) = x["name"].as_str() {
                            r.authors.push(flip_name(nm));
                        }
                    }
                }
                if let Some(p) = b["publishers"].as_array() {
                    r.publisher = p.first().and_then(|x| x["name"].as_str()).map(|s| s.to_string());
                }
                if let Some(p) = b["publish_places"].as_array() {
                    r.location = p.first().and_then(|x| x["name"].as_str()).map(|s| s.to_string());
                }
                r.date = b["publish_date"].as_str().map(|s| s.to_string());
                r.year = r.date.as_ref().and_then(|d| find_year(d));
                r.date = r.year.clone();
                if let Some(n) = b["number_of_pages"].as_i64() {
                    r.pages = Some(format!("{n}"));
                }
                r.raw = Some(v);
                if r.title.is_some() {
                    return Ok(Some(r));
                }
            }
        }
        Ok(None)
    }
}

fn crossref_name(a: &serde_json::Value) -> Option<String> {
    if let Some(fam) = a["family"].as_str() {
        let given = a["given"].as_str().unwrap_or("");
        if given.is_empty() {
            Some(fam.to_string())
        } else {
            Some(format!("{fam}, {given}"))
        }
    } else {
        a["name"].as_str().map(|s| s.to_string())
    }
}

// ---------- bib_getter bridge ----------
//
// `bib_getter` returns a ready `biblatex::Entry` whose fields are already
// parsed into persons/dates. Rather than re-parse a string, read the typed
// accessors and map them onto `Resolved`.

/// Read a `biblatex::Entry` into our resolver's shape.
fn entry_to_resolved(
    e: &biblatex::Entry,
    source: &str,
    doi: Option<&str>,
    isbn: Option<&str>,
) -> Option<Resolved> {
    use biblatex::{ChunksExt, PermissiveType};

    let mut r = Resolved {
        source: source.to_string(),
        doi: doi.map(|s| s.to_string()),
        isbn: isbn.map(|s| s.to_string()),
        ..Default::default()
    };
    r.entry_type = match e.entry_type {
        biblatex::EntryType::Article => "article",
        biblatex::EntryType::Book => "book",
        biblatex::EntryType::InProceedings => "inproceedings",
        biblatex::EntryType::InCollection => "incollection",
        biblatex::EntryType::PhdThesis => "phdthesis",
        biblatex::EntryType::MastersThesis => "mastersthesis",
        biblatex::EntryType::Proceedings => "proceedings",
        biblatex::EntryType::Report => "report",
        biblatex::EntryType::Manual => "manual",
        _ => "misc",
    }
    .to_string();

    let chunks_text = |c: Result<biblatex::ChunksRef, _>| -> Option<String> {
        c.ok()
            .map(|ch| ch.format_verbatim())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
    };

    r.title = chunks_text(e.title());
    if let Ok(p) = e.author() {
        r.authors = p.iter().map(person_to_string).filter(|s| !s.is_empty()).collect();
    }
    if let Ok(roles) = e.editors() {
        // editors() yields one (people, role) pair per editorial role.
        r.editors = roles
            .iter()
            .flat_map(|(people, _)| people.iter())
            .map(person_to_string)
            .filter(|s| !s.is_empty())
            .collect();
    }
    if let Ok(d) = e.date() {
        if let PermissiveType::Typed(date) = d {
            use biblatex::DateValue;
            let dt = match date.value {
                DateValue::At(dt) | DateValue::After(dt) | DateValue::Before(dt) => Some(dt),
                DateValue::Between(a, _) => Some(a),
            };
            if let Some(dt) = dt {
                let y = dt.year;
                let mo = dt.month.unwrap_or(0);
                r.year = Some(format!("{y}"));
                r.date = Some(if (1..=12).contains(&mo) {
                    format!("{y}-{mo:02}")
                } else {
                    format!("{y}")
                });
            }
        }
    }
    if let Ok(p) = e.publisher() {
        if let Some(first) = p.first() {
            r.publisher = Some(first.format_verbatim().trim().to_string()).filter(|s| !s.is_empty());
        }
    }
    if let Ok(l) = e.location() {
        r.location = chunks_text(Ok(l));
    }
    if let Ok(j) = e.journal() {
        r.journal = Some(j.format_verbatim().trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Ok(v) = e.volume() {
        if let PermissiveType::Typed(n) = v {
            r.volume = Some(format!("{n}"));
        }
    }
    if let Ok(n) = e.number() {
        r.number = Some(n.format_verbatim().trim().to_string()).filter(|s| !s.is_empty());
    }
    if let Ok(pg) = e.pages() {
        if let PermissiveType::Typed(ranges) = pg {
            if let Some(first) = ranges.first() {
                r.pages = Some(if first.end > first.start + 1 {
                    format!("{}--{}", first.start, first.end - 1)
                } else {
                    format!("{}", first.start)
                });
            }
        }
    }
    if r.doi.is_none() {
        if let Ok(s) = e.doi() {
            r.doi = Some(s.trim().to_string()).filter(|x| !x.is_empty());
        }
    }
    if r.isbn.is_none() {
        if let Ok(ch) = e.isbn() {
            r.isbn = Some(ch.format_verbatim().trim().to_string()).filter(|x| !x.is_empty());
        }
    }
    if let Ok(s) = e.series() {
        r.series = Some(s.format_verbatim().trim().to_string()).filter(|x| !x.is_empty());
    }
    if r.title.is_none() {
        return None;
    }
    Some(r)
}

fn person_to_string(p: &biblatex::Person) -> String {
    if p.name.is_empty() {
        return String::new();
    }
    if p.given_name.is_empty() {
        p.name.clone()
    } else {
        format!("{}, {}", p.name, p.given_name)
    }
}

fn read_cached(p: &Path) -> Option<Option<Resolved>> {
    let s = fs::read_to_string(p).ok()?;
    let v: serde_json::Value = serde_json::from_str(&s).ok()?;
    if v.is_null() {
        return Some(None);
    }
    serde_json::from_value(v).ok().map(Some)
}

fn write_cached(p: &Path, r: Option<&Resolved>) {
    let body = match r {
        Some(r) => serde_json::to_string(r).unwrap_or_else(|_| "null".into()),
        None => "null".to_string(),
    };
    let _ = fs::write(p, body);
}


/// "Jonas Grethlein" -> "Grethlein, Jonas"
fn flip_name(s: &str) -> String {
    if s.contains(',') {
        return s.to_string();
    }
    let parts: Vec<&str> = s.split_whitespace().collect();
    if parts.len() < 2 {
        return s.to_string();
    }
    let (last, rest) = parts.split_last().unwrap();
    format!("{last}, {}", rest.join(" "))
}

fn find_year(s: &str) -> Option<String> {
    static Y: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = Y.get_or_init(|| regex::Regex::new(r"\b(1[5-9]\d\d|20[0-4]\d)\b").unwrap());
    re.find(s).map(|m| m.as_str().to_string())
}

fn norm_isbn(s: &str) -> String {
    s.chars().filter(|c| c.is_ascii_digit() || *c == 'X' || *c == 'x').collect::<String>().to_uppercase()
}

fn map_lang(s: &str) -> String {
    match s.to_ascii_lowercase().as_str() {
        "en" | "eng" => "english",
        "de" | "ger" | "deu" => "german",
        "fr" | "fra" | "fre" => "french",
        "it" | "ita" => "italian",
        "es" | "spa" => "spanish",
        "pt" | "por" => "portuguese",
        "la" | "lat" => "latin",
        "grc" | "el" | "gre" => "greek",
        "ru" | "rus" => "russian",
        _ => "",
    }
    .to_string()
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Search Crossref by bibliographic string; used only when no DOI/ISBN exists.
pub fn crossref_search(year: Option<&str>, title: &str, author: Option<&str>) -> String {
    let mut q = String::from("?rows=3&select=DOI,title,author,issued,container-title,publisher,volume,page,type");
    q.push_str("&query.bibliographic=");
    q.push_str(&urlencode(title));
    if let Some(a) = author {
        q.push_str("&query.author=");
        q.push_str(&urlencode(a));
    }
    if let Some(y) = year {
        q.push_str("&filter=from-pub-date:");
        q.push_str(y);
        q.push_str(",until-pub-date:");
        q.push_str(y);
    }
    q
}

/// Keep the compiler honest about unused helpers in tests.
#[allow(dead_code)]
fn _unused(_: BTreeMap<String, String>) {}
