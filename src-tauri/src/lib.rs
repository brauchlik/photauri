mod db;
mod indexer;

use db::{PhotoFilter, PhotoItem, SidebarTree};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tauri::http::{header, Response, StatusCode};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

struct AppState {
    data_dir: PathBuf,
    db_path: PathBuf,
    thumbs_dir: PathBuf,
    scanning: Arc<AtomicBool>,
}

fn pointer_file_path(default_dir: &Path) -> PathBuf {
    default_dir.with_file_name("ch.gaston.photauri.datadir")
}

fn resolve_data_dir(default_dir: &Path) -> PathBuf {
    if let Ok(env_dir) = std::env::var("PHOTAURI_DATA_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if !env_dir.trim().is_empty() {
            return p;
        }
    }
    let ptr = pointer_file_path(default_dir);
    if let Ok(raw) = fs::read_to_string(&ptr) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    // One-time seamless migration from ch.gaston.fotokiste -> ch.gaston.photauri
    let legacy_dir = default_dir.with_file_name("ch.gaston.fotokiste");
    if !default_dir.join("library.db").exists() && legacy_dir.join("library.db").exists() {
        let _ = fs::rename(&legacy_dir, default_dir);
    }
    default_dir.to_path_buf()
}

fn spawn_scan(app: AppHandle, db_path: PathBuf, thumbs_dir: PathBuf, scanning: Arc<AtomicBool>, root_id: i64, root_path: String) {
    if scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let _ = indexer::scan_root(&app, &db_path, &thumbs_dir, root_id, &root_path);
        scanning.store(false, Ordering::SeqCst);
    });
}

#[tauri::command]
fn pick_and_scan_folder(app: AppHandle, state: State<AppState>) -> Result<Option<String>, String> {
    let db_path = state.db_path.clone();
    let thumbs_dir = state.thumbs_dir.clone();
    let scanning = state.scanning.clone();
    let app_for_cb = app.clone();

    let mut builder = app.dialog().file().set_title("Select photo folder");
    if let Some(win) = app.get_webview_window("main") {
        builder = builder.set_parent(&win);
    }

    builder.pick_folder(move |folder| {
        let Some(file_path) = folder else {
            return;
        };
        let path_str = file_path.to_string();
        if let Ok(conn) = db::init_db(&db_path) {
            if let Ok(root_id) = db::add_or_get_root(&conn, &path_str) {
                if let Ok(settings) = db::get_app_settings(&conn) {
                    if settings.main_root_id.is_none() {
                        let _ = db::set_setting(&conn, "main_root_id", &root_id.to_string());
                    }
                }
                spawn_scan(app_for_cb, db_path, thumbs_dir, scanning, root_id, path_str);
            }
        }
    });

    Ok(None)
}

fn spawn_auto_roots_scan(
    app: AppHandle,
    db_path: PathBuf,
    thumbs_dir: PathBuf,
    scanning: Arc<AtomicBool>,
    emit_when_empty: bool,
) {
    if scanning.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        if let Ok(conn) = db::init_db(&db_path) {
            if let Ok(roots) = db::get_roots_for_auto_scan(&conn) {
                if roots.is_empty() && emit_when_empty {
                    let _ = app.emit(
                        "scan-progress",
                        indexer::ScanProgress {
                            phase: "done".into(),
                            current: 0,
                            total: 0,
                            message: "No folders set to Always scan".into(),
                        },
                    );
                } else {
                    for r in roots {
                        let _ = indexer::scan_root(&app, &db_path, &thumbs_dir, r.id, &r.path);
                    }
                }
            }
        }
        scanning.store(false, Ordering::SeqCst);
    });
}

#[tauri::command]
fn rescan_all(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    spawn_auto_roots_scan(
        app,
        state.db_path.clone(),
        state.thumbs_dir.clone(),
        state.scanning.clone(),
        true,
    );
    Ok(())
}

#[tauri::command]
fn auto_scan_on_start(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    spawn_auto_roots_scan(
        app,
        state.db_path.clone(),
        state.thumbs_dir.clone(),
        state.scanning.clone(),
        false,
    );
    Ok(())
}

#[tauri::command]
fn set_root_scan_mode(state: State<AppState>, root_id: i64, scan_mode: String) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::set_root_scan_mode(&conn, root_id, &scan_mode).map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_root(state: State<AppState>, root_id: i64) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::remove_root(&conn, root_id, &state.thumbs_dir).map_err(|e| e.to_string())
}

