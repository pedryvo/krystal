use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::picture::PictureType;
use lofty::tag::Accessor;
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use walkdir::WalkDir;

/// Supported audio file extensions (lowercase).
const SUPPORTED_EXTENSIONS: &[&str] = &["mp3", "flac", "ogg", "wav"];

/// Errors returned by [`MusicLibrary`] operations.
#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("i/o error: {0}")]
    Io(#[from] std::io::Error),

    #[error("audio tag error: {0}")]
    Lofty(#[from] lofty::error::LoftyError),

    #[error("directory walk error: {0}")]
    WalkDir(#[from] walkdir::Error),

    #[error("invalid path: {0}")]
    InvalidPath(String),
}

pub type Result<T> = std::result::Result<T, DbError>;

/// Metadata record for a single audio track in the Amarok music library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub id: Option<i64>,
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub year: Option<u32>,
    pub track_number: Option<u32>,
    pub duration_secs: u64,
    pub cover_art_hash: Option<String>,
}

/// Embedded cover art blob indexed by content hash.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoverArt {
    pub hash: String,
    pub mime_type: String,
    pub data: Vec<u8>,
}

/// Summary returned after scanning a directory tree.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScanSummary {
    pub scanned_files: usize,
    pub indexed_tracks: usize,
    pub skipped_files: usize,
    pub errors: Vec<String>,
}

/// SQLite-backed music library with FTS5 instant search and `lofty` metadata scanning.
pub struct MusicLibrary {
    conn: Connection,
}

