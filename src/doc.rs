//! Document readers: PDF, DJVU, EPUB, MOBI/AZW3.
//!
//! Cheapest-first: embedded metadata, then the text layer. OCR is only reached
//! when there is no text at all AND the caller opted in.

use anyhow::{Context, Result};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Default, Clone)]
pub struct DocMeta {
    pub title: Option<String>,
    pub author: Option<String>,
    pub year: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub pages: Option<u32>,
    pub isbn: Option<String>,
    pub producer: Option<String>,
}

#[derive(Debug, Default, Clone)]
pub struct DocText {
    pub text: String,
    pub from_ocr: bool,
    /// Fraction of the sampled pages that yielded text.
    pub coverage: f32,
}

pub fn is_supported(ext: &str) -> bool {
    matches!(
        ext,
        "pdf" | "djvu" | "epub" | "mobi" | "azw3" | "azw" | "fb2" | "odt" | "rtf"
    )
}

/// Run an external tool with a hard timeout, returning its stdout.
///
/// A hung child would otherwise stall the whole scan: these are third-party
/// binaries reading arbitrary user files, and some (notably calibre's
/// ebook-convert) block indefinitely on malformed input.
fn run(cmd: &str, args: &[&str]) -> Result<String> {
    run_timeout(cmd, args, std::time::Duration::from_secs(90))
}

fn run_timeout(cmd: &str, args: &[&str], limit: std::time::Duration) -> Result<String> {
    use std::io::Read;
    let mut child = Command::new(cmd)
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .with_context(|| format!("running {cmd}"))?;

    // Drain stdout on a helper thread so a full pipe buffer cannot deadlock.
    let mut stdout = child.stdout.take().expect("piped stdout");
    let reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = stdout.read_to_end(&mut buf);
        buf
    });

    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Err(_) => break None,
        }
    };
    let out = reader.join().unwrap_or_default();
    if status.map(|s| s.success()).unwrap_or(false) {
        return Ok(String::from_utf8_lossy(&out).to_string());
    }
    // Some tools (pdftotext on encrypted PDFs) exit non-zero with usable output.
    if !out.is_empty() {
        return Ok(String::from_utf8_lossy(&out).to_string());
    }
    anyhow::bail!("{cmd} failed or timed out")
}

fn have(cmd: &str) -> bool {
    Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {cmd} >/dev/null 2>&1"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Read embedded metadata.
pub fn read_meta(path: &Path, ext: &str) -> Result<DocMeta> {
    match ext {
        "pdf" => read_pdf_meta(path),
        "epub" | "mobi" | "azw3" | "azw" => read_ebook_meta(path),
        _ => Ok(DocMeta::default()),
    }
}

fn read_pdf_meta(path: &Path) -> Result<DocMeta> {
    let mut m = DocMeta::default();
    if !have("pdfinfo") {
        return Ok(m);
    }
    let p = path.to_string_lossy().to_string();
    let out = run("pdfinfo", &[&p]).unwrap_or_default();
    for line in out.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match k.trim() {
            "Title" => m.title = Some(v.to_string()),
            "Author" => m.author = Some(v.to_string()),
            "Subject" => m.subject = Some(v.to_string()),
            "Keywords" => m.keywords = Some(v.to_string()),
            "CreationDate" | "ModDate" if m.year.is_none() => {
                // "Tue Oct 10 18:00:28 2017 -03"
                if let Some(y) = v.split_whitespace().find(|t| t.len() == 4 && t.chars().all(|c| c.is_ascii_digit())) {
                    m.year = Some(y.to_string());
                }
            }
            "Pages" => m.pages = v.parse().ok(),
            "Producer" => m.producer = Some(v.to_string()),
            _ => {}
        }
    }
    Ok(m)
}

