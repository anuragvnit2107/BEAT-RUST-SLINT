#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod playback;
mod text;

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use slint::{ComponentHandle, Timer, TimerMode};

use playback::{format_time, PlaybackEngine, PlaybackStatus, RepeatMode};
use text::decode_html_entities;

slint::include_modules!();

fn main() -> Result<(), slint::PlatformError> {
    let window = BeatsWindow::new()?;
    let engine = Rc::new(PlaybackEngine::new());
    let last_duration = Rc::new(Cell::new(0.0f64));
    let dismissed_error: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));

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
