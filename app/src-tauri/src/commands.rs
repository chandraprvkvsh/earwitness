//! The commands of the page. Each only passes on to [`crate::api`] or `ew-core`, away from the window's thread.

use crate::api::{self, Fail, Result};
use crate::{App, desk};
use ew_core::markdown::{self, Include};
use ew_core::recording::{self, Start};
use ew_core::work::{self, Kick};
use ew_core::{Can, Category, Error, Level, Library, clean, clip, note, read, settings};
use ew_types::{Track, clock, paths};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::MutexGuard;
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::ipc::Invoke;
use tauri::{AppHandle, Emitter, Manager, State, Wry};
use tauri_plugin_dialog::DialogExt;

pub fn handler() -> Box<dyn Fn(Invoke<Wry>) -> bool + Send + Sync> {
    Box::new(tauri::generate_handler![
        actions,
        activity,
        answers,
        ask,
        check_server,
        choose_env_file,
        delete,
        edit_item,
        export_activity,
        export_clip,
        export_markdown,
        forget_env_file,
        gpus,
        health,
        make_notes,
        media_base,
        meeting,
        meetings,
        models,
        mute,
        mute_key,
        name_speaker,
        process_waiting,
        pull_models,
        recording,
        remove_item,
        save_settings,
        search,
        set_text,
        set_title,
        settings,
        start,
        stop,
        storage,
        transcribe,
        use_gpu,
    ])
}

/// Do something that may wait for the disk, a program or a server.
async fn work<T: Send + 'static>(
    app: AppHandle,
    what: impl FnOnce(&AppHandle, &Path) -> Result<T> + Send + 'static,
) -> Result<T> {
    tauri::async_runtime::spawn_blocking(move || {
        let root = app.state::<App>().root.clone();
        what(&app, &root)
    })
    .await
    .map_err(|e| Fail::new("other", e.to_string()))?
}

/// Note in the activity log that something the user asked for failed. The error is passed on.
fn noted<T, E: Into<Fail>>(
    root: &Path,
    message: &str,
    done: std::result::Result<T, E>,
) -> Result<T> {
    done.map_err(|e| {
        let fail = e.into();
        note(
            root,
            Category::App,
            Level::Error,
            message,
            Some(&fail.message),
        );
        fail
    })
}

/// The meeting that a recorder is writing, as far as that can be told without asking anyone.
fn live_meeting() -> Option<String> {
    recording::current().ok().flatten().map(|c| c.id)
}

#[tauri::command]
async fn activity(app: AppHandle, query: api::Query) -> Result<Vec<api::Entry>> {
    work(app, move |_, root| {
        api::activity(root, &query, live_meeting().as_deref())
    })
    .await
}

#[tauri::command]
async fn export_activity(app: AppHandle, query: api::Query) -> Result<Option<PathBuf>> {
    work(app, move |app, root| {
        let text = api::activity_export(root, query, live_meeting().as_deref())?;
        let Some(path) = save_as(app, "Earwitness activity.txt", ("Text", "txt")) else {
            return Ok(None);
        };
        paths::write_private(&path, text.as_bytes())?;
        Ok(Some(path))
    })
    .await
}

/// Set for as long as this lives. `None` if it was set already.
struct Flag<'a>(&'a AtomicBool);

impl<'a> Flag<'a> {
    fn raise(flag: &'a AtomicBool) -> Option<Self> {
        (!flag.swap(true, Ordering::SeqCst)).then_some(Self(flag))
    }
}

impl Drop for Flag<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[tauri::command]
fn media_base(state: State<'_, App>) -> String {
    state.media.base()
}

#[tauri::command]
async fn meetings(app: AppHandle) -> Result<Vec<api::Meeting>> {
    work(app, |_, root| api::meetings(root)).await
}

#[tauri::command]
async fn search(app: AppHandle, text: String) -> Result<Vec<api::Hit>> {
    work(app, move |_, root| api::search(root, &text)).await
}