#[tauri::command]
fn scan_single_root(app: AppHandle, state: State<AppState>, root_id: i64) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    let roots = db::get_roots(&conn).map_err(|e| e.to_string())?;
    if let Some(r) = roots.into_iter().find(|r| r.id == root_id) {
        spawn_scan(
            app,
            state.db_path.clone(),
            state.thumbs_dir.clone(),
            state.scanning.clone(),
            r.id,
            r.path,
        );
    }
    Ok(())
}

#[tauri::command]
fn set_main_root(state: State<AppState>, root_id: i64) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    let roots = db::get_roots(&conn).map_err(|e| e.to_string())?;
    if !roots.iter().any(|r| r.id == root_id) {
        return Err("Folder not found".into());
    }
    db::set_setting(&conn, "main_root_id", &root_id.to_string()).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_import_pattern(state: State<AppState>, pattern: String) -> Result<String, String> {
    let clean = pattern.trim();
    let final_pat = if clean.is_empty() {
        "{yyyy}/{yyyy}-{MM}".to_string()
    } else {
        clean.to_string()
    };
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::set_setting(&conn, "import_pattern", &final_pat).map_err(|e| e.to_string())?;
    Ok(final_pat)
}

#[tauri::command]
fn import_from_folder(app: AppHandle, state: State<AppState>) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    let settings = db::get_app_settings(&conn).map_err(|e| e.to_string())?;
    let Some(main_id) = settings.main_root_id else {
        return Err("Please set a Main Photo Library folder in Settings first.".into());
    };
    let roots = db::get_roots(&conn).map_err(|e| e.to_string())?;
    let Some(main_root) = roots.into_iter().find(|r| r.id == main_id) else {
        return Err("Main Photo Library folder not found. Please pick one in Settings.".into());
    };
    let import_pattern = settings.import_pattern;

    let db_path = state.db_path.clone();
    let thumbs_dir = state.thumbs_dir.clone();
    let scanning = state.scanning.clone();
    let app_for_cb = app.clone();

    let mut builder = app
        .dialog()
        .file()
        .set_title("Select folder to import into Photo Library");
    if let Some(win) = app.get_webview_window("main") {
        builder = builder.set_parent(&win);
    }

    builder.pick_folder(move |folder| {
        let Some(file_path) = folder else {
            return;
        };
        let source_path = PathBuf::from(file_path.to_string());
        if scanning.swap(true, Ordering::SeqCst) {
            let _ = app_for_cb.emit(
                "scan-progress",
                indexer::ScanProgress {
                    phase: "done".into(),
                    current: 0,
                    total: 0,
                    message: "Another scan or import is already in progress.".into(),
                },
            );
            return;
        }
        std::thread::spawn(move || {
            let res = indexer::import_folder_with_progress(
                &db_path,
                &thumbs_dir,
                main_root.id,
                &main_root.path,
                &source_path,
                &import_pattern,
                &|p| {
                    let _ = app_for_cb.emit("scan-progress", p);
                },
            );
            match res {
                Ok((imported, skipped)) => {
                    let _ = app_for_cb.emit(
                        "scan-progress",
                        indexer::ScanProgress {
                            phase: "done".into(),
                            current: imported,
                            total: imported + skipped,
                            message: format!(
                                "Import finished: {} copied, {} duplicate{} skipped",
                                imported,
                                skipped,
                                if skipped == 1 { "" } else { "s" }
                            ),
                        },
                    );
                }
                Err(err) => {
                    let _ = app_for_cb.emit(
                        "scan-progress",
                        indexer::ScanProgress {
                            phase: "done".into(),
                            current: 0,
                            total: 0,
                            message: format!("Import error: {}", err),
                        },
                    );
                }
            }
            scanning.store(false, Ordering::SeqCst);
        });
    });

    Ok(())
}

#[tauri::command]
fn get_sidebar_tree(state: State<AppState>) -> Result<SidebarTree, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::get_sidebar_tree(&conn).map_err(|e| e.to_string())
}

#[tauri::command]
fn get_photos(state: State<AppState>, filter: PhotoFilter) -> Result<Vec<PhotoItem>, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::get_photos(&conn, &filter).map_err(|e| e.to_string())
}