impl MusicLibrary {
    /// Opens (or creates) a persistent SQLite music library at `db_path`.
    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(db_path)?;
        Self::from_connection(conn)
    }

    /// Creates an ephemeral in-memory SQLite music library.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        Self::from_connection(conn)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            ",
        )?;
        let lib = Self { conn };
        lib.init_schema()?;
        Ok(lib)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            "
            CREATE TABLE IF NOT EXISTS tracks (
                id             INTEGER PRIMARY KEY AUTOINCREMENT,
                path           TEXT NOT NULL UNIQUE,
                title          TEXT NOT NULL,
                artist         TEXT NOT NULL,
                album          TEXT NOT NULL,
                genre          TEXT NOT NULL,
                year           INTEGER,
                track_number   INTEGER,
                duration_secs  INTEGER NOT NULL,
                cover_art_hash TEXT
            );

            CREATE INDEX IF NOT EXISTS idx_tracks_artist ON tracks(artist);
            CREATE INDEX IF NOT EXISTS idx_tracks_album  ON tracks(album);
            CREATE INDEX IF NOT EXISTS idx_tracks_genre  ON tracks(genre);
            CREATE INDEX IF NOT EXISTS idx_tracks_title  ON tracks(title);

            CREATE TABLE IF NOT EXISTS cover_art (
                hash      TEXT PRIMARY KEY,
                mime_type TEXT NOT NULL,
                data      BLOB NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS tracks_fts USING fts5(
                title,
                artist,
                album,
                genre,
                content='tracks',
                content_rowid='id',
                tokenize='unicode61'
            );

            CREATE TRIGGER IF NOT EXISTS tracks_ai AFTER INSERT ON tracks BEGIN
                INSERT INTO tracks_fts(rowid, title, artist, album, genre)
                VALUES (new.id, new.title, new.artist, new.album, new.genre);
            END;

            CREATE TRIGGER IF NOT EXISTS tracks_ad AFTER DELETE ON tracks BEGIN
                INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album, genre)
                VALUES ('delete', old.id, old.title, old.artist, old.album, old.genre);
            END;

            CREATE TRIGGER IF NOT EXISTS tracks_au AFTER UPDATE ON tracks BEGIN
                INSERT INTO tracks_fts(tracks_fts, rowid, title, artist, album, genre)
                VALUES ('delete', old.id, old.title, old.artist, old.album, old.genre);
                INSERT INTO tracks_fts(rowid, title, artist, album, genre)
                VALUES (new.id, new.title, new.artist, new.album, new.genre);
            END;
            ",
        )?;
        Ok(())
    }

    /// Inserts or updates a single track by its unique `path`, returning its row id.
    pub fn upsert_track(&self, track: &Track) -> Result<i64> {
        Self::upsert_track_with_conn(&self.conn, track)
    }

    /// Inserts or updates a batch of tracks inside a single SQLite transaction.
    pub fn upsert_tracks_batch(&mut self, tracks: &[Track]) -> Result<usize> {
        let tx = self.conn.transaction()?;
        for track in tracks {
            Self::upsert_track_with_conn(&tx, track)?;
        }
        tx.commit()?;
        Ok(tracks.len())
    }

    fn upsert_track_with_conn(conn: &Connection, track: &Track) -> Result<i64> {
        conn.execute(
            "
            INSERT INTO tracks (
                path, title, artist, album, genre, year, track_number, duration_secs, cover_art_hash
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
            ON CONFLICT(path) DO UPDATE SET
                title          = excluded.title,
                artist         = excluded.artist,
                album          = excluded.album,
                genre          = excluded.genre,
                year           = excluded.year,
                track_number   = excluded.track_number,
                duration_secs  = excluded.duration_secs,
                cover_art_hash = excluded.cover_art_hash
            ",
            params![
                track.path,
                track.title,
                track.artist,
                track.album,
                track.genre,
                track.year.map(i64::from),
                track.track_number.map(i64::from),
                i64::try_from(track.duration_secs).unwrap_or(i64::MAX),
                track.cover_art_hash,
            ],
        )?;

        let id = conn.query_row(
            "SELECT id FROM tracks WHERE path = ?1",
            params![track.path],
            |row| row.get(0),
        )?;
        Ok(id)
    }

    /// Stores embedded cover art if its hash is not already present.
    pub fn store_cover_art(&self, art: &CoverArt) -> Result<()> {
        Self::store_cover_art_with_conn(&self.conn, art)
    }

    fn store_cover_art_with_conn(conn: &Connection, art: &CoverArt) -> Result<()> {
        conn.execute(
            "
            INSERT OR IGNORE INTO cover_art (hash, mime_type, data)
            VALUES (?1, ?2, ?3)
            ",
            params![art.hash, art.mime_type, art.data],
        )?;
        Ok(())
    }

    /// Retrieves stored cover art by its content hash.
    pub fn get_cover_art(&self, hash: &str) -> Result<Option<CoverArt>> {
        let art = self
            .conn
            .query_row(
                "SELECT hash, mime_type, data FROM cover_art WHERE hash = ?1",
                params![hash],
                |row| {
                    Ok(CoverArt {
                        hash: row.get(0)?,
                        mime_type: row.get(1)?,
                        data: row.get(2)?,
                    })
                },
            )
            .optional()?;
        Ok(art)
    }

    /// Returns the total number of indexed tracks.
    pub fn track_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM tracks", [], |row| row.get(0))?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Fetches a track by its file path.
    pub fn get_track_by_path(&self, path: &str) -> Result<Option<Track>> {
        let track = self
            .conn
            .query_row(
                "
                SELECT id, path, title, artist, album, genre, year, track_number, duration_secs, cover_art_hash
                FROM tracks
                WHERE path = ?1
                ",
                params![path],
                Self::row_to_track,
            )
            .optional()?;
        Ok(track)
    }

    /// Performs instant full-text search across `title`, `artist`, `album`, and `genre`.
    ///
    /// Empty or whitespace-only queries return all tracks ordered by artist, album,
    /// track number, and title.
    pub fn search_tracks(&self, query: &str) -> Result<Vec<Track>> {
        let trimmed = query.trim();
        if trimmed.is_empty() {
            let mut stmt = self.conn.prepare_cached(
                "
                SELECT id, path, title, artist, album, genre, year, track_number, duration_secs, cover_art_hash
                FROM tracks
                ORDER BY artist COLLATE NOCASE, album COLLATE NOCASE, track_number, title COLLATE NOCASE
                ",
            )?;
            let rows = stmt.query_map([], Self::row_to_track)?;
            return rows
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(DbError::from);
        }

        if let Some(fts_query) = build_fts_query(trimmed) {
            let mut stmt = self.conn.prepare_cached(
                "
                SELECT t.id, t.path, t.title, t.artist, t.album, t.genre, t.year,
                       t.track_number, t.duration_secs, t.cover_art_hash
                FROM tracks_fts f
                JOIN tracks t ON t.id = f.rowid
                WHERE tracks_fts MATCH ?1
                ORDER BY bm25(tracks_fts), t.artist COLLATE NOCASE, t.album COLLATE NOCASE, t.track_number
                ",
            )?;
            let rows = stmt.query_map(params![fts_query], Self::row_to_track)?;
            return rows
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(DbError::from);
        }

        Ok(Vec::new())
    }

    /// Recursively scans `root` for supported audio files (MP3, FLAC, OGG, WAV),
    /// extracts metadata and embedded cover art via `lofty`, and indexes them into SQLite.
    pub fn scan_directory(&mut self, root: impl AsRef<Path>) -> Result<ScanSummary> {
        let root = root.as_ref();
        if !root.exists() {
            return Err(DbError::InvalidPath(format!(
                "scan root does not exist: {}",
                root.display()
            )));
        }

        let mut summary = ScanSummary::default();
        let mut tracks = Vec::new();
        let mut covers = Vec::new();

        for entry in WalkDir::new(root).follow_links(true) {
            let entry = match entry {
                Ok(e) => e,
                Err(err) => {
                    summary.errors.push(err.to_string());
                    continue;
                }
            };

            if !entry.file_type().is_file() {
                continue;
            }

            let path = entry.path();
            if !is_supported_audio(path) {
                summary.skipped_files += 1;
                continue;
            }

            summary.scanned_files += 1;
            let (track, cover) = extract_track_metadata(path);
            tracks.push(track);
            if let Some(art) = cover {
                covers.push(art);
            }
        }

        let tx = self.conn.transaction()?;
        for art in &covers {
            Self::store_cover_art_with_conn(&tx, art)?;
        }
        for track in &tracks {
            Self::upsert_track_with_conn(&tx, track)?;
        }
        tx.commit()?;

        summary.indexed_tracks = tracks.len();
        Ok(summary)
    }

    fn row_to_track(row: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
        let year: Option<i64> = row.get(6)?;
        let track_number: Option<i64> = row.get(7)?;
        let duration_secs: i64 = row.get(8)?;

        Ok(Track {
            id: Some(row.get(0)?),
            path: row.get(1)?,
            title: row.get(2)?,
            artist: row.get(3)?,
            album: row.get(4)?,
            genre: row.get(5)?,
            year: year.and_then(|v| u32::try_from(v).ok()),
            track_number: track_number.and_then(|v| u32::try_from(v).ok()),
            duration_secs: u64::try_from(duration_secs).unwrap_or(0),
            cover_art_hash: row.get(9)?,
        })
    }
}

