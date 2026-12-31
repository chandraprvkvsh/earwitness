//! What the app does outside of its window: the tray, the question "Record?" and telling the page about changes.

use crate::api::Recording;
use crate::{App, commands};
use ew_capture::{MicApp, MicWatcher};
use ew_core::recording::{self, supported};
use ew_core::work::{self, Kick};
use ew_core::{Library, escaped, settings};
use ew_types::brand::NAME;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};
use tauri::image::Image;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Emitter, Manager, Wry};

const TICK: Duration = Duration::from_secs(1);

struct Tray {
    icon: TrayIcon,
    state: MenuItem<Wry>,
    record: MenuItem<Wry>,
    stop: MenuItem<Wry>,
    mute: CheckMenuItem<Wry>,
    quit: MenuItem<Wry>,
    /// What it shows now, because every change is a message to the desktop.
    shown: Mutex<Option<(String, Look)>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Look {
    Idle,
    Recording,
    Muted,
    /// Something needs the user: a track is not recorded, or the recording was cut off.
    Trouble,
}

pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

/// Show a screen of the page.
fn go(app: &AppHandle, where_to: &str) {
    show(app);
    let _ = app.emit("go", where_to);
}

pub fn has_tray(app: &AppHandle) -> bool {
    app.try_state::<Tray>().is_some()
}

pub fn start(app: &AppHandle) {
    // Otherwise the first notification can ask the user where some application is.
    #[cfg(target_os = "macos")]
    let _ = notify_rust::set_application(&app.config().identifier);
    match tray(app) {
        Ok(tray) => {
            app.manage(tray);
        }
        // Closing the window then ends the app.
        Err(e) => eprintln!("warning: no tray icon: {e}"),
    }
    let watched = app.clone();
    std::thread::spawn(move || {
        catch_up(&watched.state::<App>().root, work::start_in_background);
        watch(&watched);
    });
    if supported() {
        let asking = app.clone();
        let mut asker = Asker::default();
        app.manage(MicWatcher::start(move |apps| {
            let root = &asking.state::<App>().root;
            let Ok(s) = settings::load(root) else { return };
            let busy = recording::current().map_or(true, |c| c.is_some());
            let wanted = s.ask_to_record && !busy;
            if let Some(app) = asker.look(&apps, Instant::now(), wanted, &s.ignored_apps) {
                ask(&asking, app);
            }
        }));
    }
}

pub fn stop(app: &AppHandle) {
    if let Some(watcher) = app.try_state::<MicWatcher>() {
        watcher.stop();
    }
}

/// Finish what a crash may have left: deletions first of all. Then go on with transcripts and notes that wait, which
/// nothing else would do before the next recording.
fn catch_up(root: &Path, start: impl FnOnce(&Path, bool) -> Kick) {
    // Looking must not make the directory of someone who has never recorded.
    if !root.join(ew_core::DB_FILE).exists() && !root.join("meetings").exists() {
        return;
    }
    let done = Library::open(root)
        .map_err(Into::into)
        .and_then(|mut library| {
            let live = recording::live()?;
            recording::catch_up(&mut library, None, live.as_deref(), false)
        });
    match done {
        Ok(errors) => {
            for (id, e) in errors {
                eprintln!("warning: meeting {id}: {e}");
            }
        }
        Err(e) => eprintln!("warning: {e}"),
    }
    if let Err(e) = commands::kick_with(root, start) {
        eprintln!("warning: {}", e.message);
    }
}

/// Changes whenever something is written, also by the recorder's stop, the job runner and the command line.
fn stamp(root: &Path) -> [Option<(SystemTime, u64)>; 2] {
    ["", "-wal"].map(|end| {
        let m = std::fs::metadata(root.join(format!("{}{end}", ew_core::DB_FILE))).ok()?;
        Some((m.modified().ok()?, m.len()))
    })
}

fn watch(app: &AppHandle) {
    let root = app.state::<App>().root.clone();
    let mut old = stamp(&root);
    loop {
        refresh(app);
        let new = stamp(&root);
        if new != old {
            old = new;
            let _ = app.emit("changed", ());
        }
        std::thread::sleep(TICK);
    }
}

/// Bring the tray and the page up to date with the recorder.
pub fn refresh(app: &AppHandle) {
    // An error means that systemd does not answer; the last known state stays.
    let Ok(now) = commands::now_recording(app) else {
        return;
    };
    if let Some(tray) = app.try_state::<Tray>() {
        tray.set(now.as_ref());
    }
    let state = app.state::<App>();
    for what in news(
        &mut state.warned.lock().unwrap_or_else(|e| e.into_inner()),
        now.as_ref(),
        Instant::now(),
    ) {
        notify(&format!("Check the recording: {what}."));
    }
    let mut last = state.told.lock().unwrap_or_else(|e| e.into_inner());
    if *last != now {
        let _ = app.emit("recording", &now);
        *last = now;
    }
}

/// What a warning of the recorders means, without the seconds that change all the time. `None`: nothing to act on.
fn problem(warning: &str) -> Option<&'static str> {
    let (track, rest) = warning.split_once(": ").unwrap_or(("", warning));
    Some(match (track, rest) {
        ("video", r) if r.starts_with("not recording yet") => return None,
        ("mic", r) if r.starts_with("silent for") => "your microphone is silent",
        ("remote", r) if r.starts_with("silent for") => "nothing is heard from the others",
        _ if warning.contains("disk space") => "the disk is nearly full",
        ("mic", _) => "your microphone is not being recorded",
        ("remote", _) => "the others are not being recorded",
        ("video", _) => "the screen is not being recorded",
        _ => "something is wrong with the recording",
    })
}

