use crate::db;
use chrono::{DateTime, Datelike, Local};
use exif::{In, Tag};
use image::imageops::FilterType;
use image::GenericImageView;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashSet, VecDeque};
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::time::{Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Serialize, Clone)]
pub struct ScanProgress {
    pub phase: String,
    pub current: usize,
    pub total: usize,
    pub message: String,
}

struct DiscoveredFile {
    full_path: String,
    folder_rel: String,
    filename: String,
    mtime: i64,
    size: i64,
}

struct ProcessedFile {
    full_path: String,
    folder_rel: String,
    filename: String,
    mtime: i64,
    size: i64,
    taken_at: String,
    year: i32,
    month: i32,
    thumb_bytes: Option<Vec<u8>>,
}

fn is_supported_image(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "jpg" | "jpeg" | "png" | "webp" | "gif"
    )
}

fn read_exif_info(path: &Path) -> (Option<(String, i32, i32)>, u32, Option<Vec<u8>>) {
    let Ok(file) = File::open(path) else {
        return (None, 1, None);
    };
    let mut reader = BufReader::new(file);
    let Ok(exif_data) = exif::Reader::new().read_from_container(&mut reader) else {
        return (None, 1, None);
    };

    let orientation = exif_data
        .get_field(Tag::Orientation, In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .unwrap_or(1);

    let date_field = exif_data
        .get_field(Tag::DateTimeOriginal, In::PRIMARY)
        .or_else(|| exif_data.get_field(Tag::DateTime, In::PRIMARY));

    let parsed_date = date_field.and_then(|f| {
        let s = f.display_value().to_string();
        // EXIF format is typically "YYYY-MM-DD HH:MM:SS" or "YYYY:MM:DD HH:MM:SS"
        let normalized = if s.len() >= 10 {
            let date_part = s[..10].replace(':', "-");
            let rest = &s[10..];
            format!("{}{}", date_part, rest)
        } else {
            s
        };
        let year: i32 = normalized.get(0..4)?.parse().ok()?;
        let month: i32 = normalized.get(5..7)?.parse().ok()?;
        if (1..=12).contains(&month) && year > 1900 {
            Some((normalized, year, month))
        } else {
            None
        }
    });

    let embedded_thumb = (|| -> Option<Vec<u8>> {
        let off = exif_data
            .get_field(Tag::JPEGInterchangeFormat, In::THUMBNAIL)?
            .value
            .get_uint(0)? as usize;
        let len = exif_data
            .get_field(Tag::JPEGInterchangeFormatLength, In::THUMBNAIL)?
            .value
            .get_uint(0)? as usize;
        let buf = exif_data.buf();
        if len > 512 && off.checked_add(len)? <= buf.len() {
            let slice = &buf[off..off + len];
            if slice.starts_with(&[0xFF, 0xD8]) {
                return Some(slice.to_vec());
            }
        }
        None
    })();

    (parsed_date, orientation, embedded_thumb)
}

fn apply_orientation(img: image::DynamicImage, orientation: u32) -> image::DynamicImage {
    match orientation {
        2 => img.fliph(),
        3 => img.rotate180(),
        4 => img.flipv(),
        5 => img.rotate90().fliph(),
        6 => img.rotate90(),
        7 => img.rotate270().fliph(),
        8 => img.rotate270(),
        _ => img,
    }
}

fn encode_jpeg(img: &image::DynamicImage) -> Option<Vec<u8>> {
    let mut buf = std::io::Cursor::new(Vec::new());
    let rgb = img.to_rgb8();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut buf, 82);
    encoder.encode_image(&rgb).ok()?;
    Some(buf.into_inner())
}

fn build_thumbnail_bytes(
    path: &Path,
    orientation: u32,
    embedded_thumb: Option<Vec<u8>>,
) -> Option<Vec<u8>> {
    // Fast path: reuse camera's embedded EXIF JPEG thumbnail when present.
    if let Some(raw) = embedded_thumb {
        if orientation <= 1 || orientation > 8 {
            return Some(raw);
        }
        if let Ok(thumb_img) = image::load_from_memory(&raw) {
            let oriented = apply_orientation(thumb_img, orientation);
            if let Some(encoded) = encode_jpeg(&oriented) {
                return Some(encoded);
            }
        }
    }

    // Fallback: decode full image, resize BEFORE rotating so we don't rotate megapixels.
    let img = image::open(path).ok()?;
    let (w, h) = img.dimensions();
    let small = if w > 360 || h > 360 {
        img.resize(360, 360, FilterType::Triangle)
    } else {
        img
    };
    let oriented = apply_orientation(small, orientation);
    encode_jpeg(&oriented)
}

