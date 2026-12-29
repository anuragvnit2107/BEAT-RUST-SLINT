#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod playback;
mod scanner;
mod state;
mod text;

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use rfd::FileDialog;
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};

use playback::{format_time, PlaybackEngine, PlaybackStatus, RepeatMode};
use scanner::{find_duplicate_groups, format_file_size, scan_lyrics_folder, scan_music_folder};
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

    // Load persisted state and scan saved folders BEFORE the first screen is shown,
    // so the UI never flashes default values.
    let app_state = Rc::new(RefCell::new(AppState::load()));
    apply_state_to_ui(&window, &app_state.borrow());
    refresh_music_folder(&window, &app_state.borrow().music_folder);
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
                w.set_duplicate_status_message("Select a Music Folder first to find duplicates.".into());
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
            refresh_music_folder(&w, &abs_path);
            save_state_or_banner(&w, &s);
        });
    }

    // Settings: Rescan Music Folder (keeps saved path and count if missing)
    {
        let weak = window.as_weak();
        let state = Rc::clone(&app_state);
        window.on_rescan_music_folder(move || {
            let Some(w) = weak.upgrade() else {
                return;
            };
            let folder = state.borrow().music_folder.clone();
            refresh_music_folder(&w, &folder);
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

fn refresh_music_folder(window: &BeatsWindow, folder: &str) {
    if folder.is_empty() {
        window.set_music_folder_missing(false);
        window.set_music_count(0);
        window.set_song_count(0);
        return;
    }

    let result = scan_music_folder(Path::new(folder));
    if result.exists {
        window.set_music_folder_missing(false);
        window.set_music_count(result.count as i32);
        window.set_song_count(result.count as i32);
    } else {
        // Keep the saved path and existing in-memory count; only show the warning.
        window.set_music_folder_missing(true);
    }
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
