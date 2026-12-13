//! Persistent state: what has already been indexed, keyed by both path and
//! content fingerprint so renames/moves don't cause reprocessing.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileRecord {
    /// Absolute path as seen at scan time.
    pub path: String,
    /// Path relative to the corpus root (what goes into the `file` field).
    pub rel_path: String,
    pub size: u64,
    pub mtime: i64,
    /// Cheap fingerprint: size + first/last 64 KiB hashed. Avoids reading huge PDFs.
    pub fingerprint: String,
    pub ext: String,
    /// The citekey written into the .bib, if any.
    pub citekey: Option<String>,
    /// Confidence of the generated entry.
    pub confidence: u8,
    /// Whether the entry still needs human review.
    pub needs_review: bool,
    /// Unix timestamp of when we processed it.
    pub processed_at: i64,
    /// Provenance chain (where each field came from).
    pub provenance: Vec<String>,
    /// Identifiers discovered, for auditing.
    pub doi: Option<String>,
    pub isbn: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct State {
    pub dir: PathBuf,
    by_path: BTreeMap<String, FileRecord>,
}

impl State {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref().to_path_buf();
        fs::create_dir_all(&dir)?;
        let mut s = State { dir, by_path: BTreeMap::new() };
        let p = s.file();
        if p.exists() {
            let f = fs::File::open(&p).with_context(|| format!("opening {p:?}"))?;
            for line in BufReader::new(f).lines().map_while(Result::ok) {
                if line.trim().is_empty() {
                    continue;
                }
                match serde_json::from_str::<FileRecord>(&line) {
                    Ok(r) => {
                        s.by_path.insert(r.path.clone(), r);
                    }
                    Err(_) => continue,
                }
            }
        }
        Ok(s)
    }

    pub fn file(&self) -> PathBuf {
        self.dir.join("state.jsonl")
    }

    pub fn len(&self) -> usize {
        self.by_path.len()
    }

    pub fn is_empty(&self) -> bool {
        self.by_path.is_empty()
    }

    /// Is this path already processed with the same content?
    pub fn up_to_date(&self, path: &str, size: u64, mtime: i64) -> bool {
        match self.by_path.get(path) {
            Some(r) => r.size == size && r.mtime == mtime && r.error.is_none(),
            None => false,
        }
    }

    /// Same content seen under a different path (file was moved/renamed)?
    pub fn find_by_fingerprint(&self, fp: &str) -> Option<&FileRecord> {
        self.by_path.values().find(|r| r.fingerprint == fp && r.error.is_none())
    }

    pub fn get(&self, path: &str) -> Option<&FileRecord> {
        self.by_path.get(path)
    }

    pub fn all(&self) -> impl Iterator<Item = &FileRecord> {
        self.by_path.values()
    }

    pub fn record(&mut self, rec: FileRecord) -> Result<()> {
        let p = self.file();
        let mut f = fs::OpenOptions::new().create(true).append(true).open(&p)?;
        writeln!(f, "{}", serde_json::to_string(&rec)?)?;
        self.by_path.insert(rec.path.clone(), rec);
        Ok(())
    }

    /// Compact the append-only log into one record per path.
    pub fn compact(&self) -> Result<()> {
        let p = self.file();
        let tmp = self.dir.join("state.jsonl.tmp");
        {
            let mut f = fs::File::create(&tmp)?;
            for r in self.by_path.values() {
                writeln!(f, "{}", serde_json::to_string(r)?)?;
            }
        }
        fs::rename(&tmp, &p)?;
        Ok(())
    }
}

/// Cheap content fingerprint: hashes size plus head and tail samples.
pub fn fingerprint(path: &Path, size: u64) -> Result<String> {
    use std::io::{Read, Seek, SeekFrom};
    use std::hash::Hasher;
    let mut f = fs::File::open(path)?;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    hasher.write_u64(size);
    const CHUNK: u64 = 64 * 1024;
    let mut buf = vec![0u8; CHUNK as usize];
    let n = f.read(&mut buf)?;
    hasher.write(&buf[..n]);
    if size > CHUNK {
        let start = size.saturating_sub(CHUNK);
        f.seek(SeekFrom::Start(start))?;
        let n = f.read(&mut buf)?;
        hasher.write(&buf[..n]);
    }
    Ok(format!("{:016x}", hasher.finish()))
}

pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("biblio-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn roundtrip_and_up_to_date() {
        let d = tmpdir("state");
        let mut s = State::open(&d).unwrap();
        let rec = FileRecord {
            path: "/x/a.pdf".into(),
            rel_path: "a.pdf".into(),
            size: 10,
            mtime: 5,
            fingerprint: "abc".into(),
            ext: "pdf".into(),
            citekey: Some("A2020".into()),
            confidence: 80,
            needs_review: false,
            processed_at: 1,
            provenance: vec!["title<-text".into()],
            doi: None,
            isbn: None,
            error: None,
        };
        s.record(rec).unwrap();
        assert!(s.up_to_date("/x/a.pdf", 10, 5));
        assert!(!s.up_to_date("/x/a.pdf", 11, 5));

        let s2 = State::open(&d).unwrap();
        assert_eq!(s2.len(), 1);
        assert_eq!(s2.get("/x/a.pdf").unwrap().citekey.as_deref(), Some("A2020"));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn fingerprint_changes_with_content() {
        let d = tmpdir("fp");
        let a = d.join("a.bin");
        let b = d.join("b.bin");
        fs::write(&a, vec![1u8; 1000]).unwrap();
        fs::write(&b, vec![2u8; 1000]).unwrap();
        let fa = fingerprint(&a, 1000).unwrap();
        let fb = fingerprint(&b, 1000).unwrap();
        assert_ne!(fa, fb);
        let _ = fs::remove_dir_all(&d);
    }
}
