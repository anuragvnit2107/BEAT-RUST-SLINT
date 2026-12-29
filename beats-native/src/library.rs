//! In-memory music library scanner powered by `lofty` 0.26.0.
//! Stores scanned songs, albums, and artists in memory only (never written to `state.json`).

use std::collections::BTreeMap;
use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;

use crate::text::decode_html_entities;

const MUSIC_EXTENSIONS: &[&str] = &["mp3", "flac", "m4a", "wav", "ogg", "opus"];
pub const MAX_UNREADABLE_PATHS_SHOWN: usize = 10;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongRecord {
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_secs: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumGroup {
    pub title: String,
    pub artist: String,
    pub song_indices: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistGroup {
    pub name: String,
    pub song_indices: Vec<usize>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Library {
    pub exists: bool,
    pub songs: Vec<SongRecord>,
    pub albums: Vec<AlbumGroup>,
    pub artists: Vec<ArtistGroup>,
    pub unreadable_count: usize,
    pub unreadable_paths: Vec<String>,
}

impl Library {
    /// Scans `root` recursively for supported audio files, reads tags with `lofty`,
    /// skips unreadable files without crashing, sorts songs by title, and groups
    /// albums and artists.
    pub fn scan(root: &Path) -> Self {
        if !root.exists() || !root.is_dir() {
            return Self::default();
        }

        let mut songs = Vec::new();
        let mut unreadable_count = 0usize;
        let mut unreadable_paths = Vec::new();
        let mut stack: Vec<PathBuf> = vec![root.to_path_buf()];

        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };

            for entry in entries.flatten() {
                let Ok(file_type) = entry.file_type() else {
                    continue;
                };

                let path = entry.path();
                if file_type.is_dir() {
                    stack.push(path);
                } else if file_type.is_file() && is_audio_file(&path) {
                    match read_song_tags(&path) {
                        Some(song) => songs.push(song),
                        None => {
                            unreadable_count += 1;
                            if unreadable_paths.len() < MAX_UNREADABLE_PATHS_SHOWN {
                                unreadable_paths.push(path.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
            }
        }

        Self::from_songs(true, songs, unreadable_count, unreadable_paths)
    }

    pub fn from_songs(
        exists: bool,
        mut songs: Vec<SongRecord>,
        unreadable_count: usize,
        unreadable_paths: Vec<String>,
    ) -> Self {
        songs.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()))
                .then_with(|| a.path.cmp(&b.path))
        });

        let albums = group_albums(&songs);
        let artists = group_artists(&songs);

        Self {
            exists,
            songs,
            albums,
            artists,
            unreadable_count,
            unreadable_paths,
        }
    }

    /// Case-insensitive substring filter over title, artist, and album.
    /// Returns song indices into `self.songs`.
    pub fn search_indices(&self, query: &str) -> Vec<usize> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return Vec::new();
        }

        self.songs
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                s.title.to_lowercase().contains(&needle)
                    || s.artist.to_lowercase().contains(&needle)
                    || s.album.to_lowercase().contains(&needle)
            })
            .map(|(idx, _)| idx)
            .collect()
    }
}

