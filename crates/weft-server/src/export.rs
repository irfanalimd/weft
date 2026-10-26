//! `weft-server export-notes`: writes one user's notes as plain Markdown files with YAML front
//! matter, copies their images and rewrites the links to relative paths (`docs/WALL.md`
//! "Notes export"). Reads the DB read-only and the note logs without repairing them, so it can
//! run next to a live server.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use weft_core::Doc;

use crate::db::{self, Db, Note};
use crate::store::DocStore;

/// What an export wrote.
#[derive(Debug, Default)]
pub struct Summary {
    pub notes: usize,
    pub archived: usize,
    pub images: usize,
}

/// Exports `username`'s notes from `data_dir` into `out` (created if missing; must be empty).
pub fn export_notes(data_dir: &Path, username: &str, out: &Path) -> Result<Summary, String> {
    let db_path = data_dir.join("weft.db");
    if !db_path.exists() {
        return Err(format!("no database at {}", db_path.display()));
    }
    let db = Db::open_read_only(&db_path)?;
    let dberr = |e: db::DbError| format!("reading {}: {e}", db_path.display());
    let user = db
        .user_by_name(username)
        .map_err(dberr)?
        .ok_or_else(|| format!("no such user: {username:?}"))?;
    let notes = db.all_notes(user.id).map_err(dberr)?;
    let files: HashMap<String, String> =
        db.user_files(user.id).map_err(dberr)?.into_iter().collect();

    if out.exists() {
        let mut entries = fs::read_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
        if entries.next().is_some() {
            return Err(format!("{} is not empty", out.display()));
        }
    }
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    fs::create_dir_all(out).map_err(|e| io(out, e))?;

    let logs = data_dir.join("notes");
    let store = DocStore::in_subdir(data_dir, "notes").map_err(|e| io(&logs, e))?;
    let mut summary = Summary::default();
    let mut copied: HashSet<String> = HashSet::new();
    // Lower-cased names already used per directory (case-insensitive filesystems).
    let mut used: HashMap<bool, HashSet<String>> = HashMap::new();

    for note in &notes {
        let text = note_text(&store, &note.id).map_err(|e| io(&store.path(&note.id), e))?;
        let (title, _) = db::title_and_preview(&text);
        let title = if title.is_empty() {
            note.title.clone()
        } else {
            title
        };

        // Copy referenced images (once) and rewrite their links.
        let prefix = if note.archived { "../files/" } else { "files/" };
        let mut body = text.clone();
        for hash in referenced_files(&text) {
            let Some(mime) = files.get(hash) else {
                continue; // not this user's file: leave the link alone
            };
            let name = format!("{hash}.{}", ext(mime));
            if !copied.contains(hash) {
                let src = data_dir.join("files").join(hash);
                let dst_dir = out.join("files");
                fs::create_dir_all(&dst_dir).map_err(|e| io(&dst_dir, e))?;
                if let Err(e) = fs::copy(&src, dst_dir.join(&name)) {
                    eprintln!("warning: {}: {e} (link left as is)", src.display());
                    continue;
                }
                copied.insert(hash.to_string());
            }
            body = body.replace(&format!("/api/files/{hash}"), &format!("{prefix}{name}"));
        }

        let dir = if note.archived {
            out.join("archive")
        } else {
            out.to_path_buf()
        };
        fs::create_dir_all(&dir).map_err(|e| io(&dir, e))?;
        let path = unique_path(
            &dir,
            &slug(&title),
            &note.id,
            used.entry(note.archived).or_default(),
        );
        fs::write(&path, front_matter(note, &title) + &body).map_err(|e| io(&path, e))?;
        summary.notes += 1;
        summary.archived += note.archived as usize;
    }
    summary.images = copied.len();
    Ok(summary)
}

/// The note's current text from its log (empty if it has none). A torn tail is ignored.
fn note_text(store: &DocStore, id: &str) -> std::io::Result<String> {
    if !store.exists(id) {
        return Ok(String::new());
    }
    let mut doc = Doc::new(1);
    for rec in &store.read(id)? {
        let _ = doc.apply_update(rec);
    }
    Ok(doc.text())
}

/// Every distinct `/api/files/<hash>` in the text, image or plain link.
fn referenced_files(text: &str) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for (i, _) in text.match_indices("/api/files/") {
        let rest = &text[i + "/api/files/".len()..];
        if rest.len() >= 64
            && rest.is_char_boundary(64)
            && db::valid_file_id(&rest[..64])
            && !rest[64..].starts_with(|c: char| c.is_ascii_alphanumeric())
            && !out.contains(&&rest[..64])
        {
            out.push(&rest[..64]);
        }
    }
    out
}

fn ext(mime: &str) -> &'static str {
    match mime {
        "image/png" => "png",
        "image/jpeg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "bin",
    }
}

/// Lower-cased title with ASCII letters, digits and `-` only (other runs become one `-`),
/// max 60 chars, or `untitled`.
pub fn slug(title: &str) -> String {
    let mut s = String::new();
    for c in title.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            s.push(c);
        } else if !s.is_empty() && !s.ends_with('-') {
            s.push('-');
        }
    }
    s.truncate(60);
    let s = s.trim_matches('-');
    if s.is_empty() {
        "untitled".into()
    } else {
        s.to_string()
    }
}

/// `<slug>--<first 6 of id>.md`, else `<slug>--<id>.md`, else with a numeric suffix.
fn unique_path(dir: &Path, slug: &str, id: &str, used: &mut HashSet<String>) -> PathBuf {
    let short = &id[..id.len().min(6)];
    let mut candidates = vec![format!("{slug}--{short}.md"), format!("{slug}--{id}.md")];
    candidates.extend((2..).take(1000).map(|n| format!("{slug}--{id}-{n}.md")));
    let name = candidates
        .into_iter()
        .find(|c| used.insert(c.to_ascii_lowercase()))
        .expect("a free name");
    dir.join(name)
}

fn front_matter(note: &Note, title: &str) -> String {
    format!(
        "---\nid: {}\ntitle: {}\ncreated: {}\nupdated: {}\npinned: {}\ncolor: {}\n---\n\n",
        note.id,
        yaml_quote(title),
        iso8601(note.created_at),
        iso8601(note.updated_at),
        note.pinned,
        note.color,
    )
}

/// A YAML double-quoted scalar.
fn yaml_quote(s: &str) -> String {
    let mut q = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => q.push_str("\\\""),
            '\\' => q.push_str("\\\\"),
            '\n' => q.push_str("\\n"),
            '\t' => q.push_str("\\t"),
            c if c.is_control() || c == '\u{2028}' || c == '\u{2029}' || c == '\u{feff}' => {
                q.push_str(&format!("\\u{:04x}", c as u32))
            }
            c => q.push(c),
        }
    }
    q.push('"');
    q
}

/// Unix milliseconds as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso8601(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let (days, sod) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        sod / 3600,
        sod % 3600 / 60,
        sod % 60
    )
}