pub fn scan_root(
    app: &AppHandle,
    db_path: &Path,
    thumbs_dir: &Path,
    root_id: i64,
    root_path: &str,
) -> Result<(), String> {
    scan_root_with_progress(db_path, thumbs_dir, root_id, root_path, &|p| {
        let _ = app.emit("scan-progress", p);
    })
}

const CHUNK_SIZE: usize = 120;

fn load_existing_thumbs(thumbs_dir: &Path) -> HashSet<i64> {
    let mut set = HashSet::new();
    let Ok(entries) = fs::read_dir(thumbs_dir) else {
        return set;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(s) = name.to_str() else { continue };
        if let Some(id_str) = s.strip_suffix(".jpg") {
            if let Ok(id) = id_str.parse::<i64>() {
                set.insert(id);
            }
        }
    }
    set
}

fn process_and_commit_chunk(
    conn: &mut rusqlite::Connection,
    thumbs_dir: &Path,
    root_id: i64,
    chunk: &[DiscoveredFile],
    processed_count: &mut usize,
    total_to_process: usize,
    on_progress: &(dyn Fn(ScanProgress) + Sync + Send),
) -> Result<(), String> {
    if chunk.is_empty() {
        return Ok(());
    }

    let processed: Vec<ProcessedFile> = chunk
        .par_iter()
        .map(|f| {
            let p = PathBuf::from(&f.full_path);
            let (exif_date, orientation, embedded_thumb) = read_exif_info(&p);
            let (taken_at, year, month) = if let Some((dt, y, m)) = exif_date {
                (dt, y, m)
            } else {
                let dt: DateTime<Local> = DateTime::from_timestamp(f.mtime, 0)
                    .map(|u| u.with_timezone(&Local))
                    .unwrap_or_else(Local::now);
                (
                    dt.format("%Y-%m-%d %H:%M:%S").to_string(),
                    dt.year(),
                    dt.month() as i32,
                )
            };

            let thumb_bytes = build_thumbnail_bytes(&p, orientation, embedded_thumb);

            ProcessedFile {
                full_path: f.full_path.clone(),
                folder_rel: f.folder_rel.clone(),
                filename: f.filename.clone(),
                mtime: f.mtime,
                size: f.size,
                taken_at,
                year,
                month,
                thumb_bytes,
            }
        })
        .collect();

    let last_folder = chunk
        .last()
        .map(|f| f.folder_rel.as_str())
        .unwrap_or_default();

    let tx = conn.transaction().map_err(|e| e.to_string())?;
    {
        let mut insert_stmt = tx
            .prepare_cached(
                "INSERT INTO photos (root_id, full_path, folder_rel, filename, mtime, size, taken_at, year, month)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                 ON CONFLICT(full_path) DO UPDATE SET
                    folder_rel = excluded.folder_rel,
                    filename = excluded.filename,
                    mtime = excluded.mtime,
                    size = excluded.size,
                    taken_at = excluded.taken_at,
                    year = excluded.year,
                    month = excluded.month
                 RETURNING id",
            )
            .map_err(|e| e.to_string())?;

        for item in processed {
            let id: i64 = insert_stmt
                .query_row(
                    rusqlite::params![
                        root_id,
                        item.full_path,
                        item.folder_rel,
                        item.filename,
                        item.mtime,
                        item.size,
                        item.taken_at,
                        item.year,
                        item.month
                    ],
                    |r| r.get(0),
                )
                .map_err(|e| e.to_string())?;

            if let Some(bytes) = item.thumb_bytes {
                let thumb_path = thumbs_dir.join(format!("{}.jpg", id));
                let _ = fs::write(thumb_path, bytes);
            }
        }
    }
    tx.commit().map_err(|e| e.to_string())?;

    *processed_count += chunk.len();
    on_progress(ScanProgress {
        phase: "batch".into(),
        current: *processed_count,
        total: total_to_process,
        message: format!("{} Fotos indiziert — {}", *processed_count, last_folder),
    });

    Ok(())
}

