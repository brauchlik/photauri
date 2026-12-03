use rusqlite::{params, Connection, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;

#[derive(Debug, Serialize, Clone)]
pub struct RootFolder {
    pub id: i64,
    pub path: String,
    pub scan_mode: String,
    pub scan_incomplete: bool,
    pub photo_count: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct MonthCount {
    pub month: i32,
    pub count: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct YearCount {
    pub year: i32,
    pub count: i64,
    pub months: Vec<MonthCount>,
}

#[derive(Debug, Serialize, Clone)]
pub struct FolderCount {
    pub folder_rel: String,
    pub count: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct TagCount {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct AlbumCount {
    pub id: i64,
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Serialize, Clone)]
pub struct SidebarTree {
    pub total: i64,
    pub favorites: i64,
    pub roots: Vec<RootFolder>,
    pub years: Vec<YearCount>,
    pub folders: Vec<FolderCount>,
    pub tags: Vec<TagCount>,
    pub albums: Vec<AlbumCount>,
}

#[derive(Debug, Serialize, Clone)]
pub struct PhotoItem {
    pub id: i64,
    pub filename: String,
    pub folder_rel: String,
    pub taken_at: String,
    pub year: i32,
    pub month: i32,
    pub is_favorite: bool,
    pub wb_r: f64,
    pub wb_g: f64,
    pub wb_b: f64,
    pub tags: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct PhotoFilter {
    pub year: Option<i32>,
    pub month: Option<i32>,
    pub folder_rel: Option<String>,
    pub search: Option<String>,
    pub favorites_only: Option<bool>,
    pub tag: Option<String>,
    pub album_id: Option<i64>,
    pub sort_asc: Option<bool>,
}

fn ensure_table_columns(conn: &Connection, table: &str, migrations: &[(&str, &str)]) -> Result<()> {
    let mut stmt = conn.prepare(&format!("PRAGMA table_info({table})"))?;
    let cols: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))?
        .collect::<Result<HashSet<_>>>()?;

    for &(col, ddl) in migrations {
        if !cols.contains(col) {
            conn.execute(ddl, [])?;
        }
    }
    Ok(())
}

pub fn init_db(db_path: &Path) -> Result<Connection> {
    let conn = Connection::open(db_path)?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA synchronous = NORMAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS roots (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             path TEXT NOT NULL UNIQUE,
             added_at INTEGER NOT NULL,
             scan_mode TEXT NOT NULL DEFAULT 'always',
             scan_incomplete INTEGER NOT NULL DEFAULT 0
         );
         CREATE TABLE IF NOT EXISTS photos (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             root_id INTEGER NOT NULL,
             full_path TEXT NOT NULL UNIQUE,
             folder_rel TEXT NOT NULL,
             filename TEXT NOT NULL,
             mtime INTEGER NOT NULL,
             size INTEGER NOT NULL,
             taken_at TEXT NOT NULL,
             year INTEGER NOT NULL,
             month INTEGER NOT NULL,
             is_favorite INTEGER NOT NULL DEFAULT 0,
             wb_r REAL NOT NULL DEFAULT 1.0,
             wb_g REAL NOT NULL DEFAULT 1.0,
             wb_b REAL NOT NULL DEFAULT 1.0,
             FOREIGN KEY(root_id) REFERENCES roots(id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS tags (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             name TEXT NOT NULL UNIQUE COLLATE NOCASE
         );
         CREATE TABLE IF NOT EXISTS photo_tags (
             photo_id INTEGER NOT NULL,
             tag_id INTEGER NOT NULL,
             PRIMARY KEY (photo_id, tag_id),
             FOREIGN KEY(photo_id) REFERENCES photos(id) ON DELETE CASCADE,
             FOREIGN KEY(tag_id) REFERENCES tags(id) ON DELETE CASCADE
         );
         CREATE TABLE IF NOT EXISTS albums (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             name TEXT NOT NULL UNIQUE COLLATE NOCASE,
             created_at INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS album_photos (
             album_id INTEGER NOT NULL,
             photo_id INTEGER NOT NULL,
             added_at INTEGER NOT NULL,
             PRIMARY KEY (album_id, photo_id),
             FOREIGN KEY(album_id) REFERENCES albums(id) ON DELETE CASCADE,
             FOREIGN KEY(photo_id) REFERENCES photos(id) ON DELETE CASCADE
         );
         CREATE INDEX IF NOT EXISTS idx_photos_year_month ON photos(year, month);
         CREATE INDEX IF NOT EXISTS idx_photos_folder ON photos(folder_rel);
         CREATE INDEX IF NOT EXISTS idx_photos_taken_at ON photos(taken_at DESC);
         CREATE INDEX IF NOT EXISTS idx_photo_tags_tag ON photo_tags(tag_id);
         CREATE INDEX IF NOT EXISTS idx_album_photos_album ON album_photos(album_id);",
    )?;
    ensure_table_columns(
        &conn,
        "roots",
        &[
            ("scan_mode", "ALTER TABLE roots ADD COLUMN scan_mode TEXT NOT NULL DEFAULT 'always'"),
            ("scan_incomplete", "ALTER TABLE roots ADD COLUMN scan_incomplete INTEGER NOT NULL DEFAULT 0"),
        ],
    )?;
    ensure_table_columns(
        &conn,
        "photos",
        &[
            ("is_favorite", "ALTER TABLE photos ADD COLUMN is_favorite INTEGER NOT NULL DEFAULT 0"),
            ("wb_r", "ALTER TABLE photos ADD COLUMN wb_r REAL NOT NULL DEFAULT 1.0"),
            ("wb_g", "ALTER TABLE photos ADD COLUMN wb_g REAL NOT NULL DEFAULT 1.0"),
            ("wb_b", "ALTER TABLE photos ADD COLUMN wb_b REAL NOT NULL DEFAULT 1.0"),
        ],
    )?;
    Ok(conn)
}

pub fn add_or_get_root(conn: &Connection, path: &str) -> Result<i64> {
    let now = chrono::Utc::now().timestamp();
    conn.execute(
        "INSERT OR IGNORE INTO roots (path, added_at) VALUES (?1, ?2)",
        params![path, now],
    )?;
    conn.query_row(
        "SELECT id FROM roots WHERE path = ?1",
        params![path],
        |row| row.get(0),
    )
}

pub fn get_roots(conn: &Connection) -> Result<Vec<RootFolder>> {
    let mut stmt = conn.prepare(
        "SELECT r.id, r.path, r.scan_mode, r.scan_incomplete, COUNT(p.id)
         FROM roots r
         LEFT JOIN photos p ON p.root_id = r.id
         GROUP BY r.id
         ORDER BY r.id ASC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(RootFolder {
            id: row.get(0)?,
            path: row.get(1)?,
            scan_mode: row.get(2)?,
            scan_incomplete: row.get::<_, i64>(3)? != 0,
            photo_count: row.get(4)?,
        })
    })?;
    rows.collect()
}

pub fn get_roots_for_auto_scan(conn: &Connection) -> Result<Vec<RootFolder>> {
    Ok(get_roots(conn)?
        .into_iter()
        .filter(|r| r.scan_mode == "always" || (r.scan_mode == "once" && r.scan_incomplete))
        .collect())
}

pub fn set_root_scan_mode(conn: &Connection, root_id: i64, scan_mode: &str) -> Result<()> {
    let mode = match scan_mode {
        "always" | "once" | "never" => scan_mode,
        _ => return Err(rusqlite::Error::InvalidQuery),
    };
    conn.execute(
        "UPDATE roots SET scan_mode = ?1 WHERE id = ?2",
        params![mode, root_id],
    )?;
    Ok(())
}

pub fn set_root_incomplete(conn: &Connection, root_id: i64, incomplete: bool) -> Result<()> {
    conn.execute(
        "UPDATE roots SET scan_incomplete = ?1 WHERE id = ?2",
        params![if incomplete { 1 } else { 0 }, root_id],
    )?;
    Ok(())
}

pub fn remove_root(conn: &Connection, root_id: i64, thumbs_dir: &Path) -> Result<()> {
    let mut stmt = conn.prepare("SELECT id FROM photos WHERE root_id = ?1")?;
    let ids: Vec<i64> = stmt
        .query_map(params![root_id], |r| r.get(0))?
        .collect::<Result<Vec<_>>>()?;
    for id in ids {
        let _ = std::fs::remove_file(thumbs_dir.join(format!("{id}.jpg")));
    }
    conn.execute("DELETE FROM roots WHERE id = ?1", params![root_id])?;
    Ok(())
}

pub fn get_existing_for_root(
    conn: &Connection,
    root_id: i64,
) -> Result<HashMap<String, (i64, i64, i64)>> {
    let mut stmt =
        conn.prepare("SELECT id, full_path, mtime, size FROM photos WHERE root_id = ?1")?;
    let rows = stmt.query_map(params![root_id], |row| {
        Ok((
            row.get::<_, String>(1)?,
            (
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ),
        ))
    })?;
    let mut map = HashMap::new();
    for item in rows {
        let (path, meta) = item?;
        map.insert(path, meta);
    }
    Ok(map)
}

pub fn get_sidebar_tree(conn: &Connection) -> Result<SidebarTree> {
    let total: i64 = conn.query_row("SELECT COUNT(*) FROM photos", [], |r| r.get(0))?;
    let favorites: i64 = conn.query_row(
        "SELECT COUNT(*) FROM photos WHERE is_favorite = 1",
        [],
        |r| r.get(0),
    )?;
    let roots = get_roots(conn)?;

    let mut ym_stmt = conn.prepare(
        "SELECT year, month, COUNT(*) FROM photos GROUP BY year, month ORDER BY year DESC, month DESC",
    )?;
    let ym_rows = ym_stmt.query_map([], |r| {
        Ok((
            r.get::<_, i32>(0)?,
            r.get::<_, i32>(1)?,
            r.get::<_, i64>(2)?,
        ))
    })?;

    let mut year_map: BTreeMap<i32, Vec<MonthCount>> = BTreeMap::new();
    for row in ym_rows {
        let (y, m, c) = row?;
        year_map
            .entry(y)
            .or_default()
            .push(MonthCount { month: m, count: c });
    }

    let years: Vec<YearCount> = year_map
        .into_iter()
        .rev()
        .map(|(year, months)| {
            let count = months.iter().map(|m| m.count).sum();
            YearCount {
                year,
                count,
                months,
            }
        })
        .collect();

    let mut f_stmt = conn.prepare(
        "SELECT folder_rel, COUNT(*) FROM photos GROUP BY folder_rel ORDER BY folder_rel DESC",
    )?;
    let folders: Vec<FolderCount> = f_stmt
        .query_map([], |r| {
            Ok(FolderCount {
                folder_rel: r.get(0)?,
                count: r.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;

    let mut t_stmt = conn.prepare(
        "SELECT t.name, COUNT(pt.photo_id) AS cnt
         FROM tags t
         JOIN photo_tags pt ON pt.tag_id = t.id
         GROUP BY t.id
         ORDER BY cnt DESC, t.name ASC",
    )?;
    let tags: Vec<TagCount> = t_stmt
        .query_map([], |r| {
            Ok(TagCount {
                name: r.get(0)?,
                count: r.get(1)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;

    let mut a_stmt = conn.prepare(
        "SELECT a.id, a.name, COUNT(ap.photo_id) AS cnt
         FROM albums a
         LEFT JOIN album_photos ap ON ap.album_id = a.id
         GROUP BY a.id
         ORDER BY a.name COLLATE NOCASE ASC",
    )?;
    let albums: Vec<AlbumCount> = a_stmt
        .query_map([], |r| {
            Ok(AlbumCount {
                id: r.get(0)?,
                name: r.get(1)?,
                count: r.get(2)?,
            })
        })?
        .collect::<Result<Vec<_>>>()?;

    Ok(SidebarTree {
        total,
        favorites,
        roots,
        years,
        folders,
        tags,
        albums,
    })
}

fn load_all_photo_tags(conn: &Connection) -> Result<HashMap<i64, Vec<String>>> {
    let mut stmt = conn.prepare(
        "SELECT pt.photo_id, t.name
         FROM photo_tags pt
         JOIN tags t ON t.id = pt.tag_id
         ORDER BY t.name ASC",
    )?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)))?;
    let mut map: HashMap<i64, Vec<String>> = HashMap::new();
    for row in rows {
        let (photo_id, name) = row?;
        map.entry(photo_id).or_default().push(name);
    }
    Ok(map)
}

pub fn get_photos(conn: &Connection, filter: &PhotoFilter) -> Result<Vec<PhotoItem>> {
    let mut sql = String::from(
        "SELECT id, filename, folder_rel, taken_at, year, month, is_favorite, wb_r, wb_g, wb_b
         FROM photos WHERE 1=1",
    );
    let mut args: Vec<Box<dyn rusqlite::ToSql>> = Vec::new();

    if filter.favorites_only == Some(true) {
        sql.push_str(" AND is_favorite = 1");
    }
    if let Some(y) = filter.year {
        sql.push_str(" AND year = ?");
        args.push(Box::new(y));
    }
    if let Some(m) = filter.month {
        sql.push_str(" AND month = ?");
        args.push(Box::new(m));
    }
    if let Some(ref f) = filter.folder_rel {
        if !f.is_empty() {
            sql.push_str(" AND folder_rel = ?");
            args.push(Box::new(f.clone()));
        }
    }
    if let Some(ref tag) = filter.tag {
        let trimmed = tag.trim();
        if !trimmed.is_empty() {
            sql.push_str(
                " AND EXISTS (
                    SELECT 1 FROM photo_tags pt
                    JOIN tags t ON t.id = pt.tag_id
                    WHERE pt.photo_id = photos.id AND t.name = ?
                )",
            );
            args.push(Box::new(trimmed.to_string()));
        }
    }
    if let Some(album_id) = filter.album_id {
        sql.push_str(
            " AND EXISTS (
                SELECT 1 FROM album_photos ap
                WHERE ap.photo_id = photos.id AND ap.album_id = ?
            )",
        );
        args.push(Box::new(album_id));
    }
    if let Some(ref s) = filter.search {
        let trimmed = s.trim();
        if !trimmed.is_empty() {
            let pattern = format!("%{}%", trimmed);
            sql.push_str(
                " AND (
                    filename LIKE ? OR folder_rel LIKE ? OR taken_at LIKE ?
                    OR EXISTS (
                        SELECT 1 FROM photo_tags pt
                        JOIN tags t ON t.id = pt.tag_id
                        WHERE pt.photo_id = photos.id AND t.name LIKE ?
                    )
                )",
            );
            args.push(Box::new(pattern.clone()));
            args.push(Box::new(pattern.clone()));
            args.push(Box::new(pattern.clone()));
            args.push(Box::new(pattern));
        }
    }

    if filter.sort_asc == Some(true) {
        sql.push_str(" ORDER BY taken_at ASC, filename ASC");
    } else {
        sql.push_str(" ORDER BY taken_at DESC, filename ASC");
    }

    let mut tag_map = load_all_photo_tags(conn)?;
    let mut stmt = conn.prepare(&sql)?;
    let param_refs: Vec<&dyn rusqlite::ToSql> = args.iter().map(|b| b.as_ref()).collect();
    let rows = stmt.query_map(param_refs.as_slice(), |r| {
        let id: i64 = r.get(0)?;
        Ok(PhotoItem {
            id,
            filename: r.get(1)?,
            folder_rel: r.get(2)?,
            taken_at: r.get(3)?,
            year: r.get(4)?,
            month: r.get(5)?,
            is_favorite: r.get::<_, i64>(6)? != 0,
            wb_r: r.get(7)?,
            wb_g: r.get(8)?,
            wb_b: r.get(9)?,
            tags: Vec::new(),
        })
    })?;

    let mut out = Vec::new();
    for item in rows {
        let mut p = item?;
        if let Some(t) = tag_map.remove(&p.id) {
            p.tags = t;
        }
        out.push(p);
    }
    Ok(out)
}

pub fn toggle_favorite(conn: &Connection, photo_id: i64) -> Result<bool> {
    conn.execute(
        "UPDATE photos SET is_favorite = CASE WHEN is_favorite = 0 THEN 1 ELSE 0 END WHERE id = ?1",
        params![photo_id],
    )?;
    let val: i64 = conn.query_row(
        "SELECT is_favorite FROM photos WHERE id = ?1",
        params![photo_id],
        |r| r.get(0),
    )?;
    Ok(val != 0)
}

pub fn get_tags_for_photo(conn: &Connection, photo_id: i64) -> Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT t.name FROM photo_tags pt
         JOIN tags t ON t.id = pt.tag_id
         WHERE pt.photo_id = ?1
         ORDER BY t.name ASC",
    )?;
    let rows = stmt.query_map(params![photo_id], |r| r.get(0))?;
    rows.collect()
}

pub fn add_photo_tag(conn: &Connection, photo_id: i64, tag_name: &str) -> Result<Vec<String>> {
    let clean = tag_name.trim();
    if !clean.is_empty() {
        conn.execute("INSERT OR IGNORE INTO tags (name) VALUES (?1)", params![clean])?;
        let tag_id: i64 = conn.query_row(
            "SELECT id FROM tags WHERE name = ?1",
            params![clean],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO photo_tags (photo_id, tag_id) VALUES (?1, ?2)",
            params![photo_id, tag_id],
        )?;
    }
    get_tags_for_photo(conn, photo_id)
}

pub fn remove_photo_tag(conn: &Connection, photo_id: i64, tag_name: &str) -> Result<Vec<String>> {
    let clean = tag_name.trim();
    if !clean.is_empty() {
        conn.execute(
            "DELETE FROM photo_tags
             WHERE photo_id = ?1
               AND tag_id IN (SELECT id FROM tags WHERE name = ?2)",
            params![photo_id, clean],
        )?;
        conn.execute(
            "DELETE FROM tags WHERE id NOT IN (SELECT DISTINCT tag_id FROM photo_tags)",
            [],
        )?;
    }
    get_tags_for_photo(conn, photo_id)
}

pub fn set_white_balance(
    conn: &Connection,
    photo_id: i64,
    wb_r: f64,
    wb_g: f64,
    wb_b: f64,
) -> Result<()> {
    conn.execute(
        "UPDATE photos SET wb_r = ?1, wb_g = ?2, wb_b = ?3 WHERE id = ?4",
        params![
            wb_r.clamp(0.4, 2.5),
            wb_g.clamp(0.4, 2.5),
            wb_b.clamp(0.4, 2.5),
            photo_id
        ],
    )?;
    Ok(())
}

pub fn create_album(conn: &Connection, name: &str) -> Result<AlbumCount> {
    let clean = name.trim();
    if clean.is_empty() {
        return Err(rusqlite::Error::InvalidQuery);
    }
    let now = chrono::Utc::now().timestamp();
    conn.execute(
        "INSERT OR IGNORE INTO albums (name, created_at) VALUES (?1, ?2)",
        params![clean, now],
    )?;
    conn.query_row(
        "SELECT a.id, a.name, COUNT(ap.photo_id)
         FROM albums a
         LEFT JOIN album_photos ap ON ap.album_id = a.id
         WHERE a.name = ?1
         GROUP BY a.id",
        params![clean],
        |r| {
            Ok(AlbumCount {
                id: r.get(0)?,
                name: r.get(1)?,
                count: r.get(2)?,
            })
        },
    )
}

pub fn delete_album(conn: &Connection, album_id: i64) -> Result<()> {
    conn.execute("DELETE FROM albums WHERE id = ?1", params![album_id])?;
    Ok(())
}

pub fn add_photos_to_album(conn: &Connection, album_id: i64, photo_ids: &[i64]) -> Result<usize> {
    let now = chrono::Utc::now().timestamp();
    let mut added = 0;
    let mut stmt = conn.prepare_cached(
        "INSERT OR IGNORE INTO album_photos (album_id, photo_id, added_at) VALUES (?1, ?2, ?3)",
    )?;
    for &photo_id in photo_ids {
        added += stmt.execute(params![album_id, photo_id, now])?;
    }
    Ok(added)
}

pub fn remove_photos_from_album(conn: &Connection, album_id: i64, photo_ids: &[i64]) -> Result<usize> {
    let mut removed = 0;
    let mut stmt = conn.prepare_cached(
        "DELETE FROM album_photos WHERE album_id = ?1 AND photo_id = ?2",
    )?;
    for &photo_id in photo_ids {
        removed += stmt.execute(params![album_id, photo_id])?;
    }
    Ok(removed)
}

pub fn get_photo_full_path(conn: &Connection, id: i64) -> Result<Option<String>> {
    let mut stmt = conn.prepare("SELECT full_path FROM photos WHERE id = ?1")?;
    let mut rows = stmt.query(params![id])?;
    if let Some(row) = rows.next()? {
        Ok(Some(row.get(0)?))
    } else {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_tags_wb_and_sort_roundtrip() {
        let dir = std::env::temp_dir().join("picasang_db_test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db_path = dir.join("test.db");

        let conn = init_db(&db_path).unwrap();
        let root_id = add_or_get_root(&conn, r"C:\Fotos").unwrap();

        conn.execute(
            "INSERT INTO photos (root_id, full_path, folder_rel, filename, mtime, size, taken_at, year, month)
             VALUES (?1, 'C:\\Fotos\\a.jpg', '2026', 'a.jpg', 10, 100, '2026-07-01 10:00:00', 2026, 7)",
            params![root_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO photos (root_id, full_path, folder_rel, filename, mtime, size, taken_at, year, month)
             VALUES (?1, 'C:\\Fotos\\b.jpg', '2026', 'b.jpg', 20, 200, '2026-07-02 10:00:00', 2026, 7)",
            params![root_id],
        )
        .unwrap();

        assert!(toggle_favorite(&conn, 1).unwrap());
        let tags = add_photo_tag(&conn, 1, "Safari").unwrap();
        assert_eq!(tags, vec!["Safari".to_string()]);
        set_white_balance(&conn, 1, 1.15, 1.0, 0.85).unwrap();

        let tree = get_sidebar_tree(&conn).unwrap();
        assert_eq!(tree.total, 2);
        assert_eq!(tree.favorites, 1);
        assert_eq!(tree.tags.len(), 1);
        assert_eq!(tree.tags[0].name, "Safari");

        let favs = get_photos(
            &conn,
            &PhotoFilter {
                year: None,
                month: None,
                folder_rel: None,
                search: Some("saf".into()),
                favorites_only: Some(true),
                tag: Some("Safari".into()),
                album_id: None,
                sort_asc: Some(true),
            },
        )
        .unwrap();
        assert_eq!(favs.len(), 1);
        assert_eq!(favs[0].filename, "a.jpg");
        assert!((favs[0].wb_r - 1.15).abs() < 1e-6);

        let asc = get_photos(
            &conn,
            &PhotoFilter {
                year: None,
                month: None,
                folder_rel: None,
                search: None,
                favorites_only: None,
                tag: None,
                album_id: None,
                sort_asc: Some(true),
            },
        )
        .unwrap();
        assert_eq!(asc.iter().map(|p| p.filename.as_str()).collect::<Vec<_>>(), vec!["a.jpg", "b.jpg"]);

        let alb = create_album(&conn, "Highlights").unwrap();
        assert_eq!(add_photos_to_album(&conn, alb.id, &[1, 2]).unwrap(), 2);
        let in_alb = get_photos(
            &conn,
            &PhotoFilter {
                year: None,
                month: None,
                folder_rel: None,
                search: None,
                favorites_only: None,
                tag: None,
                album_id: Some(alb.id),
                sort_asc: Some(true),
            },
        )
        .unwrap();
        assert_eq!(in_alb.len(), 2);
        assert_eq!(remove_photos_from_album(&conn, alb.id, &[2]).unwrap(), 1);
        assert_eq!(get_sidebar_tree(&conn).unwrap().albums[0].count, 1);
        delete_album(&conn, alb.id).unwrap();
        assert!(get_sidebar_tree(&conn).unwrap().albums.is_empty());

        // Root scan modes (always / once / never) & incomplete resume
        assert_eq!(get_roots_for_auto_scan(&conn).unwrap().len(), 1);
        set_root_scan_mode(&conn, root_id, "once").unwrap();
        assert!(get_roots_for_auto_scan(&conn).unwrap().is_empty());
        set_root_incomplete(&conn, root_id, true).unwrap();
        assert_eq!(get_roots_for_auto_scan(&conn).unwrap().len(), 1);
        set_root_scan_mode(&conn, root_id, "never").unwrap();
        assert!(get_roots_for_auto_scan(&conn).unwrap().is_empty());
        remove_root(&conn, root_id, &dir).unwrap();
        assert_eq!(get_sidebar_tree(&conn).unwrap().total, 0);

        let after_rm = remove_photo_tag(&conn, 1, "Safari").unwrap();
        assert!(after_rm.is_empty());
        assert!(get_sidebar_tree(&conn).unwrap().tags.is_empty());

        drop(conn);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