#[tauri::command]
fn toggle_favorite(state: State<AppState>, photo_id: i64) -> Result<bool, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::toggle_favorite(&conn, photo_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn add_photo_tag(state: State<AppState>, photo_id: i64, tag_name: String) -> Result<Vec<String>, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::add_photo_tag(&conn, photo_id, &tag_name).map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_photo_tag(state: State<AppState>, photo_id: i64, tag_name: String) -> Result<Vec<String>, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::remove_photo_tag(&conn, photo_id, &tag_name).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_white_balance(
    state: State<AppState>,
    photo_id: i64,
    wb_r: f64,
    wb_g: f64,
    wb_b: f64,
) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::set_white_balance(&conn, photo_id, wb_r, wb_g, wb_b).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_photo_caption(state: State<AppState>, photo_id: i64, caption: String) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::set_photo_caption(&conn, photo_id, &caption).map_err(|e| e.to_string())
}

#[tauri::command]
fn set_photos_hidden(state: State<AppState>, photo_ids: Vec<i64>, hidden: bool) -> Result<usize, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::set_photos_hidden(&conn, &photo_ids, hidden).map_err(|e| e.to_string())
}

fn restore_original_sync(
    db_path: &Path,
    thumbs_dir: &Path,
    photo_id: i64,
) -> Result<(), String> {
    let conn = db::init_db(db_path).map_err(|e| e.to_string())?;
    let Some(full_path_str) = db::get_photo_full_path(&conn, photo_id).map_err(|e| e.to_string())? else {
        return Err("Photo not found".into());
    };
    let full_path = Path::new(&full_path_str);
    let parent = full_path.parent().ok_or("Missing parent folder")?;
    let filename = full_path.file_name().ok_or("Missing filename")?;
    let orig_dir = parent.join(".picasaoriginals");
    let backup_path = orig_dir.join(filename);
    if !backup_path.exists() {
        return Err("No original found in .picasaoriginals".into());
    }

    fs::copy(&backup_path, full_path).map_err(|e| format!("Restore failed: {e}"))?;
    let _ = fs::remove_file(&backup_path);
    if let Ok(mut entries) = fs::read_dir(&orig_dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(&orig_dir);
        }
    }

    let thumb_path = thumbs_dir.join(format!("{photo_id}.jpg"));
    let _ = indexer::rebuild_thumb_for_path(full_path, &thumb_path);

    let ori = indexer::read_orientation(full_path);
    let (rw, rh) = image::image_dimensions(full_path).unwrap_or((0, 0));
    let (w, h) = if (5..=8).contains(&ori) {
        (rh as i64, rw as i64)
    } else {
        (rw as i64, rh as i64)
    };
    let meta = fs::metadata(full_path).map_err(|e| e.to_string())?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let size = meta.len() as i64;
    let qhash = indexer::compute_quick_hash(full_path, size.max(0) as u64);
    db::mark_photo_saved(&conn, photo_id, false, mtime, size, w, h, &qhash)
        .map_err(|e| e.to_string())?;

    Ok(())
}

