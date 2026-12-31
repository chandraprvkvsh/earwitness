//! The desktop app. The page (app/ui) shows and asks; everything is done by `ew-core`, the same as for the command
//! line.

mod api;
mod commands;
#[cfg(any(test, feature = "shots"))]
mod demo;
mod desk;
mod media;
#[cfg(test)]
mod names;
#[cfg(feature = "shots")]
mod shots;

use ew_types::{brand, paths};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tauri::utils::config::Csp;
use tauri::{Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, WindowEvent};

/// What the commands share.
struct App {
    root: PathBuf,
    media: Arc<media::Media>,
    /// A recording is being stopped and its files are being finished.
    finishing: AtomicBool,
    starting: AtomicBool,
    pull: Mutex<api::Pull>,
    /// What the page was last told about the recording.
    told: Mutex<Option<api::Recording>>,
    /// Problems of the running recording, for the notifications.
    warned: Mutex<desk::Warned>,
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

/// Only our own page, no inline script or style, nothing from the internet, and media only from our own server.
fn policy(media: &str) -> String {
    format!(
        "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; \
         media-src {media}; connect-src ipc: http://ipc.localhost; base-uri 'none'; form-action 'none'; \
         frame-ancestors 'none'; object-src 'none'"
    )
}

fn main() -> Result<(), Failure> {
    #[cfg(feature = "shots")]
    if let Some(root) = std::env::args_os().skip_while(|a| a != "--demo").nth(1) {
        demo::make(root.as_ref());
        return Ok(());
    }
    let root = paths::data_dir()?;
    let media = media::Media::start(root.clone())?;
    let mut context = tauri::generate_context!();
    context.config_mut().app.security.csp = Some(Csp::Policy(policy(media.origin())));

    let builder = tauri::Builder::default()
        // First, so that a second start only brings this window to the front.
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            desk::show(app);
        }))
        .plugin(tauri_plugin_dialog::init())
        .manage(App {
            root,
            media,
            finishing: AtomicBool::new(false),
            starting: AtomicBool::new(false),
            pull: Mutex::default(),
            told: Mutex::default(),
            warned: Mutex::default(),
        })
        .invoke_handler(commands::handler())
        .setup(|app| {
            WebviewWindowBuilder::new(app, "main", WebviewUrl::default())
                .title(brand::NAME)
                .inner_size(1280.0, 820.0)
                .min_inner_size(720.0, 520.0)
                .disable_drag_drop_handler()
                .on_navigation(|url| {
                    // tauri://localhost, and http(s)://tauri.localhost on other systems.
                    url.scheme() == "tauri" || url.host_str() == Some("tauri.localhost")
                })
                .build()?;
            desk::start(app.handle());
            #[cfg(feature = "shots")]
            shots::start(app.handle());
            Ok(())
        });
    let app = builder.build(context)?;
    app.run(|app, event| match event {
        RunEvent::WindowEvent {
            event: WindowEvent::CloseRequested { api, .. },
            ..
        } if desk::has_tray(app) => {
            // The tray keeps showing whether something is recorded.
            api.prevent_close();
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.hide();
            }
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen { .. } => desk::show(app),
        RunEvent::Exit => desk::stop(app),
        _ => {}
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_policy_allows_no_inline_code_and_no_other_place() {
        let csp = super::policy("http://127.0.0.1:4242");
        assert!(!csp.contains("unsafe") && !csp.contains('*'), "{csp}");
        assert!(csp.contains("media-src http://127.0.0.1:4242;"));
    }

    /// A command without a permission would fail only when it is used.
    #[test]
    fn every_command_has_a_permission_and_nothing_else_has() {
        let file = include_str!("../capabilities/main.json");
        let capability: serde_json::Value = serde_json::from_str(file).unwrap();
        let mut have: Vec<String> = capability["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p.as_str().unwrap().to_owned())
            .collect();
        let mut want: Vec<String> = super::names::COMMANDS
            .iter()
            .map(|c| format!("allow-{}", c.replace('_', "-")))
            .chain(["core:event:allow-listen", "core:event:allow-unlisten"].map(String::from))
            .collect();
        have.sort();
        want.sort();
        assert_eq!(have, want);
    }
}