fn problems(now: &Recording) -> impl Iterator<Item = &'static str> {
    now.warnings.iter().filter_map(|w| problem(w))
}

/// A problem that is shorter than this is not worth a notification. A recorder that is started again, or one that stops, looks
/// like one for a moment.
const LASTS: Duration = Duration::from_secs(10);

/// A told problem that has been gone this long is forgotten: if it comes back, it is news again.
const FORGET: Duration = Duration::from_secs(180);

pub struct Seen {
    since: Instant,
    last: Instant,
    told: bool,
}

/// By meeting and problem.
pub type Warned = HashMap<(String, &'static str), Seen>;

/// Problems to tell about, each once while it lasts: the window may be hidden for the whole meeting.
fn news(seen: &mut Warned, now: Option<&Recording>, at: Instant) -> Vec<&'static str> {
    // What was told is kept while it is away for a moment. One that went before it was told begins anew.
    let kept = |s: &Seen| s.told && at.duration_since(s.last) < FORGET;
    let Some(now) = now else {
        seen.retain(|_, s| kept(s));
        return Vec::new();
    };
    let mut all: Vec<&'static str> = problems(now).collect();
    if now.phase == "cut_off" {
        all.push("the recording was cut off");
    }
    seen.retain(|(id, what), s| (*id == now.id && all.contains(what)) || kept(s));
    all.retain(|what| {
        let s = seen.entry((now.id.clone(), what)).or_insert(Seen {
            since: at,
            last: at,
            told: false,
        });
        s.last = at;
        let tell = !s.told && at.duration_since(s.since) >= LASTS;
        s.told |= tell;
        tell
    });
    all
}

fn describe(now: Option<&Recording>) -> (String, Look) {
    let Some(now) = now else {
        return ("Not recording".into(), Look::Idle);
    };
    match now.phase {
        "starting" => ("Starting the recording...".into(), Look::Idle),
        "finishing" => ("Finishing the recording...".into(), Look::Idle),
        "cut_off" => (
            "The recording was cut off. Stop it to save it".into(),
            Look::Trouble,
        ),
        // Whole minutes, so that the menu is not rebuilt every second.
        _ => {
            let time = match (now.seconds / 3600, now.seconds / 60 % 60) {
                (0, 0) => String::new(),
                (0, m) => format!(" for {m} min"),
                (h, m) => format!(" for {h} h {m} min"),
            };
            let muted = if now.muted { ", you are muted" } else { "" };
            let text = format!("Recording{time}{muted}");
            match problems(now).next() {
                Some(what) => (format!("{text}. Check: {what}"), Look::Trouble),
                None if now.muted => (text, Look::Muted),
                None => (text, Look::Recording),
            }
        }
    }
}