/// Returns `true` if `path` has a supported audio extension (MP3, FLAC, OGG, WAV).
pub fn is_supported_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| SUPPORTED_EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// Extracts metadata and optional embedded cover art from an audio file using `lofty`,
/// falling back gracefully to filename and parent folder names if tags are missing or unreadable.
pub fn extract_track_metadata(path: &Path) -> (Track, Option<CoverArt>) {
    let fallback = fallback_metadata_from_path(path);
    let canonical_path = path.to_string_lossy().into_owned();

    let Ok(tagged_file) = lofty::read_from_path(path) else {
        return (
            Track {
                id: None,
                path: canonical_path,
                title: fallback.title,
                artist: fallback.artist,
                album: fallback.album,
                genre: fallback.genre,
                year: None,
                track_number: fallback.track_number,
                duration_secs: 0,
                cover_art_hash: None,
            },
            None,
        );
    };

    let duration_secs = tagged_file.properties().duration().as_secs();
    let tag = tagged_file
        .primary_tag()
        .or_else(|| tagged_file.first_tag());

    let Some(tag) = tag else {
        return (
            Track {
                id: None,
                path: canonical_path,
                title: fallback.title,
                artist: fallback.artist,
                album: fallback.album,
                genre: fallback.genre,
                year: None,
                track_number: fallback.track_number,
                duration_secs,
                cover_art_hash: None,
            },
            None,
        );
    };

    let title = non_empty(tag.title().as_deref()).unwrap_or(fallback.title);
    let artist = non_empty(tag.artist().as_deref()).unwrap_or(fallback.artist);
    let album = non_empty(tag.album().as_deref()).unwrap_or(fallback.album);
    let genre = non_empty(tag.genre().as_deref()).unwrap_or(fallback.genre);
    let year = tag.year();
    let track_number = tag.track().or(fallback.track_number);

    let cover_art = extract_primary_cover(tag);
    let cover_art_hash = cover_art.as_ref().map(|c| c.hash.clone());

    (
        Track {
            id: None,
            path: canonical_path,
            title,
            artist,
            album,
            genre,
            year,
            track_number,
            duration_secs,
            cover_art_hash,
        },
        cover_art,
    )
}

