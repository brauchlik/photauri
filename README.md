<img src="src-tauri/icons/128x128@2x.png" width="96" height="96" alt="Picauri">

# Picauri

Schlichter, schneller lokaler Foto-Browser mit Rust + Tauri — im Geiste von Picasa 3, ohne Cloud, Gesichtserkennung oder überladene Bearbeitung.

## Funktionen

- **Ordner sind die Wahrheit:** Foto-Ordner werden nur lesend gescannt und in einer SQLite-Datenbank (`library.db` + Thumbnail-Cache) indexiert.
- **Sammlungen links:** Favoriten, Alben, Zeitleiste (Jahr/Monat) und Ordner mit aufklappbaren Unterordnern.
- **Galerie in der Mitte:** Fotos oder Karten (Alben, Ordner, Monate), je nach Sammlung.
- **Ansichtsleiste unten:** Optionen pro Sammlungstyp — Favoriten, nach Tag gruppieren, Unterordner als Karten, Bilder aus Unterordnern einbeziehen, Slideshow, Sortierung, Größe.
- **`[+]` Inhalt hinzufügen:** Ordner zur Bibliothek (immer / einmal scannen), Fotos in die Hauptbibliothek importieren (Duplikate werden übersprungen), Picasa-3-Datenbank importieren (Ordner, Alben, Sterne, Beschriftungen, Tags).
- **Lightbox & Diashow:** `←` `→` `Space` `Esc`, Eigenschaften und einfache Weißabgleich-Korrektur (Original wird vorher in `.picasaoriginals` gesichert).

Aufbau der Oberfläche: [docs/UI-LAYOUT.md](docs/UI-LAYOUT.md).

## Starten & Bauen

```powershell
cd src-tauri
cargo run --release --offline
```

Download: [Releases](https://github.com/brauchlik/picauri/releases) — `picauri.exe` direkt starten (Windows 10/11).

## Daten

Index und Thumbnails liegen in `%LOCALAPPDATA%\ch.gaston.picauri` (oder im in den Einstellungen gewählten Ordner). Daten aus Photauri werden beim ersten Start automatisch übernommen.
