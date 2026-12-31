//! Spike: does WebKitGTK play and seek hour-long MP4 and FLAC from a loopback server?
//!
//! media-window [--auto] DIR   (--auto runs the checks in ui/main.js, prints JSON and exits)

mod server;

use std::path::PathBuf;
use tauri::{WebviewUrl, WebviewWindowBuilder};

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let auto = args.first().is_some_and(|a| a == "--auto");
    if auto {
        args.remove(0);
    }
    let dir = PathBuf::from(args.first().ok_or("usage: media-window [--auto] DIR")?);
    let mut names: Vec<String> = std::fs::read_dir(&dir)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| server::content_type(n).is_some())
        .collect();
    names.sort();

    let app = tauri::Builder::default().build(tauri::generate_context!())?;
    let handle = app.handle().clone();
    let base = server::start(dir, move |report| {
        println!("{report}");
        handle.exit(0);
    })?;
    // Debug formatting of plain ASCII strings is valid JavaScript.
    let script = format!("window.MEDIA = {{ base: {base:?}, names: {names:?}, auto: {auto} }};");
    WebviewWindowBuilder::new(&app, "main", WebviewUrl::default())
        .title("Media spike")
        .initialization_script(script)
        .build()?;
    app.run_return(|_, _| {});
    Ok(())
}