impl Tray {
    fn set(&self, now: Option<&Recording>) {
        let new = describe(now);
        let mut shown = self.shown.lock().unwrap_or_else(|e| e.into_inner());
        if shown.as_ref() == Some(&new) {
            return;
        }
        let (text, look) = &new;
        let live = now.is_some_and(|n| n.phase == "recording");
        let _ = self.icon.set_icon(Some(icon(*look)));
        // Linux shows no tooltip.
        let _ = self.icon.set_tooltip(Some(format!("{NAME}: {text}")));
        let _ = self.state.set_text(text);
        let _ = self.record.set_enabled(now.is_none() && supported());
        let starting = now.is_some_and(|n| n.phase == "starting");
        let _ = self
            .stop
            .set_enabled(live || starting || *look == Look::Trouble);
        let _ = self.stop.set_text(if starting {
            "Cancel the start"
        } else {
            "Stop and save"
        });
        let _ = self.mute.set_enabled(live);
        let _ = self.mute.set_checked(live && now.is_some_and(|n| n.muted));
        let _ = self.quit.set_text(if live {
            "Quit (the recording goes on)"
        } else {
            "Quit"
        });
        *shown = Some(new);
    }
}

fn tray(app: &AppHandle) -> tauri::Result<Tray> {
    let item = |id: &str, text: &str, on: bool| MenuItem::with_id(app, id, text, on, None::<&str>);
    let state = item("state", "Not recording", false)?;
    let record = item("record", "Record a meeting...", supported())?;
    let stop = item("stop", "Stop and save", false)?;
    let mute = CheckMenuItem::with_id(
        app,
        "mute",
        "Mute my microphone",
        false,
        false,
        None::<&str>,
    )?;
    let open = item("open", &format!("Open {NAME}"), true)?;
    let quit = item("quit", "Quit", true)?;
    let line = PredefinedMenuItem::separator(app)?;
    let menu = Menu::with_items(
        app,
        &[&state, &line, &record, &stop, &mute, &line, &open, &quit],
    )?;
    let icon = TrayIconBuilder::with_id("main")
        .icon(icon(Look::Idle))
        .menu(&menu)
        .on_menu_event(|app, event| match event.id().as_ref() {
            // Opens the screen where the user confirms that everyone knows. The tray never starts a recording.
            "record" => go(app, "/record"),
            "open" => show(app),
            "quit" => app.exit(0),
            "stop" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    let root = app.state::<App>().root.clone();
                    match commands::stop_now(&app, &root) {
                        Ok(_) => go(&app, "/record"),
                        Err(e) => trouble(&app, &e.message),
                    }
                    refresh(&app);
                });
            }
            "mute" => {
                let app = app.clone();
                std::thread::spawn(move || {
                    let muted = commands::now_recording(&app)
                        .ok()
                        .flatten()
                        .is_some_and(|r| r.muted);
                    let done = recording::mute(!muted);
                    // The desktop has flipped the tick by itself. Show what is true.
                    if let Some(tray) = app.try_state::<Tray>() {
                        let now = done.as_ref().map_or(muted, |s| s.mic_muted);
                        let _ = tray.mute.set_checked(now);
                    }
                    if let Err(e) = done {
                        trouble(&app, &e.to_string());
                    }
                    refresh(&app);
                });
            }
            _ => {}
        })
        .build(app)?;
    Ok(Tray {
        icon,
        state,
        record,
        stop,
        mute,
        quit,
        shown: Mutex::new(None),
    })
}

/// As people write it, from what GNOME keeps, such as `'<Super><Shift>m'`. `None` if no key is set.
fn key_name(kept: &str) -> Option<String> {
    let kept = kept.trim().trim_matches('\'');
    let (modifiers, key) = kept.rsplit_once('>').unwrap_or(("", kept));
    if key.is_empty() {
        return None;
    }
    let mut names: Vec<String> = modifiers
        .split(['<', '>'])
        .filter(|m| !m.is_empty())
        .map(|m| match m {
            "Primary" | "Control" => "Ctrl".into(),
            m => m.into(),
        })
        .collect();
    names.push(match key.len() {
        1 => key.to_uppercase(),
        _ => key.into(),
    });
    Some(names.join("+"))
}

