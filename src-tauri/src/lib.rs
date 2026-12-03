mod db;
mod indexer;

use db::{PhotoFilter, PhotoItem, SidebarTree};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tauri::http::{header, Response, StatusCode};
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

struct AppState {
    db_path: PathBuf,
    thumbs_dir: PathBuf,
    scanning: Arc<AtomicBool>,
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

    let mut builder = app.dialog().file().set_title("Foto-Ordner wählen");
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
                            message: "Keine Ordner auf „Immer scannen“".into(),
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
fn create_album(state: State<AppState>, name: String) -> Result<db::AlbumCount, String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    db::create_album(&conn, &name).map_err(|e| e.to_string())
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

#[tauri::command]
fn reveal_in_explorer(state: State<AppState>, photo_id: i64) -> Result<(), String> {
    let conn = db::init_db(&state.db_path).map_err(|e| e.to_string())?;
    let Some(full_path) = db::get_photo_full_path(&conn, photo_id).map_err(|e| e.to_string())? else {
        return Err("Foto nicht gefunden".into());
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
            let data_dir = app.path().app_local_data_dir()?;
            fs::create_dir_all(&data_dir)?;
            let thumbs_dir = data_dir.join("thumbs");
            fs::create_dir_all(&thumbs_dir)?;
            let db_path = data_dir.join("library.db");
            let _ = db::init_db(&db_path)?;

            app.manage(AppState {
                db_path,
                thumbs_dir,
                scanning: Arc::new(AtomicBool::new(false)),
            });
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
            get_sidebar_tree,
            get_photos,
            toggle_favorite,
            add_photo_tag,
            remove_photo_tag,
            set_white_balance,
            create_album,
            delete_album,
            add_photos_to_album,
            remove_photos_from_album,
            reveal_in_explorer
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