fn extract_primary_cover(tag: &lofty::tag::Tag) -> Option<CoverArt> {
    let pictures = tag.pictures();
    if pictures.is_empty() {
        return None;
    }

    let picture = pictures
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .unwrap_or(&pictures[0]);

    let data = picture.data();
    if data.is_empty() {
        return None;
    }

    let mime_type = picture
        .mime_type()
        .map(|m| m.as_str().to_owned())
        .unwrap_or_else(|| "application/octet-stream".to_owned());

    Some(CoverArt {
        hash: fnv1a_hex(data),
        mime_type,
        data: data.to_vec(),
    })
}

struct FallbackMetadata {
    title: String,
    artist: String,
    album: String,
    genre: String,
    track_number: Option<u32>,
}

fn fallback_metadata_from_path(path: &Path) -> FallbackMetadata {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown Track");

    let (track_number, title) = parse_filename_stem(stem);

    let parent = path.parent();
    let album = parent
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown Album")
        .to_owned();

    let artist = parent
        .and_then(Path::parent)
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("Unknown Artist")
        .to_owned();

    FallbackMetadata {
        title,
        artist,
        album,
        genre: "Unknown".to_owned(),
        track_number,
    }
}

/// Parses leading track numbers like `"01 - Song Name"` or `"03. Song Name"`.
fn parse_filename_stem(stem: &str) -> (Option<u32>, String) {
    let trimmed = stem.trim();
    let digit_len = trimmed.bytes().take_while(|b| b.is_ascii_digit()).count();

    if digit_len > 0 && digit_len < trimmed.len() {
        let rest = &trimmed[digit_len..];
        let stripped = rest
            .strip_prefix(" - ")
            .or_else(|| rest.strip_prefix(". "))
            .or_else(|| rest.strip_prefix('-'))
            .or_else(|| rest.strip_prefix('_'));

        if let Some(title_part) = stripped {
            let clean_title = title_part.trim();
            if !clean_title.is_empty()
                && let Ok(num) = trimmed[..digit_len].parse::<u32>()
            {
                return (Some(num), clean_title.to_owned());
            }
        }
    }

    (None, trimmed.to_owned())
}

fn non_empty(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Builds a safe FTS5 prefix-matching query from user input.
///
/// Each alphanumeric token is quoted and suffixed with `*` (e.g. `"rock"* "99"*`)
/// so punctuation cannot trigger FTS5 syntax errors.
fn build_fts_query(input: &str) -> Option<String> {
    let tokens: Vec<String> = input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|tok| !tok.is_empty())
        .map(|tok| format!("\"{tok}\"*"))
        .collect();

    if tokens.is_empty() {
        None
    } else {
        Some(tokens.join(" "))
    }
}

