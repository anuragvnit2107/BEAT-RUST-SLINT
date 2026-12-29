#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod library;
mod playback;
mod scanner;
mod state;
mod text;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use rfd::FileDialog;
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel};

use library::{Library, SongRecord};
use playback::{format_time, PlaybackEngine, PlaybackStatus, RepeatMode, TrackInfo};
use scanner::{find_duplicate_groups, format_file_size, scan_lyrics_folder};
use state::{
    AccentMode, AppState, ThemeMode, MAX_ACCENT_INDEX, MAX_FONT_PERCENT, MAX_FONT_STYLE_INDEX,
    MIN_FONT_PERCENT,
};
use text::decode_html_entities;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    let window = BeatsWindow::new()?;
    let engine = Rc::new(PlaybackEngine::new());
    let last_duration = Rc::new(Cell::new(0.0f64));
    let dismissed_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let library: Rc<RefCell<Library>> = Rc::new(RefCell::new(Library::default()));
    let prev_nav_before_search: Rc<RefCell<String>> = Rc::new(RefCell::new("home".to_owned()));

    // Load persisted state and scan saved folders BEFORE the first screen is shown,
    // so the UI never flashes default values. Library stays in memory only.
    let app_state = Rc::new(RefCell::new(AppState::load()));
    apply_state_to_ui(&window, &app_state.borrow());
    refresh_music_folder(&window, &library, &engine, &app_state.borrow().music_folder);
    refresh_lyrics_folder(&window, &app_state.borrow().lyrics_folder);

    // Optional CLI argument allows testing local audio files immediately in Milestone 1
    // (full single-instance Explorer association lands in Milestone 4).
    if let Some(arg) = std::env::args().nth(1) {
        let path = PathBuf::from(&arg);
        let fallback_title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Unknown Track")
            .to_owned();
        engine.play_path(
            path,
            decode_html_entities(&fallback_title),
            "Unknown Artist".to_owned(),
            true,
        );
    }

    // Theme toggle (Sidebar & Settings both funnel through this callback)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_toggle_theme(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let dark = w.global::<Theme>().get_dark_mode();
            let mut s = state.borrow_mut();
            s.theme = if dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            };
            save_state_or_banner(&w, &s);
        });
    }

    // Accent: Match Album Art toggle
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_match_album_art_changed(move |enabled| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let theme = w.global::<Theme>();
            theme.set_match_album_art(enabled);
            w.set_match_album_art(enabled);

            let mut s = state.borrow_mut();
            s.accent_mode = if enabled {
                AccentMode::MatchAlbumArt
            } else {
                AccentMode::Fixed
            };
            save_state_or_banner(&w, &s);
        });
    }

    // Accent: Fixed colour swatch (0..=5)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_accent_swatch_selected(move |index| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let clamped = index.clamp(0, MAX_ACCENT_INDEX as i32);
            let theme = w.global::<Theme>();
            theme.set_match_album_art(false);
            theme.set_fixed_accent_index(clamped);
            w.set_match_album_art(false);
            w.set_selected_swatch(clamped);

            let mut s = state.borrow_mut();
            s.accent_mode = AccentMode::Fixed;
            s.accent_fixed_index = clamped as u8;
            save_state_or_banner(&w, &s);
        });
    }

    // Lyrics font style (0..=5)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_lyrics_font_style_changed(move |style| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let clamped = style.clamp(0, MAX_FONT_STYLE_INDEX as i32);
            w.set_lyrics_font_style(clamped);

            let mut s = state.borrow_mut();
            s.lyrics_font_style = clamped as u8;
            save_state_or_banner(&w, &s);
        });
    }

    // Lyrics font size percent (80..=160)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_lyrics_font_percent_changed(move |pct| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let clamped = pct.clamp(MIN_FONT_PERCENT as i32, MAX_FONT_PERCENT as i32);
            w.set_lyrics_font_percent(clamped);

            let mut s = state.borrow_mut();
            s.lyrics_font_percent = clamped as u16;
            save_state_or_banner(&w, &s);
        });
    }

    // Settings: Find Duplicates (read-only scan; never deletes or moves files)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_find_duplicates(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let folder = state.borrow().music_folder.clone();
            w.set_duplicates_scanned(true);

            if folder.is_empty() {
                w.set_duplicate_group_count(0);
                w.set_duplicate_extra_count(0);
                w.set_duplicate_status_message(
                    "Select a Music Folder first to find duplicates.".into(),
                );
                w.set_duplicate_rows(ModelRc::from(Rc::new(VecModel::<DuplicateRowItem>::default())));
                return;
            }

            let scan = find_duplicate_groups(Path::new(&folder));
            if !scan.exists {
                w.set_duplicate_group_count(0);
                w.set_duplicate_extra_count(0);
                w.set_duplicate_status_message(
                    "Folder not found. Connect the drive or choose a new folder.".into(),
                );
                w.set_duplicate_rows(ModelRc::from(Rc::new(VecModel::<DuplicateRowItem>::default())));
                return;
            }

            let mut rows = Vec::new();
            for group in &scan.groups {
                let entry_count = group.entries.len();
                for (idx, entry) in group.entries.iter().enumerate() {
                    rows.push(DuplicateRowItem {
                        group_label: group.base_name.as_str().into(),
                        file_name: entry.file_name.as_str().into(),
                        file_size: format_file_size(entry.size_bytes).into(),
                        is_keep: entry.keep,
                        show_group_header: idx == 0,
                        show_divider: idx + 1 < entry_count,
                    });
                }
            }

            w.set_duplicate_group_count(scan.groups.len() as i32);
            w.set_duplicate_extra_count(scan.extra_count as i32);
            w.set_duplicate_status_message("".into());
            w.set_duplicate_rows(ModelRc::from(Rc::new(VecModel::from(rows))));
        });
    }

    // Settings: Change Music Folder (native rfd folder dialog)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        let lib = Rc::clone(&library);
        let eng = Rc::clone(&engine);
        window.on_change_music_folder(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let current = state.borrow().music_folder.clone();
            let Some(picked) = pick_folder("Select Music Folder", &current) else {
                return;
            };

            let abs_path = absolute_display_path(&picked);
            let mut s = state.borrow_mut();
            s.music_folder = abs_path.clone();
            w.set_music_folder(abs_path.clone().into());
            refresh_music_folder(&w, &lib, &eng, &abs_path);
            save_state_or_banner(&w, &s);
        });
    }

    // Settings: Rescan Music Folder (keeps saved path and library if missing)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        let lib = Rc::clone(&library);
        let eng = Rc::clone(&engine);
        window.on_rescan_music_folder(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let folder = state.borrow().music_folder.clone();
            refresh_music_folder(&w, &lib, &eng, &folder);
        });
    }

    // Settings: Change Lyrics Folder (native rfd folder dialog)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_change_lyrics_folder(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let current = state.borrow().lyrics_folder.clone();
            let Some(picked) = pick_folder("Select Lyrics Folder", &current) else {
                return;
            };

            let abs_path = absolute_display_path(&picked);
            let mut s = state.borrow_mut();
            s.lyrics_folder = abs_path.clone();
            w.set_lyrics_folder(abs_path.clone().into());
            refresh_lyrics_folder(&w, &abs_path);
            save_state_or_banner(&w, &s);
        });
    }

    // Settings: Rescan Lyrics Folder (keeps saved path and count if missing)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_rescan_lyrics_folder(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let folder = state.borrow().lyrics_folder.clone();
            refresh_lyrics_folder(&w, &folder);
        });
    }

    // Step A: Play any song clicked in Songs / Album Detail / Artist Detail / Search
    {
        let lib = Rc::clone(&library);
        let eng = Rc::clone(&engine);
        window.on_play_track(move |index| {
            let borrowed = lib.borrow();
            if index < 0 {
                return;
            }
            if let Some(song) = borrowed.songs.get(index as usize) {
                eng.play_path(
                    song.path.clone(),
                    song.title.clone(),
                    song.artist.clone(),
                    false,
                );
            }
        });
    }

    // Home: Play Library starts from the first song in the sorted in-memory library
    {
        let lib = Rc::clone(&library);
        let eng = Rc::clone(&engine);
        window.on_play_library(move || {
            let borrowed = lib.borrow();
            if let Some(first) = borrowed.songs.first() {
                eng.set_queue(build_queue(&borrowed.songs));
                eng.play_path(
                    first.path.clone(),
                    first.title.clone(),
                    first.artist.clone(),
                    false,
                );
            }
        });
    }

    // Step A: Open album detail screen
    {
        let weak = window.as_weak();
        let lib = Rc::clone(&library);
        window.on_open_album(move |album_index| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let borrowed = lib.borrow();
            if album_index < 0 {
                return;
            }
            let Some(album) = borrowed.albums.get(album_index as usize) else {
                return;
            };
            let rows = build_song_rows_for_indices(&borrowed.songs, &album.song_indices);
            w.set_selected_album_title(album.title.as_str().into());
            w.set_selected_album_artist(album.artist.as_str().into());
            w.set_selected_album_songs(ModelRc::from(Rc::new(VecModel::from(rows))));
            w.set_active_nav("album-detail".into());
        });
    }

    // Step A: Open artist detail screen
    {
        let weak = window.as_weak();
        let lib = Rc::clone(&library);
        window.on_open_artist(move |artist_index| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let borrowed = lib.borrow();
            if artist_index < 0 {
                return;
            }
            let Some(artist) = borrowed.artists.get(artist_index as usize) else {
                return;
            };
            let rows = build_song_rows_for_indices(&borrowed.songs, &artist.song_indices);
            w.set_selected_artist_name(artist.name.as_str().into());
            w.set_selected_artist_songs(ModelRc::from(Rc::new(VecModel::from(rows))));
            w.set_active_nav("artist-detail".into());
        });
    }

    // Step A / v4.1: Live sidebar search across title, artist, and album (case-insensitive).
    // Remembers the screen active before Search so clearing returns there.
    {
        let weak = window.as_weak();
        let lib = Rc::clone(&library);
        let prev_nav = Rc::clone(&prev_nav_before_search);
        window.on_search_changed(move |query| {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let q = query.to_string();
            if q.trim().is_empty() {
                w.set_search_results(ModelRc::from(Rc::new(VecModel::<SongRowItem>::default())));
                if w.get_active_nav().as_str() == "search" {
                    let target = prev_nav.borrow().clone();
                    let restore = if target.is_empty() || target == "search" {
                        "home"
                    } else {
                        target.as_str()
                    };
                    w.set_active_nav(restore.into());
                }
                return;
            }

            let current_nav = w.get_active_nav().to_string();
            if current_nav != "search" {
                *prev_nav.borrow_mut() = current_nav;
            }

            let borrowed = lib.borrow();
            let indices = borrowed.search_indices(&q);
            let rows = build_song_rows_for_indices(&borrowed.songs, &indices);
            w.set_search_results(ModelRc::from(Rc::new(VecModel::from(rows))));
            w.set_active_nav("search".into());
        });
    }

    {
        let eng = Rc::clone(&engine);
        window.on_toggle_play_pause(move || eng.toggle_play_pause());
    }
    {
        let eng = Rc::clone(&engine);
        window.on_prev_track(move || eng.previous());
    }
    {
        let eng = Rc::clone(&engine);
        window.on_next_track(move || eng.next());
    }
    {
        let eng = Rc::clone(&engine);
        window.on_toggle_shuffle(move || eng.toggle_shuffle());
    }
    {
        let eng = Rc::clone(&engine);
        window.on_cycle_repeat(move || eng.cycle_repeat());
    }
    {
        let eng = Rc::clone(&engine);
        let dur = Rc::clone(&last_duration);
        window.on_seek_changed(move |ratio| {
            let total = dur.get();
            if total > 0.0 {
                eng.seek((ratio.clamp(0.0, 1.0) as f64) * total);
            }
        });
    }
    {
        let eng = Rc::clone(&engine);
        window.on_volume_changed(move |vol| eng.set_volume(vol));
    }
    {
        let eng = Rc::clone(&engine);
        window.on_toggle_mute(move || eng.toggle_mute());
    }
    {
        let weak = window.as_weak();
        let dismissed = Rc::clone(&dismissed_error);
        window.on_dismiss_error(move || {
            if let Some(w) = weak.upgrade() {
                let current = w.get_error_message().to_string();
                *dismissed.borrow_mut() = if current.is_empty() {
                    None
                } else {
                    Some(current)
                };
                w.set_error_message("".into());
            }
        });
    }
    {
        let weak = window.as_weak();
        window.on_open_now_playing(move || {
            if let Some(w) = weak.upgrade() {
                w.set_active_nav("now-playing".into());
            }
        });
    }
    {
        let weak = window.as_weak();
        window.on_toggle_lyrics(move || {
            if let Some(w) = weak.upgrade() {
                w.set_active_nav("now-playing".into());
            }
        });
    }

    // Poll PlaybackEngine snapshot at 5 Hz to keep CPU and RAM usage low.
    let ui_timer = Timer::default();
    {
        let weak = window.as_weak();
        let eng = Rc::clone(&engine);
        let dur_cell = Rc::clone(&last_duration);
        let dismissed = Rc::clone(&dismissed_error);

        ui_timer.start(TimerMode::Repeated, Duration::from_millis(200), move || {
            let Some(w) = weak.upgrade() else {
                return;
            };

            let snap = eng.snapshot();
            dur_cell.set(snap.duration_secs);

            if let Some(track) = snap.current_track {
                w.set_current_title(decode_html_entities(&track.title).into());
                w.set_current_artist(decode_html_entities(&track.artist).into());
            } else {
                w.set_current_title("".into());
                w.set_current_artist("".into());
            }

            w.set_is_playing(snap.status == PlaybackStatus::Playing);
            w.set_shuffle_on(snap.shuffle);
            w.set_repeat_mode(match snap.repeat {
                RepeatMode::Off => 0,
                RepeatMode::All => 1,
                RepeatMode::One => 2,
            });
            w.set_volume(snap.volume);
            w.set_muted(snap.muted);

            let progress = if snap.duration_secs > 0.0 {
                (snap.position_secs / snap.duration_secs).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            w.set_progress(progress);
            w.set_elapsed_text(format_time(snap.position_secs).into());
            w.set_total_text(format_time(snap.duration_secs).into());

            match snap.last_error {
                Some(err) => {
                    if dismissed.borrow().as_deref() != Some(err.as_str()) {
                        *dismissed.borrow_mut() = None;
                        w.set_error_message(err.into());
                    }
                }
                None => {
                    *dismissed.borrow_mut() = None;
                }
            }
        });
    }

    window.run()
}