#[tauri::command]
async fn meeting(app: AppHandle, id: String) -> Result<api::Page> {
    work(app, move |_, root| api::meeting(root, &id)).await
}

#[tauri::command]
async fn set_title(app: AppHandle, id: String, title: String) -> Result<()> {
    work(app, move |_, root| api::set_title(root, &id, &title)).await
}

#[tauri::command]
async fn set_text(app: AppHandle, segment: i64, text: String) -> Result<()> {
    work(app, move |_, root| api::set_text(root, segment, &text)).await
}

#[tauri::command]
async fn name_speaker(app: AppHandle, id: String, speaker: i64, name: String) -> Result<()> {
    work(app, move |_, root| {
        api::name_speaker(root, &id, speaker, &name)
    })
    .await
}

#[tauri::command]
async fn edit_item(app: AppHandle, item: String, change: api::Change) -> Result<()> {
    work(app, move |_, root| api::edit_item(root, &item, change)).await
}

#[tauri::command]
async fn remove_item(app: AppHandle, item: String) -> Result<()> {
    work(app, move |_, root| api::remove_item(root, &item)).await
}

#[tauri::command]
async fn actions(app: AppHandle) -> Result<Vec<api::Action>> {
    work(app, |_, root| api::actions(root)).await
}

#[tauri::command]
async fn ask(
    app: AppHandle,
    question: String,
    meeting: Option<String>,
) -> Result<Option<api::Answer>> {
    work(app, move |_, root| {
        let done = api::ask(root, &question, meeting.as_deref());
        if let Err(e) = &done
            && e.kind.starts_with("server")
        {
            let message = "Asking the language model server failed";
            note(root, Category::App, Level::Error, message, Some(&e.message));
        }
        done
    })
    .await
}

#[tauri::command]
async fn answers(app: AppHandle) -> Result<Vec<api::Answer>> {
    work(app, |_, root| api::answers(root)).await
}

#[tauri::command]
async fn storage(app: AppHandle) -> Result<api::Storage> {
    work(app, |_, root| api::storage(root)).await
}

#[tauri::command]
async fn delete(app: AppHandle, ids: Vec<String>, scope: String) -> Result<Vec<api::Deleted>> {
    work(app, move |app, root| {
        let scope = api::parse_scope(&scope)?;
        // Nothing may still read the files. The page has closed its player as well, because WebKit keeps a copy of
        // what it plays for as long as the player is there.
        let _closed = app.state::<App>().media.close(&ids);
        let live = recording::live()?;
        let done = api::delete(root, &ids, scope, live.as_deref())?;
        for id in api::gone(&done, scope) {
            recording::forget(id)?;
        }
        Ok(done)
    })
    .await
}

/// What came of asking for background work, for the page.
fn kicked(kick: Kick) -> &'static str {
    match kick {
        Kick::Started | Kick::NotStarted => "started",
        Kick::NoModels => "no_models",
    }
}

/// Start what waits. A runner that is alive already takes it next.
fn kick(root: &Path) -> Result<&'static str> {
    kick_with(root, work::start_in_background)
}

pub(crate) fn kick_with(
    root: &Path,
    start: impl FnOnce(&Path, bool) -> Kick,
) -> Result<&'static str> {
    let mut library = Library::open(root)?;
    work::refill(&mut library, root)?;
    let waits = |speech, notes| library.store().waiting(Can { speech, notes });
    let (speech, notes) = (waits(true, false)? > 0, waits(false, true)? > 0);
    drop(library);
    let notes = notes && work::notes_set_up(root)?;
    if !speech && !notes {
        return Ok("nothing");
    }
    // While something is recorded nothing is worked on. The end of the recording starts it.
    if recording::live()?.is_some() {
        return Ok("after_recording");
    }
    Ok(kicked(start(root, notes)))
}

#[tauri::command]
async fn process_waiting(app: AppHandle) -> Result<&'static str> {
    work(app, |_, root| kick(root)).await
}