/// Deterministic 64-bit FNV-1a hex digest for content-addressing embedded cover art.
fn fnv1a_hex(bytes: &[u8]) -> String {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    format!("{hash:016x}")
}

/// Helper to build a [`PathBuf`] for tests or callers.
pub fn normalize_path(path: impl AsRef<Path>) -> PathBuf {
    path.as_ref().to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::config::WriteOptions;
    use lofty::picture::{MimeType, Picture};
    use lofty::tag::{Tag, TagExt, TagType};
    use std::fs;
    use std::time::{Instant, SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(label: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("amarok_db_test_{label}_{nanos}"));
        fs::create_dir_all(&dir).expect("create temp dir");
        dir
    }

    /// Minimal valid 44-byte PCM WAV header (1 channel, 44100 Hz, 16-bit, 0 data bytes).
    fn minimal_wav_bytes() -> Vec<u8> {
        let mut buf = Vec::with_capacity(44);
        buf.extend_from_slice(b"RIFF");
        buf.extend_from_slice(&36u32.to_le_bytes()); // file size - 8
        buf.extend_from_slice(b"WAVE");
        buf.extend_from_slice(b"fmt ");
        buf.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
        buf.extend_from_slice(&1u16.to_le_bytes()); // PCM format
        buf.extend_from_slice(&1u16.to_le_bytes()); // channels
        buf.extend_from_slice(&44100u32.to_le_bytes()); // sample rate
        buf.extend_from_slice(&88200u32.to_le_bytes()); // byte rate
        buf.extend_from_slice(&2u16.to_le_bytes()); // block align
        buf.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
        buf.extend_from_slice(b"data");
        buf.extend_from_slice(&0u32.to_le_bytes()); // data size
        buf
    }

    #[test]
    fn gate_search_500_plus_tracks_under_20ms() {
        let mut lib = MusicLibrary::open_in_memory().expect("open in-memory db");

        let genres = ["Rock", "Electronic", "Jazz", "Classical", "Ambient"];
        let mut batch = Vec::with_capacity(600);
        for i in 0..600 {
            let artist_num = i % 40;
            let album_num = i % 80;
            let genre = genres[i % genres.len()];
            batch.push(Track {
                id: None,
                path: format!("/music/artist_{artist_num}/album_{album_num}/track_{i:04}.flac"),
                title: if i == 427 {
                    "Crystal Symphony Finale".to_owned()
                } else {
                    format!("Synthetic Track {i:04}")
                },
                artist: if i == 427 {
                    "KDE Penguins".to_owned()
                } else {
                    format!("Artist {artist_num:02}")
                },
                album: format!("Album {album_num:02}"),
                genre: genre.to_owned(),
                year: Some(2005 + u32::try_from(i % 20).unwrap_or(0)),
                track_number: Some(u32::try_from((i % 12) + 1).unwrap_or(1)),
                duration_secs: 180 + u64::try_from(i % 120).unwrap_or(0),
                cover_art_hash: None,
            });
        }

        let inserted = lib.upsert_tracks_batch(&batch).expect("batch insert");
        assert_eq!(inserted, 600);
        assert_eq!(lib.track_count().expect("count"), 600);

        let start = Instant::now();
        let results = lib.search_tracks("Crystal Penguins").expect("search");
        let elapsed = start.elapsed();

        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Crystal Symphony Finale");
        assert_eq!(results[0].artist, "KDE Penguins");
        assert!(
            elapsed.as_millis() < 20,
            "search_tracks took {:?}, expected < 20ms",
            elapsed
        );

        let start_genre = Instant::now();
        let jazz_results = lib.search_tracks("Jazz").expect("genre search");
        let genre_elapsed = start_genre.elapsed();
        assert_eq!(jazz_results.len(), 120);
        assert!(
            genre_elapsed.as_millis() < 20,
            "genre search_tracks took {:?}, expected < 20ms",
            genre_elapsed
        );
    }

    /// Four consecutive MPEG-1 Layer III (128 kbps, 44.1 kHz, stereo) frames.
    /// `lofty`'s MPEG reader expects multiple consecutive frame syncs.
    fn minimal_mp3_bytes() -> Vec<u8> {
        let frame_len = 417;
        let mut buf = vec![0u8; frame_len * 4];
        for i in 0..4 {
            let offset = i * frame_len;
            buf[offset] = 0xFF;
            buf[offset + 1] = 0xFB;
            buf[offset + 2] = 0x90;
            buf[offset + 3] = 0x00;
        }
        buf
    }

    #[test]
    fn lofty_tag_reading_and_cover_art_extraction() {
        let dir = unique_temp_dir("lofty_tags");
        let mp3_path = dir.join("tagged_song.mp3");
        fs::write(&mp3_path, minimal_mp3_bytes()).expect("write minimal mp3");

        let mut tag = Tag::new(TagType::Id3v2);
        tag.set_title("Amarok Theme".to_owned());
        tag.set_artist("Crystal Collective".to_owned());
        tag.set_album("Plastik Sessions".to_owned());
        tag.set_genre("Synthwave".to_owned());
        tag.set_year(2006);
        tag.set_track(7);

        let fake_png = vec![0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x01, 0x02];
        let picture = Picture::new_unchecked(
            PictureType::CoverFront,
            Some(MimeType::Png),
            Some("Front Cover".to_owned()),
            fake_png.clone(),
        );
        tag.push_picture(picture);
        tag.save_to_path(&mp3_path, WriteOptions::default())
            .expect("write id3v2 tag to mp3");

        let mut lib = MusicLibrary::open_in_memory().expect("open in-memory db");
        let summary = lib.scan_directory(&dir).expect("scan directory");
        assert_eq!(summary.scanned_files, 1);
        assert_eq!(summary.indexed_tracks, 1);

        let results = lib.search_tracks("Plastik").expect("search album");
        assert_eq!(results.len(), 1);
        let track = &results[0];
        assert_eq!(track.title, "Amarok Theme");
        assert_eq!(track.artist, "Crystal Collective");
        assert_eq!(track.album, "Plastik Sessions");
        assert_eq!(track.genre, "Synthwave");
        assert_eq!(track.year, Some(2006));
        assert_eq!(track.track_number, Some(7));

        let art_hash = track
            .cover_art_hash
            .as_deref()
            .expect("cover art hash populated");
        let art = lib
            .get_cover_art(art_hash)
            .expect("query cover art")
            .expect("cover art stored");
        assert_eq!(art.mime_type, "image/png");
        assert_eq!(art.data, fake_png);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn graceful_fallback_to_filename_and_folder_tags() {
        let dir = unique_temp_dir("fallback_tags");
        let track_dir = dir.join("Daft Punk").join("Discovery");
        fs::create_dir_all(&track_dir).expect("create artist/album dirs");

        let wav_path = track_dir.join("04 - Harder Better Faster Stronger.wav");
        fs::write(&wav_path, minimal_wav_bytes()).expect("write untagged wav");

        // Also place a non-audio file to verify skipping.
        fs::write(track_dir.join("cover.txt"), b"not audio").expect("write non-audio");

        let mut lib = MusicLibrary::open_in_memory().expect("open in-memory db");
        let summary = lib.scan_directory(&dir).expect("scan directory");
        assert_eq!(summary.scanned_files, 1);
        assert_eq!(summary.indexed_tracks, 1);
        assert_eq!(summary.skipped_files, 1);

        let results = lib
            .search_tracks("Discovery")
            .expect("search fallback album");
        assert_eq!(results.len(), 1);
        let track = &results[0];
        assert_eq!(track.title, "Harder Better Faster Stronger");
        assert_eq!(track.artist, "Daft Punk");
        assert_eq!(track.album, "Discovery");
        assert_eq!(track.genre, "Unknown");
        assert_eq!(track.track_number, Some(4));

        let _ = fs::remove_dir_all(&dir);
    }
}