fn apply_state_to_ui(window: &BeatsWindow, state: &AppState) {
    let dark_mode = state.theme == ThemeMode::Dark;
    let match_art = state.accent_mode == AccentMode::MatchAlbumArt;
    let fixed_index = state.accent_fixed_index.min(MAX_ACCENT_INDEX) as i32;

    let theme = window.global::<Theme>();
    theme.set_dark_mode(dark_mode);
    theme.set_match_album_art(match_art);
    theme.set_fixed_accent_index(fixed_index);
    window.invoke_sync_palette();

    window.set_match_album_art(match_art);
    window.set_selected_swatch(fixed_index);
    window.set_lyrics_font_style(state.lyrics_font_style.min(MAX_FONT_STYLE_INDEX) as i32);
    window.set_lyrics_font_percent(
        state
            .lyrics_font_percent
            .clamp(MIN_FONT_PERCENT, MAX_FONT_PERCENT) as i32,
    );
    window.set_music_folder(state.music_folder.as_str().into());
    window.set_lyrics_folder(state.lyrics_folder.as_str().into());
}

fn refresh_music_folder(
    window: &BeatsWindow,
    library: &Rc<RefCell<Library>>,
    engine: &Rc<PlaybackEngine>,
    folder: &str,
) {
    if folder.is_empty() {
        *library.borrow_mut() = Library::default();
        window.set_music_folder_missing(false);
        window.set_music_count(0);
        window.set_song_count(0);
        window.set_album_count(0);
        window.set_scanned_files(0);
        window.set_unreadable_count(0);
        window.set_no_tag_count(0);
        window.set_empty_title_count(0);
        window.set_unreadable_paths(ModelRc::from(Rc::new(VecModel::<SharedString>::default())));
        clear_library_models(window);
        return;
    }

    let scanned = Library::scan(Path::new(folder));
    if !scanned.exists {
        // Keep the saved path and existing in-memory library; only show the warning.
        window.set_music_folder_missing(true);
        return;
    }

    eprintln!(
        "Beats scan: scanned={}, readable={}, open/read_errors={}, no_tag={}, empty_title={}",
        scanned.scanned_files,
        scanned.songs.len(),
        scanned.unreadable_count,
        scanned.no_tag_count,
        scanned.empty_title_count
    );
    if scanned.unreadable_count > 0 {
        eprintln!(
            "Beats: skipped {} unreadable file(s) (first {}): {:?}",
            scanned.unreadable_count,
            scanned.unreadable_paths.len(),
            scanned.unreadable_paths
        );
    }

    let bad_paths: Vec<SharedString> = scanned
        .unreadable_paths
        .iter()
        .map(|p| p.as_str().into())
        .collect();

    window.set_music_folder_missing(false);
    window.set_music_count(scanned.songs.len() as i32);
    window.set_song_count(scanned.songs.len() as i32);
    window.set_album_count(scanned.albums.len() as i32);
    window.set_scanned_files(scanned.scanned_files as i32);
    window.set_unreadable_count(scanned.unreadable_count as i32);
    window.set_no_tag_count(scanned.no_tag_count as i32);
    window.set_empty_title_count(scanned.empty_title_count as i32);
    window.set_unreadable_paths(ModelRc::from(Rc::new(VecModel::from(bad_paths))));

    let all_song_rows: Vec<SongRowItem> = scanned
        .songs
        .iter()
        .enumerate()
        .map(|(idx, song)| song_to_row(idx, song))
        .collect();
    let album_rows = build_album_rows(&scanned);
    let artist_rows: Vec<ArtistRowItem> = scanned
        .artists
        .iter()
        .enumerate()
        .map(|(idx, artist)| ArtistRowItem {
            index: idx as i32,
            name: artist.name.as_str().into(),
            song_count: artist.song_indices.len() as i32,
        })
        .collect();
    let home_albums: Vec<AlbumCardData> = scanned
        .albums
        .iter()
        .take(12)
        .enumerate()
        .map(|(idx, album)| AlbumCardData {
            id: idx as i32,
            title: album.title.as_str().into(),
            artist: album.artist.as_str().into(),
            cover: Default::default(),
            has_cover: false,
        })
        .collect();

    window.set_songs_rows(ModelRc::from(Rc::new(VecModel::from(all_song_rows))));
    window.set_album_rows(ModelRc::from(Rc::new(VecModel::from(album_rows))));
    window.set_artist_rows(ModelRc::from(Rc::new(VecModel::from(artist_rows))));
    window.set_albums(ModelRc::from(Rc::new(VecModel::from(home_albums))));

    let current_query = window.get_search_query().to_string();
    if !current_query.trim().is_empty() {
        let indices = scanned.search_indices(&current_query);
        let rows = build_song_rows_for_indices(&scanned.songs, &indices);
        window.set_search_results(ModelRc::from(Rc::new(VecModel::from(rows))));
    }

    engine.set_queue(build_queue(&scanned.songs));
    *library.borrow_mut() = scanned;
}