#[tauri::command]
async fn transcribe(
    app: AppHandle,
    id: String,
    language: String,
    again: bool,
) -> Result<&'static str> {
    work(app, move |_, root| {
        api::transcribe(root, &id, &language, again)?;
        kick(root)
    })
    .await
}

#[tauri::command]
async fn make_notes(app: AppHandle, id: String, template: String) -> Result<&'static str> {
    work(app, move |_, root| {
        api::queue_notes(root, &id, &template)?;
        kick(root)
    })
    .await
}

pub fn now_recording(app: &AppHandle) -> Result<Option<api::Recording>> {
    let state = app.state::<App>();
    let finishing = state.finishing.load(Ordering::SeqCst);
    let starting = state.starting.load(Ordering::SeqCst);
    Ok(api::recording(
        recording::status()?,
        starting,
        finishing,
        clock::wall_ms(),
    ))
}

#[tauri::command]
async fn recording(app: AppHandle) -> Result<Option<api::Recording>> {
    work(app, |app, _| now_recording(app)).await
}

#[derive(Serialize)]
pub struct Started {
    id: String,
    warnings: Vec<String>,
}

/// `consent`: the user has just said that everyone knows. Without it nothing is recorded, whatever the page does.
#[tauri::command]
async fn start(
    app: AppHandle,
    title: String,
    video: bool,
    language: String,
    consent: bool,
) -> Result<Started> {
    if !consent {
        return Err(Fail::new(
            "no_consent",
            "confirm first that everyone knows about the recording",
        ));
    }
    if !recording::supported() {
        return Err(Fail::new(
            "cannot_record",
            "recording is not possible on this system yet",
        ));
    }
    let language = api::parse_language(&language)?;
    work(app, move |app, root| {
        let state = app.state::<App>();
        let _starting = Flag::raise(&state.starting)
            .ok_or_else(|| Fail::new("other", "a recording is already being started"))?;
        let mut said = Vec::new();
        let start = Start {
            video,
            title: ew_core::typed(&title),
            ..Start::default()
        };
        let id = recording::start(&start, &mut |s| said.push(s))?;
        let mut warnings = api::warnings(said);
        let kept = Library::open(root)
            .and_then(|mut l| {
                l.register(&id)?;
                l.set_language(&id, language)
            })
            .map_err(|e| e.to_string())
            .and_then(|()| {
                let choice = api::Choices {
                    language: Some(language),
                    ..api::Choices::default()
                };
                api::save_settings(root, choice).map_err(|e| e.message)
            });
        if let Err(e) = kept {
            warnings.push(format!("the language was not saved: {e}"));
        }
        Ok(Started { id, warnings })
    })
    .await
}

#[derive(Serialize)]
pub struct Ended {
    /// `None` if it was not known which meeting was recorded. It is in the list all the same.
    id: Option<String>,
    next: &'static str,
    warnings: Vec<String>,
}

pub fn stop_now(app: &AppHandle, root: &Path) -> Result<Ended> {
    let state = app.state::<App>();
    let _finishing = Flag::raise(&state.finishing)
        .ok_or_else(|| Fail::new("other", "the recording is already being finished"))?;
    let mut said = Vec::new();
    let stopped = recording::stop(&mut |s| said.push(s))?;
    let (id, root) = match stopped {
        Some(s) => (Some(s.id), s.root),
        None => (None, root.to_owned()),
    };
    Ok(Ended {
        id,
        next: kicked(work::start_in_background(&root, false)),
        warnings: api::warnings(said),
    })
}

#[tauri::command]
async fn stop(app: AppHandle) -> Result<Ended> {
    work(app, stop_now).await
}

#[tauri::command]
async fn mute(app: AppHandle, muted: bool) -> Result<bool> {
    work(app, move |app, _| {
        let now = recording::mute(muted)?.mic_muted;
        desk::refresh(app);
        Ok(now)
    })
    .await
}

