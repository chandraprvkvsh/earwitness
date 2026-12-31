//! Asks the user which screen or window to share, through the ScreenCast portal.

use crate::{CaptureError, Result};
use ashpd::desktop::screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType};
use ashpd::desktop::{PersistMode, ResponseError};
use ew_types::paths;
use std::fs;
use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

/// A granted screen share. Dropping it ends the share.
pub struct Share {
    pub fd: OwnedFd,
    pub node: u32,
    ended: Arc<AtomicBool>,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl Share {
    /// The user pressed "Stop sharing", or the desktop ended the session.
    pub fn ended(&self) -> bool {
        self.ended.load(Ordering::Relaxed)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop.take();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn portal_error(e: ashpd::Error) -> CaptureError {
    match e {
        ashpd::Error::Response(ResponseError::Cancelled) => CaptureError::ShareDeclined,
        e => CaptureError::Portal(e.to_string()),
    }
}

/// Show the dialog and wait for the answer, or reuse the grant in `token_file` after a crash.
pub fn open(token_file: PathBuf) -> Result<Share> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ended = Arc::new(AtomicBool::new(false));
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let (granted, grant) = std::sync::mpsc::channel();
    let thread = {
        let ended = ended.clone();
        std::thread::spawn(move || {
            runtime.block_on(async move {
                let (proxy, session, fd, node) = match request(&token_file).await {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = granted.send(Err(e));
                        return;
                    }
                };
                let _ = granted.send(Ok((fd, node)));
                // The session lives as long as its D-Bus connection, so hold it here.
                tokio::select! {
                    _ = session.receive_closed() => ended.store(true, Ordering::Relaxed),
                    _ = stopped => {
                        let _ = session.close().await;
                    }
                }
                drop(proxy);
            });
        })
    };
    let (fd, node) = grant
        .recv()
        .map_err(|_| CaptureError::Portal("the portal thread died".into()))??;
    Ok(Share {
        fd,
        node,
        ended,
        stop: Some(stop),
        thread: Some(thread),
    })
}

type Granted = (
    Screencast,
    ashpd::desktop::Session<Screencast>,
    OwnedFd,
    u32,
);

async fn request(token_file: &Path) -> Result<Granted> {
    let token = fs::read_to_string(token_file).ok();
    let proxy = Screencast::new().await.map_err(portal_error)?;
    let session = proxy
        .create_session(Default::default())
        .await
        .map_err(portal_error)?;
    let options = SelectSourcesOptions::default()
        .set_cursor_mode(CursorMode::EMBEDDED)
        .set_sources(SourceType::MONITOR | SourceType::WINDOW)
        .set_multiple(false)
        .set_restore_token(token.as_deref())
        .set_persist_mode(PersistMode::ExplicitlyRevoked);
    proxy
        .select_sources(&session, options)
        .await
        .and_then(|r| r.response())
        .map_err(portal_error)?;
    let streams = proxy
        .start(&session, None, Default::default())
        .await
        .and_then(|r| r.response())
        .map_err(portal_error)?;
    // A token works once. The caller deletes the file when the recording ends, so it never outlives a meeting.
    match streams.restore_token() {
        Some(t) => paths::write_private(token_file, t.as_bytes())?,
        None => {
            let _ = fs::remove_file(token_file);
        }
    }
    let node = streams
        .streams()
        .first()
        .ok_or_else(|| CaptureError::Portal("no stream was offered".into()))?
        .pipe_wire_node_id();
    let fd = proxy
        .open_pipe_wire_remote(&session, Default::default())
        .await
        .map_err(portal_error)?;
    Ok((proxy, session, fd, node))
}