#[tauri::command]
async fn save_photo_edits(
    state: State<'_, AppState>,
    photo_id: i64,
    wb_r: f64,
    wb_g: f64,
    wb_b: f64,
) -> Result<String, String> {
    let db_path = state.db_path.clone();
    let thumbs_dir = state.thumbs_dir.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let is_neutral = (wb_r - 1.0).abs() <= 0.005
            && (wb_g - 1.0).abs() <= 0.005
            && (wb_b - 1.0).abs() <= 0.005;

        let conn = db::init_db(&db_path).map_err(|e| e.to_string())?;
        let Some(full_path_str) = db::get_photo_full_path(&conn, photo_id).map_err(|e| e.to_string())? else {
            return Err("Photo not found".into());
        };
        let full_path = Path::new(&full_path_str);
        let parent = full_path.parent().ok_or("Missing parent folder")?;
        let filename = full_path.file_name().ok_or("Missing filename")?;

        let orig_dir = parent.join(".picasaoriginals");
        let backup_path = orig_dir.join(filename);

        if is_neutral {
            if backup_path.exists() {
                drop(conn);
                restore_original_sync(&db_path, &thumbs_dir, photo_id)?;
                return Ok("reverted".to_string());
            }
            return Ok("noop".to_string());
        }

        if !backup_path.exists() {
            fs::create_dir_all(&orig_dir).map_err(|e| format!("Backup folder failed: {e}"))?;
            #[cfg(target_os = "windows")]
            {
                use std::os::windows::process::CommandExt;
                const CREATE_NO_WINDOW: u32 = 0x08000000;
                let _ = std::process::Command::new("attrib")
                    .args(["+h", &orig_dir.to_string_lossy()])
                    .creation_flags(CREATE_NO_WINDOW)
                    .output();
            }
            fs::copy(full_path, &backup_path).map_err(|e| format!("Saving original failed: {e}"))?;
        }

        let orientation = indexer::read_orientation(&backup_path);
        let dyn_img = image::open(&backup_path).map_err(|e| e.to_string())?;
        let oriented = indexer::apply_orientation(dyn_img, orientation);
        let mut rgb = oriented.to_rgb8();

        let rg = wb_r.clamp(0.4, 2.5);
        let gg = wb_g.clamp(0.4, 2.5);
        let bg = wb_b.clamp(0.4, 2.5);
        for px in rgb.pixels_mut() {
            px[0] = ((px[0] as f64) * rg).round().clamp(0.0, 255.0) as u8;
            px[1] = ((px[1] as f64) * gg).round().clamp(0.0, 255.0) as u8;
            px[2] = ((px[2] as f64) * bg).round().clamp(0.0, 255.0) as u8;
        }

        let (w, h) = rgb.dimensions();
        let tmp_path = parent.join(format!(".photauri_tmp_{}.jpg", photo_id));
        {
            let out_file = fs::File::create(&tmp_path).map_err(|e| format!("Write failed: {e}"))?;
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(out_file, 92);
            enc.encode_image(&rgb).map_err(|e| e.to_string())?;
        }
        fs::rename(&tmp_path, full_path).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            format!("Overwrite failed: {e}")
        })?;

        let thumb_path = thumbs_dir.join(format!("{photo_id}.jpg"));
        let _ = indexer::write_thumb_from_rgb(&rgb, &thumb_path);

        let meta = fs::metadata(full_path).map_err(|e| e.to_string())?;
        let mtime = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let size = meta.len() as i64;
        let qhash = indexer::compute_quick_hash(full_path, size.max(0) as u64);
        db::mark_photo_saved(&conn, photo_id, true, mtime, size, w as i64, h as i64, &qhash)
            .map_err(|e| e.to_string())?;

        Ok("saved".to_string())
    })
    .await
    .map_err(|e| format!("Save task failed: {e}"))?
}

#[tauri::command]
async fn revert_photo_edits(state: State<'_, AppState>, photo_id: i64) -> Result<(), String> {
    let db_path = state.db_path.clone();
    let thumbs_dir = state.thumbs_dir.clone();
    tauri::async_runtime::spawn_blocking(move || restore_original_sync(&db_path, &thumbs_dir, photo_id))
        .await
        .map_err(|e| format!("Revert task failed: {e}"))?
}

#[tauri::command]
fn get_data_dir(state: State<AppState>) -> String {
    state.data_dir.to_string_lossy().to_string()
}

#[tauri::command]
fn pick_data_dir(app: AppHandle, state: State<AppState>) -> Result<Option<String>, String> {
    let mut builder = app.dialog().file().set_title("Select shared database folder");
    if let Some(win) = app.get_webview_window("main") {
        builder = builder.set_parent(&win);
    }
    let Some(chosen) = builder.blocking_pick_folder() else {
        return Ok(None);
    };
    let chosen_str = chosen.to_string();
    let default_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let ptr = pointer_file_path(&default_dir);
    fs::write(&ptr, &chosen_str).map_err(|e| e.to_string())?;

    // Seed empty target folder with current DB if no DB exists there yet
    let target_path = PathBuf::from(&chosen_str);
    let _ = fs::create_dir_all(&target_path);
    if !target_path.join("library.db").exists() && state.db_path.exists() {
        let _ = fs::copy(&state.db_path, target_path.join("library.db"));
    }
    Ok(Some(chosen_str))
}

#[tauri::command]
fn reset_data_dir(app: AppHandle) -> Result<(), String> {
    let default_dir = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
    let ptr = pointer_file_path(&default_dir);
    if ptr.exists() {
        fs::remove_file(&ptr).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn create_album(state: State<AppState>, name: String) -> Result<db::AlbumCount, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::create_album(&conn, &name).map_err(|e| e.to_string())
}

#[tauri::command]
fn update_album_meta(
    state: State<AppState>,
    album_id: i64,
    name: String,
    album_date: String,
    location: String,
    description: String,
) -> Result<db::AlbumCount, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::update_album_meta(&conn, album_id, &name, &album_date, &location, &description)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_album(state: State<AppState>, album_id: i64) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::delete_album(&conn, album_id).map_err(|e| e.to_string())
}