/// The key that mutes from anywhere, if `install.sh --mute-key` set one up on this GNOME desktop.
#[tauri::command]
async fn mute_key(app: AppHandle) -> Result<Option<String>> {
    work(app, |_, _| Ok(desk::mute_key())).await
}

/// A file name that every system takes.
fn file_name(title: Option<&str>, ending: &str) -> String {
    let name: String = clean(title.unwrap_or("Meeting"))
        .chars()
        .map(|c| if "/\\:*?\"<>|".contains(c) { '-' } else { c })
        .take(80)
        .collect();
    let name = name.trim().trim_matches('.').trim();
    let name = if name.is_empty() { "Meeting" } else { name };
    format!("{name}{ending}")
}

/// Ask where to save. `None` if the user thought better of it.
fn save_as(app: &AppHandle, name: &str, kind: (&str, &str)) -> Option<PathBuf> {
    app.dialog()
        .file()
        .set_file_name(name)
        .add_filter(kind.0, &[kind.1])
        .blocking_save_file()?
        .into_path()
        .ok()
}

#[tauri::command]
async fn export_markdown(
    app: AppHandle,
    id: String,
    transcript: bool,
    roman: bool,
) -> Result<Option<PathBuf>> {
    work(app, move |app, root| {
        let store = read(root)?.ok_or(Error::NotFound)?;
        let text = markdown::export(&store, &id, Include { transcript, roman })?;
        let title = store.show(&id)?.meeting.title;
        drop(store);
        let name = file_name(title.as_deref(), ".md");
        let Some(path) = save_as(app, &name, ("Markdown", "md")) else {
            return Ok(None);
        };
        let written = paths::write_private(&path, text.as_bytes());
        noted(root, "Saving the export failed", written)?;
        Ok(Some(path))
    })
    .await
}

#[derive(Serialize)]
pub struct Saved {
    path: PathBuf,
    warnings: Vec<String>,
}

#[tauri::command]
async fn export_clip(
    app: AppHandle,
    id: String,
    from_ms: u64,
    to_ms: u64,
    who: String,
) -> Result<Option<Saved>> {
    let tracks: &[Track] = match who.as_str() {
        "you" => &[Track::Mic],
        "others" => &[Track::Remote],
        _ => &[Track::Mic, Track::Remote],
    };
    work(app, move |app, root| {
        let store = read(root)?.ok_or(Error::NotFound)?;
        let title = store.show(&id)?.meeting.title;
        let dir = store.meeting_dir(&id)?;
        drop(store);
        let s = from_ms / 1000;
        let ending = format!(" {}m{:02}s.wav", s / 60, s % 60);
        let name = file_name(title.as_deref(), &ending);
        let Some(path) = save_as(app, &name, ("Sound", "wav")) else {
            return Ok(None);
        };
        // The dialog has asked about replacing a file. The old one stays if this fails.
        let part = path.with_extension("wav.part");
        let _ = std::fs::remove_file(&part);
        let cut = clip::export(&dir, from_ms, to_ms, tracks, &part);
        let warnings = noted(root, "Making a sound clip failed", cut)?;
        std::fs::rename(&part, &path)?;
        Ok(Some(Saved { path, warnings }))
    })
    .await
}

#[tauri::command]
async fn settings(app: AppHandle) -> Result<api::Shown> {
    work(app, |_, root| api::settings(root)).await
}

#[tauri::command]
async fn save_settings(app: AppHandle, choices: api::Choices) -> Result<()> {
    work(app, move |_, root| api::save_settings(root, choices)).await
}

/// Let the user choose the file with the settings of the language model server. Returns a warning, or `None` if no
/// file was chosen.
#[tauri::command]
async fn choose_env_file(app: AppHandle) -> Result<Option<bool>> {
    work(app, |app, root| {
        let Some(path) = app.dialog().file().blocking_pick_file() else {
            return Ok(None);
        };
        let path = path
            .into_path()
            .map_err(|e| Fail::new("other", e.to_string()))?;
        Ok(Some(work::use_env_file(root, &path)?))
    })
    .await
}