fn clear_library_models(window: &BeatsWindow) {
    window.set_songs_rows(ModelRc::from(Rc::new(VecModel::<SongRowItem>::default())));
    window.set_album_rows(ModelRc::from(Rc::new(VecModel::<AlbumRowFour>::default())));
    window.set_artist_rows(ModelRc::from(Rc::new(VecModel::<ArtistRowItem>::default())));
    window.set_albums(ModelRc::from(Rc::new(VecModel::<AlbumCardData>::default())));
    window.set_selected_album_songs(ModelRc::from(Rc::new(VecModel::<SongRowItem>::default())));
    window.set_selected_artist_songs(ModelRc::from(Rc::new(VecModel::<SongRowItem>::default())));
    window.set_search_results(ModelRc::from(Rc::new(VecModel::<SongRowItem>::default())));
}

fn song_to_row(idx: usize, song: &SongRecord) -> SongRowItem {
    SongRowItem {
        index: idx as i32,
        title: song.title.as_str().into(),
        artist: song.artist.as_str().into(),
        album: song.album.as_str().into(),
        duration: format_time(song.duration_secs as f64).into(),
    }
}

fn build_song_rows_for_indices(songs: &[SongRecord], indices: &[usize]) -> Vec<SongRowItem> {
    indices
        .iter()
        .filter_map(|&idx| songs.get(idx).map(|song| song_to_row(idx, song)))
        .collect()
}

