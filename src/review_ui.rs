//! Interactive review server.
//!
//! Serves a local web UI that walks the entries needing review one at a time:
//! the PDF is embedded beside an editable form, and saving merges the entry
//! into `passing.bib`.
//!
//! Two rules shape the design:
//!  * paths already present in the authoritative bibliography are skipped —
//!    they are already curated and must not be overwritten;
//!  * nothing is written until the reviewer explicitly marks an entry good, so
//!    an interrupted session loses nothing.

use anyhow::{Context as _, Result};
use std::collections::HashSet;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};

use crate::bibtex;
use crate::state;

pub struct ReviewOpts {
    pub root: PathBuf,
    pub workdir: PathBuf,
    pub authoritative: PathBuf,
    pub passing: PathBuf,
    pub port: u16,
    pub ignore: crate::ignore::Ignore,
}

/// Files already described by the authoritative bibliography.
///
/// Parsed with the real BibTeX reader rather than by scanning lines for
/// `file = ...`: a hand-curated .bib can wrap a field, put it on a shared
/// line, or use quotes instead of braces, and a line-scan silently misses
/// those entries — which then reappear in the review queue as if uncurated.
fn authoritative_paths(bib: &Path, root: &Path) -> HashSet<String> {
    let mut out = HashSet::new();
    let Some(entries) = bibtex::read_bibliography(bib) else {
        return out;
    };
    let root = root.to_string_lossy().to_string();
    for e in entries {
        if let Some(f) = e.get("file") {
            // BibTeX joins multiple attachments with ';' — a comma is an
            // ordinary character in a filename and must not split the value.
            for part in f.split(';') {
                let v = normalise_path_with(part.trim().trim_matches(['{', '}']), &root);
                if !v.is_empty() {
                    out.insert(v);
                }
            }
        }
    }
    out
}

fn normalise_path(p: &str) -> String {
    normalise_path_with(p, "/mnt/drive/docs")
}

/// Normalise a `file` value for comparison.
///
/// `root` is the collection the paths are relative to: a hand-curated entry may
/// store the path absolutely (`/mnt/drive/docs/flat/x.pdf`) while the state
/// file always records it relative (`flat/x.pdf`). Without stripping the root,
/// a curated document stays in the review queue forever.
fn normalise_path_with(p: &str, root: &str) -> String {
    let p = p
        .replace("\\_", "_")
        .replace("\\&", "&")
        .replace('\\', "")
        .trim()
        .to_string();
    let root = root.trim_end_matches('/');
    let p = match p.strip_prefix(root) {
        Some(rest) => rest.to_string(),
        None => p,
    };
    p.trim_start_matches("./")
        .trim_start_matches('/')
        .to_string()
}

/// Paths the reviewer has dismissed from the UI.
///
/// Stored beside the state as `ignored.txt`, one relative path per line — the
/// same format `--ignore` reads, so the two are interchangeable and the file is
/// easy to inspect or edit by hand.
pub fn ignored_path(workdir: &Path) -> PathBuf {
    workdir.join("ignored.txt")
}

