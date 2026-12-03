use crate::db;
use chrono::{DateTime, Datelike, Local};
use exif::{In, Tag};
use image::imageops::FilterType;
use image::GenericImageView;
use rayon::prelude::*;
use serde::Serialize;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Instant, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};
use walkdir::WalkDir;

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

    let root = Path::new(root_path);
    let mut discovered = Vec::new();
    let mut seen_paths = HashSet::new();

    for entry in WalkDir::new(root).follow_links(false).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !is_supported_image(path) {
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
        let rel = path
            .parent()
            .and_then(|p| p.strip_prefix(root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .unwrap_or_default();
        let folder_rel = if rel.is_empty() {
            root.file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_else(|| "Stammordner".into())
        } else {
            rel
        };
        let filename = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();

        seen_paths.insert(full_path.clone());
        discovered.push(DiscoveredFile {
            full_path,
            folder_rel,
            filename,
            mtime,
            size,
        });
    }

    let mut conn = db::init_db(db_path).map_err(|e| e.to_string())?;
    let existing = db::get_existing_for_root(&conn, root_id).map_err(|e| e.to_string())?;

    // Remove deleted files from DB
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

    // Filter only new or modified files (or missing thumbnails)
    let to_process: Vec<DiscoveredFile> = discovered
        .into_iter()
        .filter(|f| match existing.get(&f.full_path) {
            Some((id, old_mtime, old_size)) => {
                let thumb_exists = thumbs_dir.join(format!("{}.jpg", id)).exists();
                *old_mtime != f.mtime || *old_size != f.size || !thumb_exists
            }
            None => true,
        })
        .collect();

    let total = to_process.len();
    if total == 0 {
        on_progress(ScanProgress {
            phase: "done".into(),
            current: 0,
            total: 0,
            message: "Alles aktuell".into(),
        });
        return Ok(());
    }

    let scan_start = Instant::now();
    on_progress(ScanProgress {
        phase: "indexing".into(),
        current: 0,
        total,
        message: format!("Indiziere 0 / {} Fotos…", total),
    });

    let counter = Arc::new(AtomicUsize::new(0));
    let processed: Vec<ProcessedFile> = to_process
        .into_par_iter()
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

            let done_now = counter.fetch_add(1, Ordering::Relaxed) + 1;
            if done_now % 20 == 0 || done_now == total {
                on_progress(ScanProgress {
                    phase: "indexing".into(),
                    current: done_now,
                    total,
                    message: format!("Indiziere {} / {} — {}", done_now, total, f.filename),
                });
            }

            ProcessedFile {
                full_path: f.full_path,
                folder_rel: f.folder_rel,
                filename: f.filename,
                mtime: f.mtime,
                size: f.size,
                taken_at,
                year,
                month,
                thumb_bytes,
            }
        })
        .collect();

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

    let elapsed = scan_start.elapsed().as_secs_f64();
    on_progress(ScanProgress {
        phase: "done".into(),
        current: total,
        total,
        message: format!("{} Fotos indiziert ({:.2} s)", total, elapsed),
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
