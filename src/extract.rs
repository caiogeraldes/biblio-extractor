//! Legacy text-extraction engine (kept from the first implementation).
//!
//! Uses `pdf-inspector` + `pdfops` for PDFs (including OCR fallback for
//! scanned pages) and `epub-parser` for EPUBs, with a djvulibre conversion
//! path for DJVU. The metadata pipeline in `doc.rs`/`fusion.rs` prefers cheap
//! extraction first; this module is the higher-effort fallback and the bulk
//! text dumper used by `--dump-text`.

use anyhow::{Context, Result};
use epub_parser::Epub;
use pdf_inspector::{PdfType, detect_pdf, process_pdf};
use pdfops::ops::read::{TextArgs, text};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};

pub fn have(cmd: &str) -> bool {
    std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("command -v {cmd} >/dev/null 2>&1"))
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

/// Extract the bulk text of a document, using OCR only when the PDF has no
/// text layer. Returns the text (may be empty when nothing could be read).
pub fn process_file(path: &Path) -> Result<String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_lowercase())
        .unwrap_or_default();

    match ext.as_str() {
        "pdf" => process_pdf_file(path),
        "djvu" => {
            if have("djvutxt") {
                let p = path.to_string_lossy().to_string();
                if let Ok(o) = std::process::Command::new("djvutxt").arg(&p).output() {
                    if o.status.success() {
                        let s = String::from_utf8_lossy(&o.stdout).to_string();
                        if s.trim().chars().count() > 200 {
                            return Ok(s);
                        }
                    }
                }
            }
            let pdf_path = convert_djvu_to_pdf(path)?;
            let result = process_pdf_file(&pdf_path);
            let _ = fs::remove_file(&pdf_path);
            result
        }
        "epub" => process_epub_file(path),
        other => anyhow::bail!("unsupported extension {other}"),
    }
}

fn process_pdf_file(path: &Path) -> Result<String> {
    let info = detect_pdf(path).context("detect_pdf failed")?;

    match info.pdf_type {
        PdfType::TextBased => {
            let result = process_pdf(path).context("text extraction failed")?;
            let t = result.markdown.unwrap_or_default();
            if t.trim().chars().count() > 200 {
                return Ok(t);
            }
            // Text layer exists but is useless; try OCR on the first pages.
            ocr_first_pages(path, 20)
        }
        _ => {
            // Clamp the OCR range to the actual page count.
            let total = info.page_count.max(1) as u64;
            ocr_first_pages(path, total.min(20))
        }
    }
}

fn ocr_first_pages(path: &Path, pages: u64) -> Result<String> {
    let last = pages.max(1);
    let range = if last == 1 {
        "1".to_string()
    } else {
        format!("1-{last}")
    };
    let args = TextArgs {
        input: path.to_path_buf(),
        pages: Some(range),
        max_chars: None,
        from_char: None,
        ocr: true,
        ocr_lang: Some("eng".to_string()),
        password: None,
        raw: false,
    };
    let result = text(args).context("OCR text extraction failed")?;
    extract_text_from_json(&result)
}

fn extract_text_from_json(value: &Value) -> Result<String> {
    let mut all_text = String::new();
    if let Some(pages) = value.get("pages").and_then(|p| p.as_array()) {
        for page in pages {
            if let Some(text) = page.get("text").and_then(|t| t.as_str()) {
                all_text.push_str(text);
                all_text.push('\n');
            }
        }
    } else if let Some(text) = value.get("text").and_then(|t| t.as_str()) {
        all_text = text.to_string();
    }
    Ok(all_text)
}

fn convert_djvu_to_pdf(djvu_path: &Path) -> Result<PathBuf> {
    let pdf_path = djvu_path.with_extension("converted.pdf");
    let status = std::process::Command::new("ddjvu")
        .arg("-format=pdf")
        .arg(djvu_path)
        .arg(&pdf_path)
        .status()
        .context("failed to spawn ddjvu (is djvulibre installed?)")?;

    if !status.success() {
        anyhow::bail!("ddjvu failed with status: {}", status);
    }
    Ok(pdf_path)
}

fn process_epub_file(path: &Path) -> Result<String> {
    let epub = Epub::parse(path).context("failed to parse EPUB")?;
    let mut all_text = String::new();
    for page in &epub.pages {
        all_text.push_str(&page.content);
        all_text.push('\n');
    }
    Ok(all_text)
}