/// Reads title, artist, album, and duration from a single audio file via `lofty`.
/// Returns `None` if the file cannot be probed/parsed (never panics).
pub fn read_song_tags(path: &Path) -> Option<SongRecord> {
    let result = catch_unwind(AssertUnwindSafe(|| {
        let tagged_file = Probe::open(path).ok()?.read().ok()?;
        let duration_secs = tagged_file.properties().duration().as_secs();
        let tag = tagged_file
            .primary_tag()
            .or_else(|| tagged_file.first_tag());

        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Unknown Title")
            .to_owned();

        let title = tag
            .and_then(|t| t.title())
            .map(|s| decode_html_entities(s.trim()))
            .filter(|s| !s.is_empty())
            .unwrap_or(fallback_title);

        let artist = tag
            .and_then(|t| t.artist())
            .map(|s| decode_html_entities(s.trim()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Unknown Artist".to_owned());

        let album = tag
            .and_then(|t| t.album())
            .map(|s| decode_html_entities(s.trim()))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Unknown Album".to_owned());

        Some(SongRecord {
            path: path.to_path_buf(),
            title,
            artist,
            album,
            duration_secs,
        })
    }));

    result.unwrap_or(None)
}

fn group_albums(songs: &[SongRecord]) -> Vec<AlbumGroup> {
    let mut map: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
    for (idx, song) in songs.iter().enumerate() {
        let key = song.album.to_lowercase();
        map.entry(key)
            .or_insert_with(|| (song.album.clone(), Vec::new()))
            .1
            .push(idx);
    }

    map.into_values()
        .map(|(title, song_indices)| {
            let first_artist = songs[song_indices[0]].artist.clone();
            let same_artist = song_indices
                .iter()
                .all(|&i| songs[i].artist.eq_ignore_ascii_case(&first_artist));
            let artist = if same_artist {
                first_artist
            } else {
                "Various Artists".to_owned()
            };
            AlbumGroup {
                title,
                artist,
                song_indices,
            }
        })
        .collect()
}

fn group_artists(songs: &[SongRecord]) -> Vec<ArtistGroup> {
    let mut map: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
    for (idx, song) in songs.iter().enumerate() {
        let key = song.artist.to_lowercase();
        map.entry(key)
            .or_insert_with(|| (song.artist.clone(), Vec::new()))
            .1
            .push(idx);
    }

    map.into_values()
        .map(|(name, song_indices)| ArtistGroup { name, song_indices })
        .collect()
}

fn is_audio_file(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    MUSIC_EXTENSIONS
        .iter()
        .any(|supported| ext.eq_ignore_ascii_case(supported))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    static TEST_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = TEST_COUNTER.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let path = std::env::temp_dir().join(format!(
                "beats_lib_test_{}_{}_{}_{}",
                label,
                std::process::id(),
                nanos,
                seq
            ));
            fs::create_dir_all(&path).expect("create temp test dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn info_subchunk(id: &[u8; 4], text: &str) -> Vec<u8> {
        let mut payload = text.as_bytes().to_vec();
        payload.push(0); // null-terminated C string
        let len = payload.len() as u32;
        if payload.len() % 2 == 1 {
            payload.push(0); // RIFF word alignment
        }
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(id);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&payload);
        out
    }

    fn build_wav(info_tags: Option<(&str, &str, &str)>) -> Vec<u8> {
        let sample_rate: u32 = 8000;
        let data_len: u32 = 8000; // 1 second of 8-bit mono silence
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");

        // fmt chunk
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes()); // PCM
        body.extend_from_slice(&1u16.to_le_bytes()); // mono
        body.extend_from_slice(&sample_rate.to_le_bytes());
        body.extend_from_slice(&sample_rate.to_le_bytes()); // byte rate
        body.extend_from_slice(&1u16.to_le_bytes()); // block align
        body.extend_from_slice(&8u16.to_le_bytes()); // bits per sample

        // data chunk
        body.extend_from_slice(b"data");
        body.extend_from_slice(&data_len.to_le_bytes());
        body.resize(body.len() + data_len as usize, 128);

        // Optional LIST/INFO chunk (INAM=title, IART=artist, IPRD=album)
        if let Some((title, artist, album)) = info_tags {
            let mut list_body = b"INFO".to_vec();
            list_body.extend_from_slice(&info_subchunk(b"INAM", title));
            list_body.extend_from_slice(&info_subchunk(b"IART", artist));
            list_body.extend_from_slice(&info_subchunk(b"IPRD", album));
            body.extend_from_slice(b"LIST");
            body.extend_from_slice(&(list_body.len() as u32).to_le_bytes());
            body.extend_from_slice(&list_body);
        }

        let mut riff = Vec::with_capacity(8 + body.len());
        riff.extend_from_slice(b"RIFF");
        riff.extend_from_slice(&(body.len() as u32).to_le_bytes());
        riff.extend_from_slice(&body);
        riff
    }

    #[test]
    fn tag_reader_reads_tagged_wav_and_defaults_untagged_wav() {
        let dir = TempDir::new("tags");
        let tagged = dir.path.join("tagged.wav");
        let untagged = dir.path.join("my_plain_track.wav");

        fs::write(&tagged, build_wav(Some(("Tum Ho", "Mohit Chauhan", "Rockstar")))).unwrap();
        fs::write(&untagged, build_wav(None)).unwrap();

        let rec = read_song_tags(&tagged).expect("tagged wav should parse");
        assert_eq!(rec.title, "Tum Ho");
        assert_eq!(rec.artist, "Mohit Chauhan");
        assert_eq!(rec.album, "Rockstar");
        assert_eq!(rec.duration_secs, 1);

        let plain = read_song_tags(&untagged).expect("untagged wav should parse");
        assert_eq!(plain.title, "my_plain_track");
        assert_eq!(plain.artist, "Unknown Artist");
        assert_eq!(plain.album, "Unknown Album");
        assert_eq!(plain.duration_secs, 1);
    }

    #[test]
    fn unreadable_file_is_skipped_and_counted_without_crashing() {
        let dir = TempDir::new("unreadable");
        let valid = dir.path.join("ok.wav");
        let broken = dir.path.join("corrupt.mp3");

        fs::write(&valid, build_wav(Some(("Good Song", "Artist A", "Album 1")))).unwrap();
        fs::write(&broken, b"this is definitely not a valid audio file").unwrap();

        let lib = Library::scan(&dir.path);
        assert!(lib.exists);
        assert_eq!(lib.songs.len(), 1);
        assert_eq!(lib.songs[0].title, "Good Song");
        assert_eq!(lib.unreadable_count, 1);
        assert_eq!(lib.unreadable_paths.len(), 1);
        assert!(lib.unreadable_paths[0].ends_with("corrupt.mp3"));
    }

    #[test]
    fn search_matches_title_artist_and_album_case_insensitive() {
        let songs = vec![
            SongRecord {
                path: PathBuf::from("a.mp3"),
                title: "Kun Faaya Kun".to_owned(),
                artist: "A.R. Rahman".to_owned(),
                album: "Rockstar".to_owned(),
                duration_secs: 470,
            },
            SongRecord {
                path: PathBuf::from("b.mp3"),
                title: "Blue Sky".to_owned(),
                artist: "Indie Band".to_owned(),
                album: "Morning Light".to_owned(),
                duration_secs: 200,
            },
        ];
        let lib = Library::from_songs(true, songs, 0, Vec::new());

        assert_eq!(lib.search_indices("faaya"), vec![1]);
        assert_eq!(lib.search_indices("INDIE"), vec![0]);
        assert_eq!(lib.search_indices("rockstar"), vec![1]);
        assert!(lib.search_indices("nonexistent").is_empty());
    }

    #[test]
    fn grouping_by_album_and_artist_gives_correct_counts() {
        let songs = vec![
            SongRecord {
                path: PathBuf::from("1.mp3"),
                title: "Alpha".to_owned(),
                artist: "Artist One".to_owned(),
                album: "Album X".to_owned(),
                duration_secs: 100,
            },
            SongRecord {
                path: PathBuf::from("2.mp3"),
                title: "Beta".to_owned(),
                artist: "Artist One".to_owned(),
                album: "Album X".to_owned(),
                duration_secs: 120,
            },
            SongRecord {
                path: PathBuf::from("3.mp3"),
                title: "Gamma".to_owned(),
                artist: "Artist Two".to_owned(),
                album: "Album X".to_owned(),
                duration_secs: 150,
            },
            SongRecord {
                path: PathBuf::from("4.mp3"),
                title: "Delta".to_owned(),
                artist: "Artist Two".to_owned(),
                album: "Album Y".to_owned(),
                duration_secs: 180,
            },
        ];
        let lib = Library::from_songs(true, songs, 0, Vec::new());

        assert_eq!(lib.albums.len(), 2);
        assert_eq!(lib.albums[0].title, "Album X");
        assert_eq!(lib.albums[0].artist, "Various Artists");
        assert_eq!(lib.albums[0].song_indices.len(), 3);
        assert_eq!(lib.albums[1].title, "Album Y");
        assert_eq!(lib.albums[1].artist, "Artist Two");
        assert_eq!(lib.albums[1].song_indices.len(), 1);

        assert_eq!(lib.artists.len(), 2);
        assert_eq!(lib.artists[0].name, "Artist One");
        assert_eq!(lib.artists[0].song_indices.len(), 2);
        assert_eq!(lib.artists[1].name, "Artist Two");
        assert_eq!(lib.artists[1].song_indices.len(), 2);
    }
}