pub fn scan_root_with_progress(
    db_path: &Path,
    thumbs_dir: &Path,
    root_id: i64,
    root_path: &str,
    on_progress: &(dyn Fn(ScanProgress) + Sync + Send),
) -> Result<(), String> {
    let _ = fs::create_dir_all(thumbs_dir);

    on_progress(ScanProgress {
        phase: "discovering".into(),
        current: 0,
        total: 0,
        message: format!("Durchsuche {}…", root_path),
    });

    let scan_start = Instant::now();
    let mut conn = db::init_db(db_path).map_err(|e| e.to_string())?;
    let _ = db::set_root_incomplete(&conn, root_id, true);
    let existing = db::get_existing_for_root(&conn, root_id).map_err(|e| e.to_string())?;
    let existing_thumbs = load_existing_thumbs(thumbs_dir);

    let root = Path::new(root_path);
    let root_name = root
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "Stammordner".into());

    let mut seen_paths = HashSet::new();
    let mut dir_queue = VecDeque::new();
    dir_queue.push_back(root.to_path_buf());

    let mut dirs_scanned: usize = 0;
    let mut discovered_count: usize = 0;
    let mut processed_count: usize = 0;
    let mut total_needing_work: usize = 0;
    let mut pending_chunk: Vec<DiscoveredFile> = Vec::with_capacity(CHUNK_SIZE);

    while let Some(dir) = dir_queue.pop_front() {
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(err) => {
                if dirs_scanned == 0 && dir == root {
                    return Err(format!("Ordner nicht erreichbar ({}): {}", root_path, err));
                }
                continue;
            }
        };
        dirs_scanned += 1;

        let rel = dir
            .strip_prefix(root)
            .ok()
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let folder_rel = if rel.is_empty() {
            root_name.clone()
        } else {
            rel
        };

        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                subdirs.push(path);
                continue;
            }
            if !ft.is_file() || !is_supported_image(&path) {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let size = meta.len() as i64;

            let full_path = path.to_string_lossy().to_string();
            let filename = entry.file_name().to_string_lossy().to_string();

            seen_paths.insert(full_path.clone());
            discovered_count += 1;

            let needs_process = match existing.get(&full_path) {
                Some((id, old_mtime, old_size)) => {
                    *old_mtime != mtime || *old_size != size || !existing_thumbs.contains(id)
                }
                None => true,
            };

            if needs_process {
                total_needing_work += 1;
                pending_chunk.push(DiscoveredFile {
                    full_path,
                    folder_rel: folder_rel.clone(),
                    filename,
                    mtime,
                    size,
                });

                if pending_chunk.len() >= CHUNK_SIZE {
                    process_and_commit_chunk(
                        &mut conn,
                        thumbs_dir,
                        root_id,
                        &pending_chunk,
                        &mut processed_count,
                        total_needing_work,
                        on_progress,
                    )?;
                    pending_chunk.clear();
                }
            }
        }

        // Sort subfolders deterministically and push to front so each subtree finishes together
        subdirs.sort();
        for sub in subdirs.into_iter().rev() {
            dir_queue.push_front(sub);
        }

        // Flush remaining photos of this folder if chunk has built up, or emit discovery heartbeat
        if pending_chunk.len() >= 32 || (dir_queue.is_empty() && !pending_chunk.is_empty()) {
            process_and_commit_chunk(
                &mut conn,
                thumbs_dir,
                root_id,
                &pending_chunk,
                &mut processed_count,
                total_needing_work,
                on_progress,
            )?;
            pending_chunk.clear();
        } else if dirs_scanned % 8 == 0 {
            on_progress(ScanProgress {
                phase: "discovering".into(),
                current: processed_count,
                total: total_needing_work,
                message: format!(
                    "Durchsuche ({} Ordner, {} Fotos gefunden) — {}",
                    dirs_scanned, discovered_count, folder_rel
                ),
            });
        }
    }

    if !pending_chunk.is_empty() {
        process_and_commit_chunk(
            &mut conn,
            thumbs_dir,
            root_id,
            &pending_chunk,
            &mut processed_count,
            total_needing_work,
            on_progress,
        )?;
        pending_chunk.clear();
    }

    // Remove deleted files from DB only after full tree traversal completed
    let to_delete: Vec<i64> = existing
        .iter()
        .filter(|(p, _)| !seen_paths.contains(*p))
        .map(|(_, (id, _, _))| *id)
        .collect();

    if !to_delete.is_empty() {
        let tx = conn.transaction().map_err(|e| e.to_string())?;
        for id in &to_delete {
            let _ = tx.execute("DELETE FROM photos WHERE id = ?1", [id]);
            let thumb_file = thumbs_dir.join(format!("{}.jpg", id));
            let _ = fs::remove_file(thumb_file);
        }
        tx.commit().map_err(|e| e.to_string())?;
    }

    let _ = db::set_root_incomplete(&conn, root_id, false);
    let elapsed = scan_start.elapsed().as_secs_f64();
    let msg = if processed_count == 0 && to_delete.is_empty() {
        format!("Alles aktuell ({} Fotos in {:.2} s)", discovered_count, elapsed)
    } else {
        format!("{} Fotos indiziert ({:.2} s)", processed_count, elapsed)
    };
    on_progress(ScanProgress {
        phase: "done".into(),
        current: processed_count,
        total: processed_count,
        message: msg,
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn chunked_scan_discovers_subdirs_and_preserves_on_offline_root() {
        let base = std::env::temp_dir().join("picasang_chunked_scan_test");
        let _ = fs::remove_dir_all(&base);
        let photos_dir = base.join("fotos");
        let sub1 = photos_dir.join("2026/07");
        let sub2 = photos_dir.join("2026/08");
        fs::create_dir_all(&sub1).unwrap();
        fs::create_dir_all(&sub2).unwrap();

        let img = image::RgbImage::from_pixel(16, 16, image::Rgb([120, 140, 160]));
        img.save(sub1.join("a.jpg")).unwrap();
        img.save(sub2.join("b.jpg")).unwrap();

        let db_path = base.join("library.db");
        let thumbs_dir = base.join("thumbs");
        let conn = db::init_db(&db_path).unwrap();
        let root_str = photos_dir.to_string_lossy().to_string();
        let root_id = db::add_or_get_root(&conn, &root_str).unwrap();
        drop(conn);

        let phases = Mutex::new(Vec::<String>::new());
        scan_root_with_progress(&db_path, &thumbs_dir, root_id, &root_str, &|p| {
            phases.lock().unwrap().push(p.phase);
        })
        .unwrap();

        let conn = db::init_db(&db_path).unwrap();
        let tree = db::get_sidebar_tree(&conn).unwrap();
        assert_eq!(tree.total, 2);
        drop(conn);
        assert!(phases.lock().unwrap().contains(&"batch".to_string()));
        assert!(phases.lock().unwrap().contains(&"done".to_string()));

        // Offline/missing root must error instead of deleting existing rows
        fs::remove_dir_all(&photos_dir).unwrap();
        let res = scan_root_with_progress(&db_path, &thumbs_dir, root_id, &root_str, &|_| {});
        assert!(res.is_err());
        let conn = db::init_db(&db_path).unwrap();
        assert_eq!(db::get_sidebar_tree(&conn).unwrap().total, 2);
        drop(conn);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn bench_south_africa() {
        let photo_root = r"C:\Users\kurt\Pictures\2026-07 South Africa";
        let temp_dir = std::env::temp_dir().join("picasang_tauri_bench");
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(&temp_dir).unwrap();

        let db_path = temp_dir.join("library.db");
        let thumbs_dir = temp_dir.join("thumbs");
        let conn = db::init_db(&db_path).unwrap();
        let root_id = db::add_or_get_root(&conn, photo_root).unwrap();
        drop(conn);

        let t0 = Instant::now();
        scan_root_with_progress(&db_path, &thumbs_dir, root_id, photo_root, &|p| {
            if p.phase == "done" || p.phase == "discovering" {
                println!("[tauri] {}: {}", p.phase, p.message);
            }
        })
        .unwrap();
        println!("[tauri] TOTAL end-to-end: {:.3} s", t0.elapsed().as_secs_f64());

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
