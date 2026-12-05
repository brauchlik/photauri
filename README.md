<img src="src-tauri/icons/128x128@2x.png" width="96" height="96" alt="Picauri">

# Picauri

A simple, fast local photo browser built with Rust + Tauri — in the spirit of Picasa 3, with no cloud, no face recognition and no bloated editing tools.

**[⬇ Download picauri.exe](https://github.com/brauchlik/picauri/releases/latest/download/picauri.exe)** · [All releases](https://github.com/brauchlik/picauri/releases) · Windows 10/11, portable — just run it.

## Features

- **Folders are the source of truth:** photo folders are only read, never modified, and indexed into a SQLite database (`library.db` + thumbnail cache).
- **Collections on the left:** Favorites, Albums, Timeline (year/month) and Folders with expandable sub-folders.
- **Gallery in the middle:** photos or cards (albums, folders, months), depending on the collection.
- **View bar at the bottom:** options per collection type — favorites only, group by day, sub-folders as cards, include images of sub-folders, slideshow, sort order, thumbnail size.
- **`[+]` Add content:** add a folder to the library (scan always / once), import photos into the main library (duplicates are skipped), or import a Picasa 3 database (folders, albums, stars, captions, tags).
- **Lightbox & slideshow:** `←` `→` `Space` `Esc`, photo properties and simple white-balance correction (the untouched original is backed up to `.picasaoriginals` before saving).

UI structure: [docs/UI-LAYOUT.md](docs/UI-LAYOUT.md).

## Run & build

```powershell
cd src-tauri
cargo run --release --offline
```

Download: [picauri.exe](https://github.com/brauchlik/picauri/releases/latest/download/picauri.exe) or browse all [releases](https://github.com/brauchlik/picauri/releases).

## Data

The index and thumbnails live in `%LOCALAPPDATA%\ch.gaston.picauri` (or the folder chosen in Settings). Data from Photauri is migrated automatically on first start.
