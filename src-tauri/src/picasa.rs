use chrono::{Duration, NaiveDate};
use rusqlite::{params, Connection};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Serialize, Clone, Default)]
pub struct PicasaImportReport {
    pub albums_imported: usize,
    pub album_links_added: usize,
    pub albums_skipped_empty: usize,
    pub favorites_added: usize,
    pub captions_added: usize,
    pub tags_added: usize,
    pub picasa_entries: usize,
}

enum PmpCol {
    Strings(Vec<String>),
    U32s(Vec<u32>),
    F64s(Vec<f64>),
}

fn read_u32_le(buf: &[u8], pos: usize) -> Result<u32, String> {
    let slice = buf
        .get(pos..pos + 4)
        .ok_or_else(|| "Unexpected EOF reading u32".to_string())?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_i32_le(buf: &[u8], pos: usize) -> Result<i32, String> {
    let slice = buf
        .get(pos..pos + 4)
        .ok_or_else(|| "Unexpected EOF reading i32".to_string())?;
    Ok(i32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_f64_le(buf: &[u8], pos: usize) -> Result<f64, String> {
    let slice = buf
        .get(pos..pos + 8)
        .ok_or_else(|| "Unexpected EOF reading f64".to_string())?;
    Ok(f64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn read_pmp(path: &Path) -> Result<PmpCol, String> {
    let bytes = fs::read(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    if bytes.len() < 20 {
        return Err(format!("Invalid PMP header in {}", path.display()));
    }
    let magic = read_u32_le(&bytes, 0)?;
    if magic != 0x3fcc_cccd {
        return Err(format!("Unexpected PMP magic in {}", path.display()));
    }
    let ftype = read_u32_le(&bytes, 4)? & 0xFFFF;
    let count = read_u32_le(&bytes, 16)? as usize;
    let mut pos = 20usize;

    match ftype {
        0 | 6 => {
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                let rel_end = bytes[pos..]
                    .iter()
                    .position(|&b| b == 0)
                    .ok_or_else(|| format!("Unterminated string in {}", path.display()))?;
                let s = String::from_utf8_lossy(&bytes[pos..pos + rel_end]).to_string();
                out.push(s);
                pos += rel_end + 1;
            }
            Ok(PmpCol::Strings(out))
        }
        1 => {
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                out.push(read_u32_le(&bytes, pos)?);
                pos += 4;
            }
            Ok(PmpCol::U32s(out))
        }
        2 => {
            let mut out = Vec::with_capacity(count);
            for _ in 0..count {
                out.push(read_f64_le(&bytes, pos)?);
                pos += 8;
            }
            Ok(PmpCol::F64s(out))
        }
        other => Err(format!("Unsupported PMP field type {other} in {}", path.display())),
    }
}

fn read_pmp_strings(path: &Path) -> Result<Vec<String>, String> {
    match read_pmp(path)? {
        PmpCol::Strings(v) => Ok(v),
        _ => Err(format!("Expected string PMP column in {}", path.display())),
    }
}

fn read_pmp_u32s(path: &Path) -> Result<Vec<u32>, String> {
    match read_pmp(path)? {
        PmpCol::U32s(v) => Ok(v),
        _ => Err(format!("Expected u32 PMP column in {}", path.display())),
    }
}

fn read_pmp_f64s(path: &Path) -> Result<Vec<f64>, String> {
    match read_pmp(path)? {
        PmpCol::F64s(v) => Ok(v),
        _ => Err(format!("Expected f64 PMP column in {}", path.display())),
    }
}

fn read_thumbindex(path: &Path) -> Result<Vec<String>, String> {
    let bytes = fs::read(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    if bytes.len() < 8 {
        return Err("Invalid thumbindex.db header".into());
    }
    let magic = read_u32_le(&bytes, 0)?;
    if magic != 0x4046_6666 {
        return Err("Not a valid Picasa thumbindex.db file".into());
    }
    let count = read_u32_le(&bytes, 4)? as usize;
    let mut pos = 8usize;
    let mut raw_entries: Vec<(String, i32)> = Vec::with_capacity(count);

    for _ in 0..count {
        let rel_end = bytes[pos..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| "Unterminated entry in thumbindex.db".to_string())?;
        let name = String::from_utf8_lossy(&bytes[pos..pos + rel_end]).to_string();
        pos += rel_end + 1;
        if pos + 30 > bytes.len() {
            return Err("Truncated trailer in thumbindex.db".into());
        }
        let parent_idx = read_i32_le(&bytes, pos + 26)?;
        pos += 30;
        raw_entries.push((name, parent_idx));
    }

    let resolved: Vec<String> = raw_entries
        .iter()
        .map(|(name, parent)| {
            if *parent >= 0 && (*parent as usize) < raw_entries.len() {
                format!("{}{}", raw_entries[*parent as usize].0, name)
            } else {
                name.clone()
            }
        })
        .collect();
    Ok(resolved)
}

fn read_wordhash_albums(path: &Path) -> Result<HashMap<String, Vec<u32>>, String> {
    let bytes = fs::read(path).map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    if bytes.len() < 20 {
        return Err("Invalid wordhash.dat header".into());
    }
    let magic = read_u32_le(&bytes, 0)?;
    if magic != 0x3fcc_cccd {
        return Err("Not a valid Picasa wordhash.dat file".into());
    }
    let str_blocks = read_u32_le(&bytes, 8)? as usize;
    let block_size = read_u32_le(&bytes, 12)? as usize;
    let rec_off = 20usize
        .checked_add(str_blocks.saturating_mul(block_size))
        .ok_or_else(|| "wordhash.dat offset overflow".to_string())?;
    if rec_off + 4 > bytes.len() {
        return Err("Truncated wordhash.dat posting table".into());
    }
    let rec_count = read_u32_le(&bytes, rec_off)? as usize;
    let mut pos = rec_off + 4;
    let mut album_docs: HashMap<String, Vec<u32>> = HashMap::new();

    for _ in 0..rec_count {
        if pos + 8 > bytes.len() {
            break;
        }
        let str_off = read_u32_le(&bytes, pos)? as usize;
        let doc_count = read_u32_le(&bytes, pos + 4)? as usize;
        pos += 8;
        let end_docs = pos.saturating_add(doc_count.saturating_mul(4));
        if end_docs > bytes.len() {
            break;
        }
        let abs_str = 20 + str_off;
        if abs_str < rec_off && bytes[abs_str..].starts_with(b"]album:") {
            if let Some(rel_end) = bytes[abs_str..rec_off].iter().position(|&b| b == 0) {
                let token = String::from_utf8_lossy(&bytes[abs_str..abs_str + rel_end]).to_string();
                let mut docs = Vec::with_capacity(doc_count);
                for k in 0..doc_count {
                    docs.push(read_u32_le(&bytes, pos + k * 4)?);
                }
                album_docs.insert(token, docs);
            }
        }
        pos = end_docs;
    }

    Ok(album_docs)
}

fn ole_date_to_ymd(days: f64) -> String {
    if !days.is_finite() || days <= 1.0 {
        return String::new();
    }
    let Some(base) = NaiveDate::from_ymd_opt(1899, 12, 30) else {
        return String::new();
    };
    let d = base + Duration::days(days.floor() as i64);
    d.format("%Y-%m-%d").to_string()
}

fn normalize_path_key(raw: &str) -> String {
    raw.trim().replace('\\', "/").to_ascii_lowercase()
}

fn path_tail(norm_path: &str, segments: usize) -> Option<String> {
    let parts: Vec<&str> = norm_path.split('/').filter(|s| !s.is_empty()).collect();
    if parts.len() < segments {
        return None;
    }
    Some(parts[parts.len() - segments..].join("/"))
}

struct PhotoMatcher {
    exact: HashMap<String, i64>,
    tail3: HashMap<String, Option<i64>>,
    tail2: HashMap<String, Option<i64>>,
}

impl PhotoMatcher {
    fn from_db(conn: &Connection) -> Result<Self, String> {
        let mut stmt = conn
            .prepare("SELECT id, full_path FROM photos")
            .map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))
            .map_err(|e| e.to_string())?;

        let mut exact = HashMap::new();
        let mut tail3: HashMap<String, Option<i64>> = HashMap::new();
        let mut tail2: HashMap<String, Option<i64>> = HashMap::new();

        for row in rows {
            let (id, full_path) = row.map_err(|e| e.to_string())?;
            let norm = normalize_path_key(&full_path);
            exact.insert(norm.clone(), id);

            if let Some(t3) = path_tail(&norm, 3) {
                tail3
                    .entry(t3)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(id));
            }
            if let Some(t2) = path_tail(&norm, 2) {
                tail2
                    .entry(t2)
                    .and_modify(|v| *v = None)
                    .or_insert(Some(id));
            }
        }

        Ok(Self {
            exact,
            tail3,
            tail2,
        })
    }

    fn resolve(&self, picasa_path: &str) -> Option<i64> {
        let norm = normalize_path_key(picasa_path);
        if norm.is_empty() {
            return None;
        }
        if let Some(&id) = self.exact.get(&norm) {
            return Some(id);
        }
        if let Some(t3) = path_tail(&norm, 3) {
            if let Some(Some(id)) = self.tail3.get(&t3) {
                return Some(*id);
            }
        }
        if let Some(t2) = path_tail(&norm, 2) {
            if let Some(Some(id)) = self.tail2.get(&t2) {
                return Some(*id);
            }
        }
        None
    }
}

pub fn resolve_db3_dir(chosen: &Path) -> Result<PathBuf, String> {
    if chosen.join("thumbindex.db").is_file() {
        return Ok(chosen.to_path_buf());
    }
    let sub = chosen.join("db3");
    if sub.join("thumbindex.db").is_file() {
        return Ok(sub);
    }
    Err(format!(
        "No Picasa database (thumbindex.db) found in {}",
        chosen.display()
    ))
}

#[derive(Debug, Serialize, Clone)]
pub struct PicasaFolderCandidate {
    pub path: String,
    pub photos: usize,
}

#[derive(Debug, Serialize, Clone, Default)]
pub struct PicasaDiscovery {
    pub picasa_dir: String,
    pub entries: usize,
    pub folders: Vec<PicasaFolderCandidate>,
    pub already_indexed: usize,
    pub unavailable: usize,
}

fn split_segments(p: &str) -> Vec<&str> {
    p.split(['\\', '/']).filter(|s| !s.is_empty()).collect()
}

fn is_date_segment(seg: &str) -> bool {
    seg.len() >= 2
        && seg.starts_with(|c: char| c.is_ascii_digit())
        && seg.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '_')
}

// Library folders are Year/Month trees: strip trailing date segments to get back to the collection root.
fn library_root_of(file_path: &str) -> Option<String> {
    let sep = if file_path.contains('\\') { "\\" } else { "/" };
    let mut segs = split_segments(file_path);
    segs.pop()?;
    while segs.len() > 2 && segs.last().is_some_and(|s| is_date_segment(s)) {
        segs.pop();
    }
    if segs.is_empty() {
        return None;
    }
    let mut out = segs.join(sep);
    if segs.len() == 1 && out.ends_with(':') {
        out.push_str(sep);
    }
    if file_path.starts_with("\\\\") {
        out.insert_str(0, "\\\\");
    } else if file_path.starts_with('/') {
        out.insert(0, '/');
    }
    Some(out)
}

fn is_same_or_under(path: &str, root: &str) -> bool {
    let a = normalize_path_key(path);
    let b = normalize_path_key(root);
    let a = a.trim_end_matches('/');
    let b = b.trim_end_matches('/');
    a == b || a.starts_with(&format!("{b}/"))
}

pub fn discover_folders(chosen_dir: &Path, existing_roots: &[String]) -> Result<PicasaDiscovery, String> {
    let db3_dir = resolve_db3_dir(chosen_dir)?;
    let entries = read_thumbindex(&db3_dir.join("thumbindex.db"))?;

    let mut per_root: HashMap<String, usize> = HashMap::new();
    let mut files = 0usize;
    for entry in &entries {
        if entry.ends_with('\\') || entry.ends_with('/') {
            continue;
        }
        files += 1;
        if let Some(root) = library_root_of(entry) {
            *per_root.entry(root).or_default() += 1;
        }
    }

    let mut report = PicasaDiscovery {
        picasa_dir: db3_dir.to_string_lossy().to_string(),
        entries: files,
        ..Default::default()
    };

    let mut candidates: Vec<PicasaFolderCandidate> = Vec::new();
    for (path, photos) in per_root {
        let overlaps_existing = existing_roots
            .iter()
            .any(|r| is_same_or_under(&path, r) || is_same_or_under(r, &path));
        if overlaps_existing {
            report.already_indexed += photos;
        } else if Path::new(&path).is_dir() {
            candidates.push(PicasaFolderCandidate { path, photos });
        } else {
            report.unavailable += photos;
        }
    }

    candidates.sort_by_key(|c| split_segments(&c.path).len());
    let mut kept: Vec<PicasaFolderCandidate> = Vec::new();
    for c in candidates {
        if let Some(parent) = kept.iter_mut().find(|k| is_same_or_under(&c.path, &k.path)) {
            parent.photos += c.photos;
        } else {
            kept.push(c);
        }
    }
    kept.sort_by(|a, b| b.photos.cmp(&a.photos).then_with(|| a.path.cmp(&b.path)));
    report.folders = kept;
    Ok(report)
}

pub fn import_picasa_db(conn: &mut Connection, chosen_dir: &Path) -> Result<PicasaImportReport, String> {
    let db3_dir = resolve_db3_dir(chosen_dir)?;
    let thumb_entries = read_thumbindex(&db3_dir.join("thumbindex.db"))?;
    let matcher = PhotoMatcher::from_db(conn)?;

    let mut report = PicasaImportReport {
        picasa_entries: thumb_entries.len(),
        ..Default::default()
    };

    let now = chrono::Utc::now().timestamp();
    let tx = conn.transaction().map_err(|e| e.to_string())?;

    // 1. Starred / Favorites (starlist.txt)
    let starlist_path = db3_dir.join("starlist.txt");
    if starlist_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&starlist_path) {
            let mut stmt = tx
                .prepare_cached("UPDATE photos SET is_favorite = 1 WHERE id = ?1 AND is_favorite = 0")
                .map_err(|e| e.to_string())?;
            for line in raw.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if let Some(photo_id) = matcher.resolve(trimmed) {
                    report.favorites_added += stmt.execute(params![photo_id]).unwrap_or(0);
                }
            }
        }
    }

    // 2. Captions (imagedata_caption.pmp)
    let caption_path = db3_dir.join("imagedata_caption.pmp");
    if caption_path.is_file() {
        let captions = read_pmp_strings(&caption_path)?;
        let mut stmt = tx
            .prepare_cached("UPDATE photos SET caption = ?1 WHERE id = ?2 AND caption = ''")
            .map_err(|e| e.to_string())?;
        for (idx, cap) in captions.into_iter().enumerate() {
            let trimmed = cap.trim();
            if trimmed.is_empty() || idx >= thumb_entries.len() {
                continue;
            }
            if let Some(photo_id) = matcher.resolve(&thumb_entries[idx]) {
                report.captions_added += stmt.execute(params![trimmed, photo_id]).unwrap_or(0);
            }
        }
    }

    // 3. Tags (imagedata_tags.pmp)
    let tags_path = db3_dir.join("imagedata_tags.pmp");
    if tags_path.is_file() {
        let tag_rows = read_pmp_strings(&tags_path)?;
        let mut tag_id_cache: HashMap<String, i64> = HashMap::new();
        let mut ins_tag = tx
            .prepare_cached("INSERT OR IGNORE INTO tags (name) VALUES (?1)")
            .map_err(|e| e.to_string())?;
        let mut sel_tag = tx
            .prepare_cached("SELECT id FROM tags WHERE name = ?1")
            .map_err(|e| e.to_string())?;
        let mut ins_pt = tx
            .prepare_cached("INSERT OR IGNORE INTO photo_tags (photo_id, tag_id) VALUES (?1, ?2)")
            .map_err(|e| e.to_string())?;

        for (idx, raw_tags) in tag_rows.into_iter().enumerate() {
            if raw_tags.trim().is_empty() || idx >= thumb_entries.len() {
                continue;
            }
            let Some(photo_id) = matcher.resolve(&thumb_entries[idx]) else {
                continue;
            };
            for tag_part in raw_tags.split(',') {
                let tag_name = tag_part.trim();
                if tag_name.is_empty() {
                    continue;
                }
                let lower = tag_name.to_ascii_lowercase();
                let tag_id = if let Some(&id) = tag_id_cache.get(&lower) {
                    id
                } else {
                    let _ = ins_tag.execute(params![tag_name]);
                    let id: i64 = sel_tag
                        .query_row(params![tag_name], |r| r.get(0))
                        .map_err(|e| e.to_string())?;
                    tag_id_cache.insert(lower, id);
                    id
                };
                report.tags_added += ins_pt.execute(params![photo_id, tag_id]).unwrap_or(0);
            }
        }
    }

    // 4. Virtual Albums (albumdata_*.pmp + wordhash.dat)
    let wordhash_path = db3_dir.join("wordhash.dat");
    let cat_path = db3_dir.join("albumdata_category.pmp");
    let name_path = db3_dir.join("albumdata_name.pmp");
    let tok_path = db3_dir.join("albumdata_token.pmp");
    let fname_path = db3_dir.join("albumdata_filename.pmp");

    if wordhash_path.is_file()
        && cat_path.is_file()
        && name_path.is_file()
        && tok_path.is_file()
        && fname_path.is_file()
    {
        let album_docs = read_wordhash_albums(&wordhash_path)?;
        let cats = read_pmp_u32s(&cat_path)?;
        let names = read_pmp_strings(&name_path)?;
        let tokens = read_pmp_strings(&tok_path)?;
        let fnames = read_pmp_strings(&fname_path)?;
        let dates = db3_dir
            .join("albumdata_date.pmp")
            .is_file()
            .then(|| read_pmp_f64s(&db3_dir.join("albumdata_date.pmp")).ok())
            .flatten()
            .unwrap_or_default();
        let locs = db3_dir
            .join("albumdata_location.pmp")
            .is_file()
            .then(|| read_pmp_strings(&db3_dir.join("albumdata_location.pmp")).ok())
            .flatten()
            .unwrap_or_default();
        let descs = db3_dir
            .join("albumdata_description.pmp")
            .is_file()
            .then(|| read_pmp_strings(&db3_dir.join("albumdata_description.pmp")).ok())
            .flatten()
            .unwrap_or_default();

        let mut ins_alb = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO albums (name, album_date, location, description, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )
            .map_err(|e| e.to_string())?;
        let mut sel_alb = tx
            .prepare_cached("SELECT id FROM albums WHERE name = ?1")
            .map_err(|e| e.to_string())?;
        let mut upd_alb = tx
            .prepare_cached(
                "UPDATE albums
                 SET album_date = CASE WHEN album_date = '' THEN ?1 ELSE album_date END,
                     location = CASE WHEN location = '' THEN ?2 ELSE location END,
                     description = CASE WHEN description = '' THEN ?3 ELSE description END
                 WHERE id = ?4",
            )
            .map_err(|e| e.to_string())?;
        let mut ins_ap = tx
            .prepare_cached(
                "INSERT OR IGNORE INTO album_photos (album_id, photo_id, added_at) VALUES (?1, ?2, ?3)",
            )
            .map_err(|e| e.to_string())?;

        for i in 0..cats.len() {
            let tok = tokens.get(i).map(|s| s.as_str()).unwrap_or("");
            let fname = fnames.get(i).map(|s| s.as_str()).unwrap_or("");
            let name = names.get(i).map(|s| s.trim()).unwrap_or("");
            if cats[i] != 0 || !fname.is_empty() || !tok.starts_with("]album:") || name.is_empty() {
                continue;
            }
            let Some(doc_ids) = album_docs.get(tok) else {
                report.albums_skipped_empty += 1;
                continue;
            };
            let mut matched_ids: Vec<i64> = Vec::new();
            let mut seen = HashSet::new();
            for &doc_idx in doc_ids {
                if let Some(p_path) = thumb_entries.get(doc_idx as usize) {
                    if let Some(pid) = matcher.resolve(p_path) {
                        if seen.insert(pid) {
                            matched_ids.push(pid);
                        }
                    }
                }
            }
            if matched_ids.is_empty() {
                report.albums_skipped_empty += 1;
                continue;
            }

            let alb_date = dates.get(i).copied().map(ole_date_to_ymd).unwrap_or_default();
            let alb_loc = locs.get(i).map(|s| s.trim()).unwrap_or("");
            let alb_desc = descs.get(i).map(|s| s.trim()).unwrap_or("");

            let _ = ins_alb.execute(params![name, alb_date, alb_loc, alb_desc, now]);
            let album_id: i64 = sel_alb
                .query_row(params![name], |r| r.get(0))
                .map_err(|e| e.to_string())?;
            let _ = upd_alb.execute(params![alb_date, alb_loc, alb_desc, album_id]);

            let mut added_here = 0usize;
            for pid in matched_ids {
                added_here += ins_ap.execute(params![album_id, pid, now]).unwrap_or(0);
            }
            report.albums_imported += 1;
            report.album_links_added += added_here;
        }
    }

    tx.commit().map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{self, PhotoFilter};

    fn write_pmp_strings(path: &Path, ftype: u32, items: &[&str]) {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x3fcc_cccd_u32.to_le_bytes());
        buf.extend_from_slice(&ftype.to_le_bytes());
        buf.extend_from_slice(&2_u32.to_le_bytes());
        buf.extend_from_slice(&0_u32.to_le_bytes());
        buf.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for s in items {
            buf.extend_from_slice(s.as_bytes());
            buf.push(0);
        }
        fs::write(path, buf).unwrap();
    }

    fn write_pmp_u32s(path: &Path, items: &[u32]) {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x3fcc_cccd_u32.to_le_bytes());
        buf.extend_from_slice(&0x1332_0001_u32.to_le_bytes());
        buf.extend_from_slice(&2_u32.to_le_bytes());
        buf.extend_from_slice(&0_u32.to_le_bytes());
        buf.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for v in items {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        fs::write(path, buf).unwrap();
    }

    fn write_pmp_f64s(path: &Path, items: &[f64]) {
        let mut buf = Vec::new();
        buf.extend_from_slice(&0x3fcc_cccd_u32.to_le_bytes());
        buf.extend_from_slice(&0x1332_0002_u32.to_le_bytes());
        buf.extend_from_slice(&2_u32.to_le_bytes());
        buf.extend_from_slice(&0_u32.to_le_bytes());
        buf.extend_from_slice(&(items.len() as u32).to_le_bytes());
        for v in items {
            buf.extend_from_slice(&v.to_le_bytes());
        }
        fs::write(path, buf).unwrap();
    }

    #[test]
    fn imports_picasa_albums_tags_captions_and_stars_cross_drive() {
        let base = std::env::temp_dir().join("picasang_picasa_import_test");
        let _ = fs::remove_dir_all(&base);
        let db3 = base.join("Picasa2").join("db3");
        fs::create_dir_all(&db3).unwrap();

        // Build synthetic Picauri library with C:\Photos\2020\2020-07\a.jpg and b.jpg
        let lib_db = base.join("library.db");
        let mut conn = db::init_db(&lib_db).unwrap();
        let root_id = db::add_or_get_root(&conn, r"C:\Photos").unwrap();
        conn.execute(
            "INSERT INTO photos (root_id, full_path, folder_rel, filename, mtime, size, taken_at, year, month)
             VALUES (?1, ?2, '2020/2020-07', 'a.jpg', 100, 1000, '2020-07-05 12:00:00', 2020, 7),
                    (?1, ?3, '2020/2020-07', 'b.jpg', 100, 1000, '2020-07-06 12:00:00', 2020, 7)",
            params![root_id, r"C:\Photos\2020\2020-07\a.jpg", r"C:\Photos\2020\2020-07\b.jpg"],
        )
        .unwrap();

        // Synthetic thumbindex.db using old D:\KAMY\Photo\... paths
        let mut ti = Vec::new();
        ti.extend_from_slice(&0x4046_6666_u32.to_le_bytes());
        ti.extend_from_slice(&3_u32.to_le_bytes());
        let ti_entries = [
            (r"D:\KAMY\Photo\2020\2020-07\", -1_i32),
            ("a.jpg", 0_i32),
            ("b.jpg", 0_i32),
        ];
        for (name, parent) in ti_entries {
            ti.extend_from_slice(name.as_bytes());
            ti.push(0);
            ti.extend_from_slice(&[0u8; 26]);
            ti.extend_from_slice(&parent.to_le_bytes());
        }
        fs::write(db3.join("thumbindex.db"), ti).unwrap();

        fs::write(db3.join("starlist.txt"), "D:\\KAMY\\Photo\\2020\\2020-07\\a.jpg\n").unwrap();
        write_pmp_strings(&db3.join("imagedata_caption.pmp"), 0x1332_0000, &["", "Sunset", ""]);
        write_pmp_strings(&db3.join("imagedata_tags.pmp"), 0x1332_0006, &["", "Marc, Ferien", ""]);

        // Virtual album "Best 2020" containing entry 1 (a.jpg) and 2 (b.jpg)
        write_pmp_u32s(&db3.join("albumdata_category.pmp"), &[0, 2]);
        write_pmp_strings(&db3.join("albumdata_name.pmp"), 0x1332_0000, &["Best 2020", "2020-07"]);
        write_pmp_strings(&db3.join("albumdata_token.pmp"), 0x1332_0000, &["]album:abc123", "]album:def456"]);
        write_pmp_strings(&db3.join("albumdata_filename.pmp"), 0x1332_0000, &["", r"D:\KAMY\Photo\2020\2020-07\"]);
        write_pmp_f64s(&db3.join("albumdata_date.pmp"), &[44017.0, 44017.0]); // 2020-07-05
        write_pmp_strings(&db3.join("albumdata_location.pmp"), 0x1332_0000, &["France", ""]);
        write_pmp_strings(&db3.join("albumdata_description.pmp"), 0x1332_0000, &["Summer trip", ""]);

        // Synthetic wordhash.dat: 1 block of 64 bytes for string table
        let mut wh = Vec::new();
        let tok = b"]album:abc123\0";
        wh.extend_from_slice(&0x3fcc_cccd_u32.to_le_bytes());
        wh.extend_from_slice(&3_u32.to_le_bytes());
        wh.extend_from_slice(&1_u32.to_le_bytes()); // str_blocks = 1
        wh.extend_from_slice(&64_u32.to_le_bytes()); // block_size = 64
        wh.extend_from_slice(&1_u32.to_le_bytes());
        wh.extend_from_slice(tok);
        wh.resize(20 + 64, 0);
        wh.extend_from_slice(&1_u32.to_le_bytes()); // rec_count = 1
        wh.extend_from_slice(&0_u32.to_le_bytes()); // str_off = 0
        wh.extend_from_slice(&2_u32.to_le_bytes()); // doc_count = 2
        wh.extend_from_slice(&1_u32.to_le_bytes()); // thumbindex 1
        wh.extend_from_slice(&2_u32.to_le_bytes()); // thumbindex 2
        fs::write(db3.join("wordhash.dat"), wh).unwrap();

        let report = import_picasa_db(&mut conn, &base.join("Picasa2")).unwrap();
        assert_eq!(report.albums_imported, 1);
        assert_eq!(report.album_links_added, 2);
        assert_eq!(report.favorites_added, 1);
        assert_eq!(report.captions_added, 1);
        assert_eq!(report.tags_added, 2);

        let tree = db::get_sidebar_tree(&conn).unwrap();
        assert_eq!(tree.albums.len(), 1);
        assert_eq!(tree.albums[0].name, "Best 2020");
        assert_eq!(tree.albums[0].album_date, "2020-07-05");
        assert_eq!(tree.albums[0].location, "France");
        assert_eq!(tree.albums[0].description, "Summer trip");
        assert_eq!(tree.albums[0].count, 2);

        let photos = db::get_photos(
            &conn,
            &PhotoFilter {
                year: None,
                month: None,
                folder_rel: None,
                search: None,
                favorites_only: None,
                hidden_only: None,
                tag: None,
                album_id: Some(tree.albums[0].id),
                sort_asc: Some(true),
                direct_only: None,
            },
        )
        .unwrap();
        assert_eq!(photos.len(), 2);
        assert!(photos[0].is_favorite);
        assert_eq!(photos[0].caption, "Sunset");
        assert_eq!(photos[0].tags, vec!["Ferien".to_string(), "Marc".to_string()]);

        drop(conn);
        let _ = fs::remove_dir_all(&base);
    }

    fn write_thumbindex(path: &Path, entries: &[(&str, i32)]) {
        let mut ti = Vec::new();
        ti.extend_from_slice(&0x4046_6666_u32.to_le_bytes());
        ti.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (name, parent) in entries {
            ti.extend_from_slice(name.as_bytes());
            ti.push(0);
            ti.extend_from_slice(&[0u8; 26]);
            ti.extend_from_slice(&parent.to_le_bytes());
        }
        fs::write(path, ti).unwrap();
    }

    #[test]
    fn library_root_of_strips_year_month_segments() {
        assert_eq!(library_root_of(r"D:\KAMY\Photo\2020\2020-07\a.jpg").as_deref(), Some(r"D:\KAMY\Photo"));
        assert_eq!(library_root_of(r"D:\Trips\Rome\a.jpg").as_deref(), Some(r"D:\Trips\Rome"));
        assert_eq!(library_root_of(r"D:\2020\a.jpg").as_deref(), Some(r"D:\2020"));
        assert_eq!(library_root_of("/home/u/pics/2021/05/a.jpg").as_deref(), Some("/home/u/pics"));
    }

    #[test]
    fn discover_folders_collapses_existing_dirs_and_skips_known_and_missing() {
        let base = std::env::temp_dir().join("picasang_picasa_discover_test");
        let _ = fs::remove_dir_all(&base);
        let db3 = base.join("Picasa2").join("db3");
        fs::create_dir_all(&db3).unwrap();
        let photo = base.join("Photo");
        let known = base.join("Known");
        fs::create_dir_all(photo.join("2020").join("2020-07")).unwrap();
        fs::create_dir_all(photo.join("2021").join("2021-01")).unwrap();
        fs::create_dir_all(&known).unwrap();

        let sep = std::path::MAIN_SEPARATOR;
        let dir = |p: &Path| format!("{}{sep}", p.display());
        let d1 = dir(&photo.join("2020").join("2020-07"));
        let d2 = dir(&photo.join("2021").join("2021-01"));
        let d3 = dir(&known);
        let d4 = format!("{}{sep}Gone{sep}2019{sep}2019-05{sep}", base.join("NoSuchDrive").display());
        write_thumbindex(
            &db3.join("thumbindex.db"),
            &[(&d1, -1), ("a.jpg", 0), ("b.jpg", 0), (&d2, -1), ("c.jpg", 3), (&d3, -1), ("k.jpg", 5), (&d4, -1), ("g.jpg", 7)],
        );

        let existing = vec![known.to_string_lossy().to_string()];
        let found = discover_folders(&base.join("Picasa2"), &existing).unwrap();

        assert_eq!(found.entries, 5);
        assert_eq!(found.folders.len(), 1);
        assert_eq!(normalize_path_key(&found.folders[0].path), normalize_path_key(&photo.to_string_lossy()));
        assert_eq!(found.folders[0].photos, 3);
        assert_eq!(found.already_indexed, 1);
        assert_eq!(found.unavailable, 1);
    }

    #[test]
    #[ignore]
    fn smoke_real_reference_picasa_db() {
        let ref_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .join("references")
            .join("Picasa2");
        if !ref_dir.is_dir() {
            return;
        }
        let base = std::env::temp_dir().join("picasang_picasa_real_smoke");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let mut conn = db::init_db(&base.join("library.db")).unwrap();
        let rep = import_picasa_db(&mut conn, &ref_dir).unwrap();
        println!(
            "Parsed real Picasa DB: {} thumbindex entries, {} empty/unmatched albums",
            rep.picasa_entries, rep.albums_skipped_empty
        );
        assert!(rep.picasa_entries > 70_000);
        let found = discover_folders(&ref_dir, &[]).unwrap();
        println!(
            "Discovery: {} folders, {} unavailable, first: {:?}",
            found.folders.len(),
            found.unavailable,
            found.folders.first()
        );
        drop(conn);
        let _ = fs::remove_dir_all(&base);
    }
}