fn build_album_rows(library: &Library) -> Vec<AlbumRowFour> {
    let empty = AlbumGridItem {
        index: -1,
        title: "".into(),
        artist: "".into(),
        song_count: 0,
    };

    library
        .albums
        .chunks(4)
        .enumerate()
        .map(|(chunk_idx, chunk)| {
            let base = chunk_idx * 4;
            let make = |offset: usize| -> (bool, AlbumGridItem) {
                match chunk.get(offset) {
                    Some(album) => (
                        true,
                        AlbumGridItem {
                            index: (base + offset) as i32,
                            title: album.title.as_str().into(),
                            artist: album.artist.as_str().into(),
                            song_count: album.song_indices.len() as i32,
                        },
                    ),
                    None => (false, empty.clone()),
                }
            };
            let (has_0, item_0) = make(0);
            let (has_1, item_1) = make(1);
            let (has_2, item_2) = make(2);
            let (has_3, item_3) = make(3);
            AlbumRowFour {
                has_0,
                item_0,
                has_1,
                item_1,
                has_2,
                item_2,
                has_3,
                item_3,
            }
        })
        .collect()
}

fn build_queue(songs: &[SongRecord]) -> Vec<TrackInfo> {
    songs
        .iter()
        .map(|s| TrackInfo {
            path: s.path.clone(),
            title: s.title.clone(),
            artist: s.artist.clone(),
            duration_secs: s.duration_secs,
            external_file: false,
        })
        .collect()
}

fn refresh_lyrics_folder(window: &BeatsWindow, folder: &str) {
    if folder.is_empty() {
        window.set_lyrics_folder_missing(false);
        window.set_lyrics_count(0);
        return;
    }

    let result = scan_lyrics_folder(Path::new(folder));
    if result.exists {
        window.set_lyrics_folder_missing(false);
        window.set_lyrics_count(result.count as i32);
    } else {
        // Keep the saved path and existing in-memory count; only show the warning.
        window.set_lyrics_folder_missing(true);
    }
}

fn pick_folder(title: &str, current: &str) -> Option<PathBuf> {
    let mut dialog = FileDialog::new().set_title(title);
    if !current.is_empty() {
        let existing = Path::new(current);
        if existing.is_dir() {
            dialog = dialog.set_directory(existing);
        }
    }
    dialog.pick_folder()
}

fn absolute_display_path(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    abs.to_string_lossy().into_owned()
}

fn save_state_or_banner(window: &BeatsWindow, state: &AppState) {
    if let Err(err) = state.save() {
        window.set_error_message(format!("Could not save settings: {err}").into());
    }
}
