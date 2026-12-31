//! Control socket: status and microphone mute. It lives in a directory only the user can open.

use crate::Message;
use ew_types::control::{MAX_LINE, Reply, Request};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::mpsc::{Sender, channel};
use std::time::Duration;

const PATIENCE: Duration = Duration::from_secs(2);

/// A request waiting for its reply.
pub struct Call {
    pub request: Request,
    pub reply: Sender<Reply>,
}

pub fn listen(path: &Path, messages: Sender<Message>) -> io::Result<()> {
    // Left over from a crash. The unit name makes sure that no other recorder is using it.
    let _ = std::fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if let Err(e) = serve(&stream, &messages) {
                ew_types::log_line!("control socket: {e}");
            }
        }
    });
    Ok(())
}

fn serve(mut stream: &UnixStream, messages: &Sender<Message>) -> io::Result<()> {
    stream.set_read_timeout(Some(PATIENCE))?;
    stream.set_write_timeout(Some(PATIENCE))?;
    let mut line = String::new();
    BufReader::new(stream.take(MAX_LINE)).read_line(&mut line)?;
    let reply = match serde_json::from_str(&line) {
        Ok(request) => {
            let (reply, answer) = channel();
            messages
                .send(Message::Call(Call { request, reply }))
                .map_err(io::Error::other)?;
            answer.recv_timeout(PATIENCE).map_err(io::Error::other)?
        }
        Err(e) => Reply::Error {
            message: format!("bad request: {e}"),
        },
    };
    let mut bytes = serde_json::to_vec(&reply)?;
    bytes.push(b'\n');
    stream.write_all(&bytes)
}