#[tauri::command]
fn add_photos_to_album(state: State<AppState>, album_id: i64, photo_ids: Vec<i64>) -> Result<usize, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::add_photos_to_album(&conn, album_id, &photo_ids).map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_photos_from_album(state: State<AppState>, album_id: i64, photo_ids: Vec<i64>) -> Result<usize, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::remove_photos_from_album(&conn, album_id, &photo_ids).map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
struct PhotoProperties {
    full_path: String,
    mtime: i64,
    exif: indexer::ExifDetails,
}

#[tauri::command]
fn get_photo_properties(state: State<AppState>, photo_id: i64) -> Result<PhotoProperties, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    let Some(meta) = db::get_photo_db_meta(&conn, photo_id).map_err(|e| e.to_string())? else {
        return Err("Photo not found".into());
    };
    let exif = indexer::read_exif_details(Path::new(&meta.full_path));
    Ok(PhotoProperties {
        full_path: meta.full_path,
        mtime: meta.mtime,
        exif,
    })
}

#[tauri::command]
fn reveal_in_explorer(state: State<AppState>, photo_id: i64) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    let Some(full_path) = db::get_photo_full_path(&conn, photo_id).map_err(|e| e.to_string())? else {
        return Err("Photo not found".into());
    };
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer.exe")
            .args(["/select,", &full_path])
            .spawn()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn mime_for_path(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else {
        "image/jpeg"
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let default_dir = app.path().app_local_data_dir()?;
            let data_dir = resolve_data_dir(&default_dir);
            fs::create_dir_all(&data_dir)?;
            let thumbs_dir = data_dir.join("thumbs");
            fs::create_dir_all(&thumbs_dir)?;
            let db_path = data_dir.join("library.db");
            let _ = db::init_db(&db_path)?;

            app.manage(AppState {
                data_dir,
                db_path,
                thumbs_dir,
                scanning: Arc::new(AtomicBool::new(false)),
            });
            if let Some(win) = app.get_webview_window("main") {
                if let Ok(img) = image::load_from_memory(include_bytes!("../icons/128x128.png")) {
                    let rgba = img.to_rgba8();
                    let (w, h) = rgba.dimensions();
                    let _ = win.set_icon(tauri::image::Image::new_owned(rgba.into_raw(), w, h));
                }
            }
            Ok(())
        })
        .register_uri_scheme_protocol("photo", |ctx, request| {
            let state = ctx.app_handle().state::<AppState>();
            let path = request.uri().path();
            let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();

            if parts.len() == 2 {
                if let Ok(id) = parts[1].parse::<i64>() {
                    if parts[0] == "thumb" {
                        let thumb_path = state.thumbs_dir.join(format!("{}.jpg", id));
                        if let Ok(bytes) = fs::read(&thumb_path) {
                            return Response::builder()
                                .status(StatusCode::OK)
                                .header(header::CONTENT_TYPE, "image/jpeg")
                                .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                                .header(header::CACHE_CONTROL, "max-age=86400")
                                .body(bytes)
                                .unwrap();
                        }
                    } else if parts[0] == "full" {
                        if let Ok(conn) = db::init_db(&state.db_path) {
                            if let Ok(Some(full_path)) = db::get_photo_full_path(&conn, id) {
                                if let Ok(bytes) = fs::read(&full_path) {
                                    return Response::builder()
                                        .status(StatusCode::OK)
                                        .header(header::CONTENT_TYPE, mime_for_path(&full_path))
                                        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
                                        .header(header::CACHE_CONTROL, "no-cache")
                                        .body(bytes)
                                        .unwrap();
                                }
                            }
                        }
                    }
                }
            }

            Response::builder()
                .status(StatusCode::NOT_FOUND)
                .body(Vec::new())
                .unwrap()
        })
        .invoke_handler(tauri::generate_handler![
            pick_and_scan_folder,
            rescan_all,
            auto_scan_on_start,
            set_root_scan_mode,
            remove_root,
            scan_single_root,
            set_main_root,
            set_import_pattern,
            import_from_folder,
            get_sidebar_tree,
            get_photos,
            toggle_favorite,
            set_photos_hidden,
            set_photo_caption,
            add_photo_tag,
            remove_photo_tag,
            set_white_balance,
            save_photo_edits,
            revert_photo_edits,
            get_data_dir,
            pick_data_dir,
            reset_data_dir,
            create_album,
            update_album_meta,
            delete_album,
            add_photos_to_album,
            remove_photos_from_album,
            get_photo_properties,
            reveal_in_explorer
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