/// The user may have changed or removed the shortcut in the desktop's settings, so ask there.
pub fn mute_key() -> Option<String> {
    const KEYS: &str = "org.gnome.settings-daemon.plugins.media-keys";
    // The same as in scripts/install-common.sh.
    const PATH: &str =
        "/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/earwitness-mute/";
    if !cfg!(target_os = "linux") {
        return None;
    }
    let get = |schema: &str, key: &str| {
        let out = std::process::Command::new("gsettings")
            .args(["get", schema, key])
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    get(KEYS, "custom-keybindings").filter(|all| all.contains(&format!("'{PATH}'")))?;
    key_name(&get(
        &format!("{KEYS}.custom-keybinding:{PATH}"),
        "binding",
    )?)
}

/// Something asked for in the tray went wrong. The window may be hidden, so say it as a notification too.
fn trouble(app: &AppHandle, what: &str) {
    let _ = app.emit("trouble", what);
    notify(what);
}

fn notify(what: &str) {
    let _ = notify_rust::Notification::new()
        .appname(NAME)
        .summary(NAME)
        .body(&escaped(what))
        .show();
}

/// Decides when to ask. A call uses the microphone and plays sound; a dictation tool only listens.
#[derive(Default)]
struct Asker {
    /// Programs that need no question now, and when each left the microphone. `None`: it is still there.
    known: HashMap<String, Option<Instant>>,
}

impl Asker {
    /// Call apps let go of the microphone for a while when the user is muted. That is still the same call.
    const SAME_CALL: Duration = Duration::from_secs(120);

    fn look(
        &mut self,
        apps: &[MicApp],
        now: Instant,
        wanted: bool,
        ignored: &[String],
    ) -> Option<MicApp> {
        self.known
            .retain(|_, left| left.is_none_or(|t| now.duration_since(t) < Self::SAME_CALL));
        for (key, left) in &mut self.known {
            if apps.iter().any(|a| a.key == *key) {
                *left = None;
            } else {
                left.get_or_insert(now);
            }
        }
        let new = apps
            .iter()
            .find(|a| a.plays && !ignored.contains(&a.key) && !self.known.contains_key(&a.key))?;
        // Also when nothing is asked: a call that is recorded needs no question when the recording ends.
        self.known.insert(new.key.clone(), None);
        wanted.then(|| new.clone())
    }
}

/// Ask "Record?". Yes only opens the screen where the recording is confirmed.
fn ask(app: &AppHandle, who: MicApp) {
    let app = app.clone();
    std::thread::spawn(move || {
        let mut note = notify_rust::Notification::new();
        note.appname(NAME)
            .summary("Record this call?")
            .body(&format!(
                "{} is using your microphone. Nothing is recorded until you confirm.",
                escaped(&who.name)
            ));
        #[cfg(target_os = "linux")]
        {
            note.action("default", "Open")
                .action("record", "Record...")
                .action("never", "Never for this app")
                .timeout(notify_rust::Timeout::Milliseconds(20_000));
            let Ok(shown) = note.show() else { return };
            shown.wait_for_action(|action| match action {
                "default" | "record" => go(&app, "/record"),
                "never" => {
                    if let Err(e) = commands::ignore(&app.state::<App>().root, &who.key) {
                        trouble(&app, &e.message);
                    }
                }
                _ => {}
            });
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (note.show(), &app);
        }
    });
}

/// The tray icon, drawn here: bars of sound, with a dot that says what goes on.
fn icon(look: Look) -> Image<'static> {
    const SIZE: usize = 64;
    let bars = [(8, 12), (20, 22), (32, 30), (44, 18), (56, 9)];
    // The menu bar of a Mac can be light or dark, so there a grey that is seen on both.
    let (full, faint) = if cfg!(target_os = "macos") {
        ([128, 132, 130], [176, 180, 178])
    } else {
        ([222, 226, 224], [150, 156, 153])
    };
    let (bar, dot): ([u8; 3], Option<[u8; 3]>) = match look {
        Look::Idle => (full, None),
        Look::Recording => (full, Some([232, 62, 62])),
        Look::Muted => (faint, Some([232, 62, 62])),
        Look::Trouble => (full, Some([242, 170, 40])),
    };
    let mut pixels = vec![0; SIZE * SIZE * 4];
    for (i, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        let (x, y) = ((i % SIZE) as f32 + 0.5, (i / SIZE) as f32 + 0.5);
        // How much of the pixel is inside, from the distance to the edge.
        let inside = |distance: f32| (0.5 - distance).clamp(0.0, 1.0);
        let mut alpha: f32 = 0.0;
        for (at, half) in bars {
            let dy = ((y - 32.0).abs() - (half as f32 - 3.5)).max(0.0);
            alpha = alpha.max(inside((x - at as f32).hypot(dy) - 3.5));
        }
        let mut colour = bar;
        if let Some(dot) = dot {
            let distance = (x - 48.0).hypot(y - 48.0);
            alpha *= 1.0 - inside(distance - 17.0);
            let on = inside(distance - 13.0);
            if on > 0.0 {
                (colour, alpha) = (dot, on);
            }
        }
        pixel[..3].copy_from_slice(&colour);
        pixel[3] = (alpha * 255.0) as u8;
    }
    Image::new_owned(pixels, SIZE as u32, SIZE as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app(key: &str, plays: bool) -> MicApp {
        MicApp {
            key: key.into(),
            name: key.into(),
            plays,
        }
    }

    #[test]
    fn asks_once_per_call_and_never_about_dictation() {
        let begun = Instant::now();
        let at = |s| begun + Duration::from_secs(s);
        let mut asker = Asker::default();
        let mut look = |apps: &[MicApp], s| {
            asker
                .look(apps, at(s), true, &["ignored".into()])
                .map(|a| a.key)
        };
        assert_eq!(
            look(&[app("dictate", false), app("ignored", true)], 0),
            None
        );
        // The microphone is tried in the lobby first; the call plays sound later.
        assert_eq!(look(&[app("meet", false)], 1), None);
        assert_eq!(look(&[app("meet", true)], 5), Some("meet".into()));
        // Nothing changes for an hour, then something does.
        assert_eq!(look(&[app("meet", true)], 3600), None);
        // Muted for a minute.
        assert_eq!(look(&[], 3700), None);
        assert_eq!(look(&[app("meet", true)], 3770), None);
        // The next call.
        assert_eq!(look(&[], 3800), None);
        assert_eq!(look(&[app("meet", true)], 4500), Some("meet".into()));
    }

    #[test]
    fn a_call_that_is_being_recorded_is_not_asked_about_later() {
        let now = Instant::now();
        let mut asker = Asker::default();
        assert_eq!(asker.look(&[app("meet", true)], now, false, &[]), None);
        let later = now + Duration::from_secs(60);
        assert_eq!(asker.look(&[app("meet", true)], later, true, &[]), None);
    }

    #[test]
    fn keys_are_written_as_people_do() {
        let of = |kept| key_name(kept);
        assert_eq!(of("'<Super><Shift>m'\n").as_deref(), Some("Super+Shift+M"));
        assert_eq!(of("'<Primary>F9'").as_deref(), Some("Ctrl+F9"));
        assert_eq!(
            of("'XF86AudioMicMute'").as_deref(),
            Some("XF86AudioMicMute")
        );
        assert_eq!(of("''"), None);
    }

    #[test]
    fn the_tray_tells_the_time_in_words() {
        let of = |seconds, muted| {
            let now = Recording {
                id: String::new(),
                phase: "recording",
                video: false,
                seconds,
                muted,
                tracks: Vec::new(),
                warnings: Vec::new(),
            };
            describe(Some(&now)).0
        };
        assert_eq!(of(59, false), "Recording");
        assert_eq!(of(65 * 60, false), "Recording for 1 h 5 min");
        assert_eq!(of(5 * 60 + 59, true), "Recording for 5 min, you are muted");
    }

    #[test]
    fn a_hidden_window_still_hears_of_a_track_that_fails() {
        let mut now = Recording {
            id: "a".into(),
            phase: "recording",
            video: true,
            seconds: 5 * 60,
            muted: false,
            tracks: Vec::new(),
            warnings: vec!["video: not recording yet".into()],
        };
        let mut seen = Warned::new();
        let begun = Instant::now();
        let mut at =
            |now: &Recording, s| news(&mut seen, Some(now), begun + Duration::from_secs(s));
        assert_eq!(describe(Some(&now)).1, Look::Recording);
        assert!(at(&now, 0).is_empty() && at(&now, 60).is_empty());
        now.warnings = vec!["mic: not recording, retrying".into()];
        let (text, look) = describe(Some(&now));
        assert_eq!(look, Look::Trouble);
        assert_eq!(
            text,
            "Recording for 5 min. Check: your microphone is not being recorded"
        );
        assert!(at(&now, 100).is_empty(), "it may pass");
        assert_eq!(at(&now, 110), ["your microphone is not being recorded"]);
        assert!(at(&now, 500).is_empty(), "once is enough");
        // The seconds go up: still the same problem.
        now.warnings = vec!["remote: silent for 61 s".into()];
        assert!(at(&now, 600).is_empty());
        now.warnings = vec!["remote: silent for 71 s".into()];
        assert_eq!(at(&now, 610), ["nothing is heard from the others"]);
        // Gone before it was told: it starts over.
        now.phase = "cut_off";
        now.warnings.clear();
        assert!(at(&now, 700).is_empty());
        now.phase = "recording";
        assert!(at(&now, 705).is_empty());
        now.phase = "cut_off";
        assert!(at(&now, 712).is_empty());
        assert_eq!(at(&now, 722), ["the recording was cut off"]);
    }

    #[test]
    fn a_problem_that_comes_back_after_a_while_is_told_again() {
        let failing = |warnings: &[&str]| Recording {
            id: "a".into(),
            phase: "recording",
            video: false,
            seconds: 0,
            muted: false,
            tracks: Vec::new(),
            warnings: warnings.iter().map(|w| (*w).into()).collect(),
        };
        let (bad, good) = (failing(&["mic: not recording, retrying"]), failing(&[]));
        let mut seen = Warned::new();
        let begun = Instant::now();
        let mut at =
            |now: &Recording, s| news(&mut seen, Some(now), begun + Duration::from_secs(s));
        assert!(at(&bad, 0).is_empty());
        assert_eq!(at(&bad, 10).len(), 1);
        // Gone for a moment: the same trouble.
        assert!(at(&good, 20).is_empty() && at(&bad, 100).is_empty() && at(&bad, 120).is_empty());
        // Gone for minutes, then it fails for real.
        assert!(at(&good, 200).is_empty() && at(&good, 400).is_empty());
        assert!(at(&bad, 401).is_empty(), "it may pass");
        assert_eq!(at(&bad, 411).len(), 1);
    }

    #[test]
    fn opening_the_app_goes_on_with_what_waits() {
        // Needs to know that nothing is recorded, which a computer without a runtime directory cannot say.
        if !matches!(recording::live(), Ok(None)) {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("data");
        let (_, dir) = ew_core::prepare(&root, None, false).unwrap();
        std::fs::create_dir_all(dir.join("parts/001")).unwrap();
        std::fs::write(dir.join("parts/001/mic.flac"), b"sound").unwrap();
        let started = |root: &Path| {
            let mut started = false;
            catch_up(root, |_, _| {
                started = true;
                Kick::Started
            });
            started
        };
        assert!(started(&root));
    }

    #[test]
    fn names_of_programs_are_only_text() {
        assert_eq!(escaped("<b>a</b>&\n"), "&lt;b&gt;a&lt;/b&gt;&amp; ");
    }

    #[test]
    fn the_icon_tells_the_states_apart() {
        let all = [Look::Idle, Look::Recording, Look::Muted, Look::Trouble]
            .map(|l| icon(l).rgba().to_vec());
        for (i, a) in all.iter().enumerate() {
            assert!(all[i + 1..].iter().all(|b| a != b));
        }
    }
}