fn read_ebook_meta(path: &Path) -> Result<DocMeta> {
    let mut m = DocMeta::default();
    if !have("ebook-meta") {
        // fall back to unzip-based OPF reading for epub
        if path.extension().and_then(|e| e.to_str()) == Some("epub") {
            return read_epub_opf(path);
        }
        return Ok(m);
    }
    let p = path.to_string_lossy().to_string();
    let out = run("ebook-meta", &[&p]).unwrap_or_default();
    for line in out.lines() {
        let Some((k, v)) = line.split_once(':') else { continue };
        let key = k.trim();
        let v = v.trim();
        if v.is_empty() {
            continue;
        }
        match key {
            "Title" => m.title = Some(v.to_string()),
            "Author(s)" => {
                // "Euripides [Euripides]" -> "Euripides"
                let a = v.split('[').next().unwrap_or(v).trim();
                m.author = Some(a.to_string());
            }
            "Publisher" => {
                if let Some(cur) = &mut m.producer {
                    let _ = cur;
                }
                m.subject.get_or_insert(v.to_string());
                // keep in keywords slot via dedicated field below
                m.keywords = Some(match m.keywords.take() {
                    Some(k) => format!("{k}; publisher={v}"),
                    None => format!("publisher={v}"),
                });
            }
            "Published" => {
                if let Some(y) = v.get(..4) {
                    if y.chars().all(|c| c.is_ascii_digit()) {
                        m.year = Some(y.to_string());
                    }
                }
            }
            "Identifiers" => {
                for part in v.split(',') {
                    let part = part.trim();
                    if let Some(rest) = part.strip_prefix("isbn:") {
                        m.isbn = Some(rest.trim().to_string());
                    }
                }
                ()
            }
            "Languages" => {
                m.subject.get_or_insert(v.to_string());
            }
            _ => {}
        }
    }
    Ok(m)
}