#[tauri::command]
async fn forget_env_file(app: AppHandle) -> Result<()> {
    work(app, |_, root| Ok(work::forget_env_file(root)?)).await
}

#[tauri::command]
async fn check_server(app: AppHandle) -> Result<f64> {
    work(app, |_, root| {
        let done = work::check_server(root);
        noted(root, "The check of the language model server failed", done)
    })
    .await
}

fn pulling(app: &App) -> MutexGuard<'_, api::Pull> {
    app.pull.lock().unwrap_or_else(|e| e.into_inner())
}

#[tauri::command]
async fn models(app: AppHandle) -> Result<api::Models> {
    work(app, |app, root| {
        let pull = pulling(&app.state::<App>()).clone();
        Ok(api::models(root, pull))
    })
    .await
}

/// Download what is missing. Goes on after this returns; `models` tells how far it is.
#[tauri::command]
fn pull_models(app: AppHandle) -> Result<()> {
    {
        let state = app.state::<App>();
        let mut pull = pulling(&state);
        if pull.running {
            return Ok(());
        }
        *pull = api::Pull {
            running: true,
            ..api::Pull::default()
        };
    }
    std::thread::spawn(move || {
        let state = app.state::<App>();
        let dir = state.root.join(paths::MODELS);
        let mut error = None;
        for model in ew_core::models::all() {
            if model.present(&dir) {
                continue;
            }
            pulling(&state).model = Some(model.name.clone());
            let from = ew_core::models::From::Internet;
            if let Err(e) = model.pull(&dir, &from, &mut |_| {}) {
                let why = e.to_string();
                let message = "Downloading a speech model failed";
                note(
                    &state.root,
                    Category::App,
                    Level::Error,
                    message,
                    Some(&why),
                );
                error = Some(why);
                break;
            }
        }
        *pulling(&state) = api::Pull {
            error,
            ..api::Pull::default()
        };
        let _ = app.emit("changed", ());
    });
    Ok(())
}

#[tauri::command]
async fn gpus(app: AppHandle) -> Result<Vec<api::Gpu>> {
    work(app, |_, _| api::gpus()).await
}

#[tauri::command]
async fn use_gpu(app: AppHandle, name: String) -> Result<()> {
    work(app, move |_, root| {
        let all = match name.as_str() {
            "auto" | "cpu" => Vec::new(),
            _ => work::devices()?,
        };
        Ok(work::use_gpu(root, &all, &name)?)
    })
    .await
}

#[tauri::command]
async fn health(app: AppHandle, thorough: bool) -> Result<api::Health> {
    work(app, move |_, root| Ok(api::health(root, thorough))).await
}

/// Never ask about this program again.
#[cfg_attr(
    not(target_os = "linux"),
    allow(dead_code, reason = "notifications have no buttons there")
)]
pub fn ignore(root: &Path, app: &str) -> Result<()> {
    let mut apps = settings::load(root)?.ignored_apps;
    if !apps.iter().any(|a| a == app) {
        apps.push(app.to_owned());
    }
    api::save_settings(
        root,
        api::Choices {
            ignored_apps: Some(apps),
            ..api::Choices::default()
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_harmless() {
        for (title, name) in [
            (Some("Q3: plan/budget"), "Q3- plan-budget.md"),
            (Some("../../etc/passwd"), "-..-etc-passwd.md"),
            (Some(" . "), "Meeting.md"),
            (None, "Meeting.md"),
            (Some("a\u{202e}b\n"), "a b.md"),
        ] {
            assert_eq!(file_name(title, ".md"), name);
        }
    }

    #[test]
    fn only_one_at_a_time() {
        let flag = AtomicBool::new(false);
        let first = Flag::raise(&flag);
        assert!(first.is_some() && Flag::raise(&flag).is_none());
        drop(first);
        assert!(Flag::raise(&flag).is_some());
    }

    #[test]
    fn work_without_anything_to_do_starts_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(kick(tmp.path()).unwrap(), "nothing");
    }
}