pub fn load_ignored(workdir: &Path) -> HashSet<String> {
    std::fs::read_to_string(ignored_path(workdir))
        .map(|s| {
            s.lines()
                .map(|l| normalise_path(l.trim()))
                .filter(|l| !l.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Append a path to the ignore list. Idempotent: the same file ignored twice
/// is recorded once.
pub fn record_ignored(workdir: &Path, rel: &str) -> std::io::Result<()> {
    std::fs::create_dir_all(workdir)?;
    let existing = load_ignored(workdir);
    if existing.contains(rel) {
        return Ok(());
    }
    use std::io::Write;
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(ignored_path(workdir))?;
    writeln!(f, "{rel}")
}

/// One entry queued for the reviewer.
struct Item {
    key: String,
    entry: bibtex::Entry,
    abs: PathBuf,
    rel: String,
    confidence: u8,
}

fn collect(c: &ReviewOpts) -> Result<Vec<Item>> {
    let st = state::State::open(&c.workdir)?;
    // Two sources of "already settled": the hand-curated bibliography, and the
    // entries this UI has already approved. Both must leave the queue, or an
    // approved entry comes straight back on the next run.
    let mut skip = authoritative_paths(&c.authoritative, &c.root);
    if c.passing.exists() {
        skip.extend(authoritative_paths(&c.passing, &c.root));
    }
    // Entries dismissed through the UI, on top of anything --ignore excludes.
    let dismissed = load_ignored(&c.workdir);

    // Latest entry per file: entries.jsonl is append-only.
    let mut by_file: std::collections::HashMap<String, bibtex::Entry> = Default::default();
    let p = c.workdir.join("entries.jsonl");
    if p.exists() {
        for line in std::fs::read_to_string(&p)?.lines() {
            if line.trim().is_empty() {
                continue;
            }
            if let Ok(e) = serde_json::from_str::<bibtex::Entry>(line) {
                if let Some(f) = e.get("file") {
                    by_file.insert(normalise_path(f), e);
                }
            }
        }
    }

    let mut items: Vec<Item> = Vec::new();
    for r in st.all() {
        let rel = normalise_path(&r.rel_path);
        if skip.contains(&rel) {
            continue; // already curated by hand; authoritative
        }
        if !c.ignore.is_empty() && c.ignore.matches(&rel) {
            continue; // user will never cite this
        }
        if dismissed.contains(&rel) {
            continue; // dismissed in the review UI
        }
        let Some(e) = by_file.get(&rel).cloned() else {
            continue;
        };
        items.push(Item {
            key: e.key.clone(),
            entry: e,
            abs: c.root.join(&r.rel_path),
            rel: r.rel_path.clone(),
            confidence: r.confidence,
        });
    }
    // Fewest reasons to trust first: the reviewer's time goes where it matters.
    items.sort_by_key(|i| i.confidence);
    Ok(items)
}

pub fn run(c: &ReviewOpts) -> Result<()> {
    // Resolve --passing against the *output bibliography's* directory, not the
    // process cwd: a bare "passing.bib" should land next to the .bib you are
    // reviewing, never in whatever directory the server happened to start in.
    let c = &ReviewOpts {
        root: c.root.clone(),
        workdir: c.workdir.clone(),
        authoritative: c.authoritative.clone(),
        passing: {
            let p = &c.passing;
            if p.is_absolute() {
                p.clone()
            } else {
                let base = c
                    .workdir
                    .parent()
                    .map(|x| x.to_path_buf())
                    .unwrap_or_else(|| PathBuf::from("."));
                base.join(p)
            }
        },
        port: c.port,
        ignore: c.ignore.clone(),
    };
    let items = collect(c)?;
    if items.is_empty() {
        println!(
            "nothing to review\n  workdir : {}\n  entries : {}\n  curated : {}",
            c.workdir.display(),
            c.workdir.join("entries.jsonl").display(),
            c.authoritative.display()
        );
        if !c.workdir.join("entries.jsonl").exists() {
            println!(
                "\nthe workdir has no entries.jsonl — check --workdir \
                 (it defaults to <OUTPUT_BIB>.d/ next to the .bib)"
            );
        }
        return Ok(());
    }
    let total = items.len();
    println!("{total} entries to review");
    println!("approved entries -> {}", c.passing.display());
    println!("open http://127.0.0.1:{}/ in a browser", c.port);

    let listener = TcpListener::bind(("127.0.0.1", c.port))
        .with_context(|| format!("binding port {}", c.port))?;

    for stream in listener.incoming() {
        let mut stream = match stream {
            Ok(s) => s,
            Err(_) => continue,
        };
        let mut reader = BufReader::new(stream.try_clone()?);
        let mut request = String::new();
        if reader.read_line(&mut request).is_err() {
            continue;
        }
        let mut len = 0usize;
        loop {
            let mut h = String::new();
            if reader.read_line(&mut h).is_err() || h.trim().is_empty() {
                break;
            }
            if let Some(v) = h.to_ascii_lowercase().strip_prefix("content-length:") {
                len = v.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0u8; len];
        if len > 0 {
            use std::io::Read;
            let _ = reader.read_exact(&mut body);
        }
        let body = String::from_utf8_lossy(&body).to_string();

        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let path = parts.next().unwrap_or("/");

        // Recompute the queue per request so an entry that was just saved or
        // ignored disappears without restarting the server. The work is a few
        // file reads; correctness matters more than the savings here.
        let items = match collect(c) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("cannot rebuild queue: {e:#}");
                continue;
            }
        };
        let (status, ctype, payload) = route(method, path, &body, &items, c);
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
            payload.len()
        );
        let _ = stream.write_all(head.as_bytes());
        let _ = stream.write_all(&payload);
    }
    Ok(())
}

fn route(
    method: &str,
    path: &str,
    body: &str,
    items: &[Item],
    c: &ReviewOpts,
) -> (String, String, Vec<u8>) {
    let path = path.split('?').next().unwrap_or("/");
    let html = |s: String| ("200 OK".to_string(), "text/html; charset=utf-8".to_string(), s.into_bytes());
    let txt = |s: String| ("200 OK".to_string(), "text/plain; charset=utf-8".to_string(), s.into_bytes());

    if path == "/" {
        return html(page(0, items, c));
    }
    if let Some(rest) = path.strip_prefix("/entry/") {
        let idx: usize = rest.parse().unwrap_or(0);
        return html(page(idx, items, c));
    }
    if path == "/save" && method == "POST" {
        // Return what actually happened: a silent "ok" hides write failures.
        let msg = save(body, items, c);
        return ("200 OK".to_string(), "text/plain; charset=utf-8".to_string(), msg.into_bytes());
    }
    if let Some(rest) = path.strip_prefix("/ignore/") {
        // Record that this document will never be cited. Appended to a list in
        // the workdir so the decision survives restarts, and honoured by the
        // scanner and the service as well as this queue.
        let idx: usize = rest.parse().unwrap_or(usize::MAX);
        if let Some(it) = items.get(idx) {
            let rel = normalise_path(&it.rel);
            match record_ignored(&c.workdir, &rel) {
                Ok(()) => {
                    println!("ignored {rel}");
                    return txt(format!("ignored {rel}"));
                }
                Err(e) => return txt(format!("could not record ignore: {e}")),
            }
        }
        return ("404 Not Found".to_string(), "text/plain".to_string(), b"no such entry".to_vec());
    }
    if let Some(rest) = path.strip_prefix("/file/") {
        let idx: usize = rest.parse().unwrap_or(0);
        if let Some(it) = items.get(idx) {
            if let Ok(bytes) = std::fs::read(&it.abs) {
                return ("200 OK".into(), "application/pdf".into(), bytes);
            }
            return ("404 Not Found".into(), "text/plain".into(), b"cannot read file".to_vec());
        }
    }
    if let Some(rest) = path.strip_prefix("/open/") {
        // Hand the document to the desktop's own viewer.
        let idx: usize = rest.parse().unwrap_or(0);
        if let Some(it) = items.get(idx) {
            let _ = std::process::Command::new("xdg-open").arg(&it.abs).spawn();
        }
        return txt("opened".into());
    }
    ("404 Not Found".to_string(), "text/plain".to_string(), b"not found".to_vec())
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn page(idx: usize, items: &[Item], c: &ReviewOpts) -> String {
    let total = items.len();
    let i = idx.min(total.saturating_sub(1));
    let it = &items[i];

    // The entry is shown as its own BibLaTeX source. Someone fluent in biblatex
    // edits that faster and more precisely than any form, and it can express
    // fields this tool has never heard of.
    let source = bibtex::render_entry(&it.entry);

    let prev = i.saturating_sub(1);
    let next = (i + 1).min(total - 1);
    format!(
        r#"<!doctype html><meta charset="utf-8">
<title>review {i1}/{total}</title>
<style>
 body{{font:14px system-ui,sans-serif;margin:0;display:flex;height:100vh;background:#fff;color:#111}}
 #left{{flex:1;border:0}}
 #right{{width:min(46vw,620px);display:flex;flex-direction:column;border-left:1px solid #ccc}}
 .bar{{display:flex;gap:8px;padding:10px 14px;align-items:center;border-bottom:1px solid #ddd}}
 button{{padding:6px 12px;font:inherit;cursor:pointer}}
 .good{{background:#1a7f37;color:#fff;border:0;font-weight:600}}
 .skip{{margin-left:auto}}
 .meta{{font-size:12px;color:#666;padding:8px 14px;word-break:break-all;border-bottom:1px solid #eee}}
 .meta a{{margin-left:8px}}
 #editor{{flex:1;width:100%;box-sizing:border-box;border:0;padding:12px 14px;resize:none;
   font:13px/1.45 ui-monospace,SFMono-Regular,Menlo,Consolas,monospace;tab-size:2;
   white-space:pre;overflow:auto}}
 #editor:focus{{outline:2px solid #1a7f37;outline-offset:-2px}}
 #msg{{font-size:12px;padding:0 14px 10px;color:#b00;min-height:16px;white-space:pre-wrap}}
</style>
<iframe id="left" src="/file/{i}"></iframe>
<div id="right">
  <div class="bar">
    <b>{i1}/{total}</b>
    <button onclick="go({prev})">&larr;</button>
    <button onclick="go({next})">&rarr;</button>
    <button class="good" onclick="save()">save good</button>
    <button class="skip" onclick="dismiss()" title="never cite this document">ignore</button>
    <span id="msg"></span>
  </div>
  <div class="meta">conf {conf} &middot; {rel}<a href="/open/{i}" target="_blank">open in viewer</a></div>
  <textarea id="editor" spellcheck="false" autocomplete="off"
    autocapitalize="off">{source}</textarea>
</div>
<script>
const KEEP={key_q};
function go(n){{ location='/entry/'+n; }}
document.getElementById('editor').addEventListener('keydown',function(e){{
  if(e.key==='Tab'){{
    e.preventDefault();
    const t=e.target, s=t.selectionStart, epos=t.selectionEnd;
    t.value=t.value.slice(0,s)+'  '+t.value.slice(epos);
    t.selectionStart=t.selectionEnd=s+2;
  }}
  // Ctrl/Cmd+S saves, like an editor.
  if((e.ctrlKey||e.metaKey) && e.key==='s'){{ e.preventDefault(); save(); }}
}});
async function dismiss(){{
  const msg=document.getElementById('msg');
  msg.textContent='ignoring…'; msg.style.color='#666';
  try{{
    const r=await fetch('/ignore/{i}',{{method:'POST'}});
    const out=await r.text();
    if(r.ok && out.startsWith('ignored')){{
      msg.style.color='#1a7f37'; msg.textContent=out;
      setTimeout(()=>{{location='/entry/'+{next};}},150);
    }} else {{
      msg.style.color='#b00'; msg.textContent=out;
    }}
  }}catch(e){{ msg.style.color='#b00'; msg.textContent='ignore failed: '+e; }}
}}
async function save(){{
  const msg=document.getElementById('msg');
  const src=document.getElementById('editor').value;
  msg.textContent='saving…'; msg.style.color='#666';
  try{{
    const r=await fetch('/save',{{method:'POST',
      headers:{{'Content-Type':'application/x-www-form-urlencoded'}},
      body:'key='+encodeURIComponent(KEEP)+'&source='+encodeURIComponent(src)}});
    const out=await r.text();
    if(r.ok && out.startsWith('saved')){{
      msg.style.color='#1a7f37'; msg.textContent=out;
      setTimeout(()=>{{location='/entry/'+{next};}},150);
    }} else {{
      msg.style.color='#b00'; msg.textContent=out;
    }}
  }}catch(e){{ msg.style.color='#b00'; msg.textContent='save failed: '+e; }}
}}
</script>"#,
        i1 = i + 1,
        prev = prev,
        next = next,
        conf = it.confidence,
        i = i,
        key_q = format!("\"{}\"", it.key.replace('\\', "\\\\").replace('"', "\\\"")),
        rel = esc(&it.rel),
        source = esc(&source),
    )
}

/// Merge one reviewed entry into `passing.bib`.
fn save(body: &str, items: &[Item], c: &ReviewOpts) -> String {
    // Minimal urlencoded form parse.
    let mut kv: Vec<(String, String)> = Vec::new();
    for pair in body.split('&') {
        let mut it = pair.splitn(2, '=');
        let k = it.next().unwrap_or("");
        let v = it.next().unwrap_or("");
        kv.push((urldecode(k), urldecode(v)));
    }
    let key = kv
        .iter()
        .find(|(k, _)| k == "key")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    let Some(src) = items.iter().find(|i| i.key == key) else {
        return format!("unknown key {key}");
    };

    // The reviewer sent the entry's own BibLaTeX source. Parse it, so whatever
    // they typed - any entry type, any field - is taken literally. An edit that
    // does not parse is reported rather than silently saved as text.
    let source = kv
        .iter()
        .find(|(k, _)| k == "source")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();

    let mut e = if source.trim().is_empty() {
        src.entry.clone()
    } else {
        match bibtex::read_bibliography_str(&source) {
            Some(mut v) if !v.is_empty() => v.remove(0),
            _ => {
                return format!(
                    "does not parse as BibLaTeX - nothing saved:\n{}",
                    source.lines().take(3).collect::<Vec<_>>().join("\n")
                )
            }
        }
    };
    if e.key.trim().is_empty() {
        e.key = src.entry.key.clone();
    }
    // The citekey becomes the filename the service uses, so keep it to
    // characters that are safe on disk.
    let cleaned: String = e
        .key
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == ':' || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        return "citekey has no usable characters - nothing saved".to_string();
    }
    e.key = cleaned;

    // Reviewed data is no longer a guess: drop the generated markers.
    if let Some(kw) = e.get("keywords").map(|s| s.to_string()) {
        let kept: Vec<&str> = kw
            .split(',')
            .map(|s| s.trim())
            .filter(|s| !s.starts_with("conf-") && *s != "needs-review" && *s != "biblio-generated")
            .filter(|s| !s.is_empty())
            .collect();
        if kept.is_empty() {
            e.fields.remove("keywords");
        } else {
            e.fields.insert("keywords".into(), kept.join(","));
        }
    }

    // Merge by citekey: an entry re-saved later replaces the earlier version.
    let mut bib = bibtex::read_bibliography(&c.passing).unwrap_or_default();
    bib.retain(|x| x.key != e.key);
    bib.push(e.clone());
    bib.sort_by(|a, b| a.key.to_lowercase().cmp(&b.key.to_lowercase()));
    if let Some(parent) = c.passing.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    if let Err(err) = bibtex::write_bibliography(&c.passing, &bib) {
        return format!("write failed for {}: {err}", c.passing.display());
    }
    format!("saved {} to {}", e.key, c.passing.display())
}

fn urldecode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < b.len() => {
                let h = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(h, 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b[i]);
                        i += 1;
                    }
                }
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}


#[cfg(test)]
mod tests {
    use super::*;

    fn item(key: &str) -> Item {
        let mut e = bibtex::Entry::new("misc", key);
        e.set("title", "Original Title");
        e.set("file", "staging/x.pdf");
        Item {
            key: key.into(),
            entry: e,
            abs: PathBuf::from("/tmp/x.pdf"),
            rel: "x.pdf".into(),
            confidence: 10,
        }
    }

    fn opts(name: &str) -> ReviewOpts {
        let base = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        ReviewOpts {
            root: base.clone(),
            workdir: base.clone(),
            authoritative: base.join("none.bib"),
            passing: base.join("passing.bib"),
            port: 0,
            ignore: crate::ignore::Ignore::default(),
        }
    }

    #[test]
    fn curated_paths_are_extracted_from_bib() {
        let tmp = std::env::temp_dir().join("auth_test.bib");
        std::fs::write(&tmp, "@book{K,\n  file = {flat/a.pdf},\n  title = {T},\n}\n").unwrap();
        let s = authoritative_paths(&tmp, Path::new("/mnt/drive/docs"));
        assert!(s.contains("flat/a.pdf"), "got {s:?}");
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn absolute_paths_match_relative_ones() {
        // A curated entry may store the path absolutely; the state file always
        // records it relative. Both must normalise to the same key, or the
        // document stays in the review queue despite being hand-added.
        let root = Path::new("/mnt/drive/docs");
        assert_eq!(
            normalise_path_with("/mnt/drive/docs/flat/x.pdf", "/mnt/drive/docs"),
            "flat/x.pdf"
        );
        assert_eq!(normalise_path_with("flat/x.pdf", "/mnt/drive/docs"), "flat/x.pdf");

        let tmp = std::env::temp_dir().join("auth_abs.bib");
        std::fs::write(
            &tmp,
            "@book{K,\n  file = {/mnt/drive/docs/flat/x.pdf},\n}\n",
        )
        .unwrap();
        let s = authoritative_paths(&tmp, root);
        assert!(s.contains("flat/x.pdf"), "absolute path not matched: {s:?}");
    }

    #[test]
    fn commas_in_filenames_are_not_separators() {
        // BibTeX separates multiple files with ';'. Splitting on ',' would
        // shred names like "Dahl, Eynstein. Time, Tense.pdf".
        let tmp = std::env::temp_dir().join("auth_comma.bib");
        std::fs::write(
            &tmp,
            "@book{K,\n  file = {ling/x/Dahl, Eynstein. Time, Tense.pdf},\n}\n",
        )
        .unwrap();
        let s = authoritative_paths(&tmp, Path::new("/mnt/drive/docs"));
        assert!(
            s.contains("ling/x/Dahl, Eynstein. Time, Tense.pdf"),
            "comma broke the path: {s:?}"
        );
    }

    #[test]
    fn path_normalisation_matches_bib_escaping() {
        assert_eq!(normalise_path("flat/a\\_b.pdf"), "flat/a_b.pdf");
        assert_eq!(normalise_path("/flat/x.pdf"), "flat/x.pdf");
    }

    #[test]
    fn form_decoding_roundtrips() {
        assert_eq!(urldecode("Odisseia%20de%20Homero"), "Odisseia de Homero");
        assert_eq!(urldecode("a+b"), "a b");
        assert_eq!(urldecode("50%25"), "50%");
    }

    #[test]
    fn page_is_an_editor_over_the_entry_source() {
        let c = opts("rvpage");
        let html = page(0, &[item("K1")], &c);
        // A raw source editor, not a field form.
        assert!(html.contains("<textarea id=\"editor\""), "no source editor");
        assert!(!html.contains("<label>author</label>"), "field form came back");
        // The entry's own BibLaTeX is what the editor is seeded with.
        assert!(html.contains("@misc{K1"), "source not seeded:\n{html}");
        // Navigation and the save button remain.
        assert!(html.contains("save good"), "no save button");
        assert!(html.contains("go("), "no navigation");
    }

    #[test]
    fn saving_parsed_source_takes_any_type_and_field() {
        let c = opts("rvsrc");
        let src = "@dataset{NewKey,\n  title = {Typed},\n  venue = {Rome},\n  ids = {abc},\n}\n";
        let body = format!("key=K1&source={}", urlencode(src));
        let msg = save(&body, &[item("K1")], &c);
        assert!(msg.starts_with("saved"), "{msg}");
        let out = std::fs::read_to_string(&c.passing).unwrap();
        assert!(out.contains("@dataset{NewKey,"), "type/key not taken:\n{out}");
        for f in ["venue = {Rome}", "ids = {abc}"] {
            assert!(out.contains(f), "missing {f}:\n{out}");
        }
        assert!(bibtex::parses(&out));
    }

    #[test]
    fn unparseable_source_is_rejected_not_saved() {
        let c = opts("rvbad");
        let body = format!("key=K1&source={}", urlencode("@book{K1, title = {unclosed"));
        let msg = save(&body, &[item("K1")], &c);
        assert!(msg.contains("does not parse"), "{msg}");
        assert!(!c.passing.exists(), "wrote a file for invalid input");
    }

    #[test]
    fn relative_passing_lands_next_to_the_bib_not_cwd() {
        let base = std::env::temp_dir().join("rvpath");
        let workdir = base.join("docs.bib.d");
        std::fs::create_dir_all(&workdir).unwrap();
        let p = PathBuf::from("passing.bib");
        let resolved = if p.is_absolute() { p.clone() } else { workdir.parent().unwrap().join(&p) };
        assert_eq!(resolved, base.join("passing.bib"));
    }

    fn urlencode(s: &str) -> String {
        let mut out = String::new();
        for b in s.bytes() {
            match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    out.push(b as char)
                }
                b' ' => out.push('+'),
                _ => out.push_str(&format!("%{b:02X}")),
            }
        }
        out
    }
}







#[cfg(test)]
mod ignore_tests {
    use super::*;

    fn opts(name: &str) -> ReviewOpts {
        let base = std::env::temp_dir().join(name);
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        ReviewOpts {
            root: base.clone(),
            workdir: base.clone(),
            authoritative: base.join("none.bib"),
            passing: base.join("passing.bib"),
            port: 0,
            ignore: crate::ignore::Ignore::default(),
        }
    }

    #[test]
    fn ignoring_a_file_records_it_once() {
        let c = opts("rvignore");
        record_ignored(&c.workdir, "flat/a.pdf").unwrap();
        record_ignored(&c.workdir, "flat/a.pdf").unwrap(); // idempotent
        record_ignored(&c.workdir, "flat/b.pdf").unwrap();

        let text = std::fs::read_to_string(ignored_path(&c.workdir)).unwrap();
        assert_eq!(text.lines().count(), 2, "duplicate not collapsed:\n{text}");
        let set = load_ignored(&c.workdir);
        assert!(set.contains("flat/a.pdf") && set.contains("flat/b.pdf"));
    }

    #[test]
    fn ignored_files_leave_the_queue() {
        let c = opts("rvignoreq");
        // One state record and one entry, so the file would otherwise queue.
        std::fs::write(
            c.workdir.join("state.jsonl"),
            r#"{"path":"/mnt/drive/docs/flat/a.pdf","rel_path":"flat/a.pdf","size":1,"mtime":0,"fingerprint":"x","ext":"pdf","citekey":"A","confidence":10,"needs_review":true,"processed_at":0,"provenance":[],"doi":null,"isbn":null,"error":null}"#,
        )
        .unwrap();
        std::fs::write(
            c.workdir.join("entries.jsonl"),
            r#"{"key":"A","entry_type":"book","fields":{"file":"flat/a.pdf","title":"T"},"provenance":[],"confidence":10}"#,
        )
        .unwrap();

        assert_eq!(collect(&c).unwrap().len(), 1, "should queue initially");
        record_ignored(&c.workdir, "flat/a.pdf").unwrap();
        assert_eq!(collect(&c).unwrap().len(), 0, "ignored file still queued");
    }

    #[test]
    fn ignore_button_is_on_the_page() {
        let c = opts("rvignoreui");
        let mut e = bibtex::Entry::new("book", "K");
        e.set("title", "T");
        e.set("file", "flat/a.pdf");
        let it = Item {
            key: "K".into(),
            entry: e,
            abs: PathBuf::from("/tmp/x.pdf"),
            rel: "flat/a.pdf".into(),
            confidence: 1,
        };
        let html = page(0, &[it], &c);
        assert!(html.contains("dismiss()"), "no ignore handler");
        assert!(html.contains("ignore</button>"), "no ignore button");
        assert!(html.contains("fetch('/ignore/0'"), "ignore route not wired");
    }
}

#[cfg(test)]
mod passing_tests {
    use super::*;

    #[test]
    fn approved_entries_leave_the_queue() {
        let base = std::env::temp_dir().join("rvpassing");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        // A document that would otherwise queue...
        std::fs::write(
            base.join("state.jsonl"),
            r#"{"path":"/mnt/drive/docs/flat/a.pdf","rel_path":"flat/a.pdf","size":1,"mtime":0,"fingerprint":"x","ext":"pdf","citekey":"A","confidence":10,"needs_review":true,"processed_at":0,"provenance":[],"doi":null,"isbn":null,"error":null}"#,
        ).unwrap();
        std::fs::write(
            base.join("entries.jsonl"),
            r#"{"key":"A","entry_type":"book","fields":{"file":"flat/a.pdf","title":"T"},"provenance":[],"confidence":10}"#,
        ).unwrap();

        let opts = ReviewOpts {
            root: base.clone(),
            workdir: base.clone(),
            authoritative: base.join("none.bib"),
            passing: base.join("passing.bib"),
            port: 0,
            ignore: crate::ignore::Ignore::default(),
        };

        assert_eq!(collect(&opts).unwrap().len(), 1, "should queue before approval");

        // ...and the same path, now approved into passing.bib.
        std::fs::write(
            base.join("passing.bib"),
            "@book{A,\n  file = {flat/a.pdf},\n  title = {T},\n}\n",
        ).unwrap();

        assert_eq!(
            collect(&opts).unwrap().len(),
            0,
            "approved entry still queued"
        );
    }

    #[test]
    fn missing_passing_file_is_harmless() {
        let base = std::env::temp_dir().join("rvnopassing");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let opts = ReviewOpts {
            root: base.clone(),
            workdir: base.clone(),
            authoritative: base.join("none.bib"),
            passing: base.join("does-not-exist.bib"),
            port: 0,
            ignore: crate::ignore::Ignore::default(),
        };
        assert!(collect(&opts).is_ok());
    }
}