fn read_epub_opf(path: &Path) -> Result<DocMeta> {
    let mut m = DocMeta::default();
    let out = run("unzip", &["-p", &path.to_string_lossy(), "META-INF/container.xml"]).unwrap_or_default();
    let re_opf = regex::Regex::new(r#"full-path="([^"]+)""#)?;
    let Some(c) = re_opf.captures(&out) else { return Ok(m) };
    let opf_path = c[1].to_string();
    let opf = run("unzip", &["-p", &path.to_string_lossy(), &opf_path]).unwrap_or_default();
    let re_t = regex::Regex::new(r"(?s)<dc:title[^>]*>(.*?)</dc:title>")?;
    let re_c = regex::Regex::new(r"(?s)<dc:creator[^>]*>(.*?)</dc:creator>")?;
    let re_d = regex::Regex::new(r"(?s)<dc:date[^>]*>(.*?)</dc:date>")?;
    if let Some(c) = re_t.captures(&opf) {
        m.title = Some(c[1].trim().to_string());
    }
    if let Some(c) = re_c.captures(&opf) {
        m.author = Some(c[1].trim().to_string());
    }
    if let Some(c) = re_d.captures(&opf) {
        m.year = c[1].trim().get(..4).filter(|y| y.chars().all(|ch| ch.is_ascii_digit())).map(|s| s.to_string());
    }
    Ok(m)
}

/// Extract text: embedded text layer only, unless OCR is explicitly allowed.
pub fn read_text(path: &Path, ext: &str, allow_ocr: bool, max_pages: u32) -> Result<DocText> {
    let mut dt = match ext {
        "pdf" => read_pdf_text(path, max_pages)?,
        "epub" | "mobi" | "azw3" | "azw" => DocText {
            text: if have("ebook-convert") || have("ebook-meta") {
                epub_text(path)?
            } else {
                String::new()
            },
            from_ocr: false,
            coverage: 0.0,
        },
        "djvu" => DocText { text: djvu_text(path, max_pages)?, from_ocr: false, coverage: 0.0 },
        _ => DocText::default(),
    };

    // Only OCR when there is essentially nothing and the caller allowed it.
    if allow_ocr && ext == "pdf" && dt.text.trim().chars().count() < 240 {
        if let Ok(t) = ocr_pdf(path, 2) {
            if t.trim().chars().count() > dt.text.trim().chars().count() {
                dt.text = t;
                dt.from_ocr = true;
            }
        }
    }
    if allow_ocr && ext == "djvu" && dt.text.trim().chars().count() < 240 && have("djvutxt") {
        // djvutxt already tried; nothing else cheap.
    }
    Ok(dt)
}

fn read_pdf_text(path: &Path, max_pages: u32) -> Result<DocText> {
    if !have("pdftotext") {
        return Ok(DocText::default());
    }
    let p = path.to_string_lossy().to_string();
    let pages = max_pages.to_string();
    let out = run("pdftotext", &["-f", "1", "-l", &pages, "-q", &p, "-"]).unwrap_or_default();
    let trimmed = out.trim();
    // Coverage: how many of the sampled pages produced text?
    let page_count = trimmed.split('\u{0c}').count().max(1) as f32;
    let with_text = trimmed
        .split('\u{0c}')
        .filter(|pg| pg.trim().chars().count() > 40)
        .count() as f32;
    Ok(DocText {
        text: out.replace('\u{0c}', "\n\n"),
        from_ocr: false,
        coverage: if page_count > 0.0 { with_text / page_count } else { 0.0 },
    })
}

fn djvu_text(path: &Path, max_pages: u32) -> Result<String> {
    if have("djvutxt") {
        let p = path.to_string_lossy().to_string();
        return Ok(run("djvutxt", &[&p]).unwrap_or_default());
    }
    if have("ddjvu") {
        // djvus produced by OCR often embed a hidden text layer; ddjvu can
        // export it as txt.
        let p = path.to_string_lossy().to_string();
        let _ = max_pages;
        return Ok(run("ddjvu", &["-format=txt", &p, "-"]).unwrap_or_default());
    }
    Ok(String::new())
}

fn epub_text(path: &Path) -> Result<String> {
    let p = path.to_string_lossy().to_string();
    if have("ebook-convert") {
        let tmp = std::env::temp_dir().join(format!(
            "biblio-{}.txt",
            path.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()
        ));
        let t = tmp.to_string_lossy().to_string();
        // ebook-convert can hang indefinitely on malformed books, so run it
        // with a hard timeout and kill the child on expiry. Without this a
        // single bad file stalls the entire scan.
        let ok = std::process::Command::new("ebook-convert")
            .args([&p, &t])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .ok()
            .and_then(|mut child| {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
                loop {
                    match child.try_wait() {
                        Ok(Some(st)) => return Some(st.success()),
                        Ok(None) => {
                            if std::time::Instant::now() >= deadline {
                                let _ = child.kill();
                                let _ = child.wait();
                                return None;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(100));
                        }
                        Err(_) => {
                            let _ = child.kill();
                            return None;
                        }
                    }
                }
            })
            .unwrap_or(false);
        if ok {
            let s = std::fs::read_to_string(&tmp).unwrap_or_default();
            let _ = std::fs::remove_file(&tmp);
            return Ok(s);
        }
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(String::new())
}

fn ocr_pdf(path: &Path, pages: u32) -> Result<String> {
    if !have("pdftoppm") || !have("tesseract") {
        return Ok(String::new());
    }
    let dir = std::env::temp_dir().join(format!("biblio-ocr-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let p = path.to_string_lossy().to_string();
    let last = pages.to_string();
    let prefix = dir.join("pg");
    let prefix_s = prefix.to_string_lossy().to_string();
    let _ = Command::new("pdftoppm")
        .args(["-r", "200", "-png", "-f", "1", "-l", &last, &p, &prefix_s])
        .output();
    let mut text = String::new();
    for entry in std::fs::read_dir(&dir)?.flatten() {
        let img = entry.path();
        let o = Command::new("tesseract").args([img.to_string_lossy().as_ref(), "-", "-l", "eng"]).output();
        if let Ok(o) = o {
            text.push_str(&String::from_utf8_lossy(&o.stdout));
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    Ok(text)
}
