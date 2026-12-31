//! Plays recordings to the page: a server on the loopback address with a random port and a random token per start.
//! It knows files only by their number in the database.

use crate::Failure;
use ew_core::{Store, media};
use rustix::fs::{Mode, OFlags};
use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// A paused player leaves its answer half read, which keeps one thread. A meeting plays up to three files at once,
/// and each jump may open another connection.
const THREADS: usize = 24;

pub struct Media {
    root: PathBuf,
    host: String,
    origin: String,
    token: String,
    /// Meetings that must not be read now, because they are being deleted.
    closed: Mutex<HashSet<String>>,
}

/// While this lives, nothing of these meetings is played, and what is being played is cut off.
pub struct Closed {
    media: Arc<Media>,
    ids: Vec<String>,
}

impl Drop for Closed {
    fn drop(&mut self) {
        let mut closed = self.media.closed();
        for id in &self.ids {
            closed.remove(id);
        }
    }
}

impl Media {
    pub fn start(root: PathBuf) -> Result<Arc<Self>, Failure> {
        let server = Arc::new(Server::http("127.0.0.1:0")?);
        let port = server.server_addr().to_ip().ok_or("no port")?.port();
        let mut random = [0_u8; 32];
        File::open("/dev/urandom")?.read_exact(&mut random)?;
        let host = format!("127.0.0.1:{port}");
        let media = Arc::new(Self {
            root,
            origin: format!("http://{host}"),
            host,
            token: random.iter().map(|b| format!("{b:02x}")).collect(),
            closed: Mutex::default(),
        });
        for _ in 0..THREADS {
            let (server, media) = (server.clone(), media.clone());
            std::thread::spawn(move || {
                for request in server.incoming_requests() {
                    // The player drops connections all the time when it jumps.
                    let _ = media.answer(request);
                }
            });
        }
        Ok(media)
    }

    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// What the page puts before the number of a file.
    pub fn base(&self) -> String {
        format!("{}/{}/", self.origin, self.token)
    }

    fn closed(&self) -> MutexGuard<'_, HashSet<String>> {
        self.closed.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn close(self: &Arc<Self>, ids: &[String]) -> Closed {
        self.closed().extend(ids.iter().cloned());
        Closed {
            media: self.clone(),
            ids: ids.to_vec(),
        }
    }

    /// The number asked for, if the host and the token are right. The host is checked so that a web page cannot
    /// reach this server through a name that points here.
    fn allowed(&self, request: &Request) -> Option<i64> {
        if header(request, "Host").as_deref() != Some(&self.host) {
            return None;
        }
        let rest = request.url().strip_prefix('/')?;
        let (token, number) = rest.split_once('/')?;
        if !same(token.as_bytes(), self.token.as_bytes())
            || !number.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        number.parse().ok()
    }

    fn answer(self: &Arc<Self>, request: Request) -> io::Result<()> {
        let Some(number) = self.allowed(&request) else {
            return request.respond(Response::empty(403));
        };
        if !matches!(request.method(), Method::Get | Method::Head) {
            return request.respond(Response::empty(405));
        }
        match self.find(number) {
            Some((meeting, file, kind)) => self.send(request, meeting, file, kind),
            None => request.respond(Response::empty(404)),
        }
    }

    fn find(&self, number: i64) -> Option<(String, File, &'static str)> {
        let store = Store::read(&self.root).ok()??;
        let (meeting, path, kind) = media::file(&store, number).ok()??;
        if self.closed().contains(&meeting) {
            return None;
        }
        // Not through a link.
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = File::from(rustix::fs::open(path, flags, Mode::empty()).ok()?);
        file.metadata().ok()?.is_file().then_some(())?;
        Some((meeting, file, kind))
    }

    fn send(
        self: &Arc<Self>,
        request: Request,
        meeting: String,
        mut file: File,
        kind: &str,
    ) -> io::Result<()> {
        let size = file.metadata()?.len();
        let head = |k: &str, v: &str| Header::from_bytes(k, v).expect("a valid header");
        let mut headers = vec![
            head("Content-Type", kind),
            head("Accept-Ranges", "bytes"),
            // Recordings do not belong in a cache.
            head("Cache-Control", "no-store"),
            head("X-Content-Type-Options", "nosniff"),
        ];
        let range = header(&request, "Range").map(|r| parse_range(&r, size));
        let (status, start, len) = match range {
            None => (200, 0, size),
            Some(Some((start, end))) => {
                let range = format!("bytes {start}-{end}/{size}");
                headers.push(head("Content-Range", &range));
                (206, start, end - start + 1)
            }
            Some(None) => {
                let range = head("Content-Range", &format!("bytes */{size}"));
                return request.respond(Response::empty(416).with_header(range));
            }
        };
        file.seek(SeekFrom::Start(start))?;
        let body = Open {
            media: self.clone(),
            meeting,
            file: file.take(len),
        };
        let length = usize::try_from(len).map_err(io::Error::other)?;
        // Never in chunks: the player needs the length.
        request.respond(
            Response::new(StatusCode(status), headers, body, Some(length), None)
                .with_chunked_threshold(usize::MAX),
        )
    }
}

/// A file that ends early when its meeting is closed.
struct Open {
    media: Arc<Media>,
    meeting: String,
    file: io::Take<File>,
}

impl Read for Open {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.media.closed().contains(&self.meeting) {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        self.file.read(buf)
    }
}

/// Compare without telling by the time how much was right.
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

fn header(request: &Request, name: &'static str) -> Option<String> {
    let h = request.headers().iter().find(|h| h.field.equiv(name))?;
    Some(h.value.to_string())
}

/// One `bytes=a-b`, `bytes=a-` or `bytes=-n` range as inclusive offsets. `None` if it cannot be used.
fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let (start, end) = match (start, end) {
        ("", n) => (size.saturating_sub(number(n).filter(|&n| n > 0)?), last),
        (s, "") => (number(s)?, last),
        (s, e) => (number(s)?, number(e)?.min(last)),
    };
    (start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::demo;
    use std::io::Write;
    use std::net::TcpStream;

    #[test]
    fn ranges() {
        assert_eq!(parse_range("bytes=0-", 100), Some((0, 99)));
        assert_eq!(parse_range("bytes=10-19", 100), Some((10, 19)));
        assert_eq!(parse_range("bytes=90-500", 100), Some((90, 99)));
        assert_eq!(parse_range("bytes=-5", 100), Some((95, 99)));
        for bad in [
            "bytes=100-",
            "bytes=9-3",
            "bytes=-0",
            "bytes=+1-2",
            "bytes=a-b",
            "bytes=0-1,5-6",
            "items=0-1",
            "bytes=99999999999999999999-",
        ] {
            assert_eq!(parse_range(bad, 100), None, "{bad}");
        }
        assert_eq!(parse_range("bytes=0-", 0), None);
    }

    struct Rig {
        tmp: tempfile::TempDir,
        media: Arc<Media>,
        id: String,
        /// Number of a sound file, and what is in it.
        sound: i64,
    }

    impl Rig {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            demo::make(tmp.path());
            let store = Store::read(tmp.path()).unwrap().unwrap();
            let id = demo::id(1);
            let files = store.show(&id).unwrap().files;
            let sound = files.iter().find(|f| f.path.ends_with("mic.flac")).unwrap();
            let path = tmp.path().join("meetings").join(&id).join(&sound.path);
            std::fs::write(path, b"0123456789").unwrap();
            Self {
                media: Media::start(tmp.path().to_owned()).unwrap(),
                sound: sound.id,
                id,
                tmp,
            }
        }

        fn ask(&self, method: &str, path: &str, host: &str, more: &str) -> String {
            let mut s = TcpStream::connect(&self.media.host).unwrap();
            write!(
                s,
                "{method} {path} HTTP/1.1\r\nHost: {host}\r\n{more}Connection: close\r\n\r\n"
            )
            .unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        }

        fn get(&self, number: i64) -> String {
            let path = format!("/{}/{number}", self.media.token);
            self.ask("GET", &path, &self.media.host, "Range: bytes=2-4\r\n")
        }
    }

    #[test]
    fn serves_parts_of_a_known_file() {
        let rig = Rig::new();
        let ok = rig.get(rig.sound);
        assert!(ok.starts_with("HTTP/1.1 206"), "{ok}");
        assert!(ok.contains("Content-Range: bytes 2-4/10") && ok.ends_with("\r\n\r\n234"));
        assert!(ok.contains("no-store") && !ok.contains("Access-Control"));
        let path = format!("/{}/{}", rig.media.token, rig.sound);
        let host = rig.media.host.as_str();
        assert!(rig.ask("GET", &path, host, "").ends_with("0123456789"));
        assert!(
            rig.ask("GET", &path, host, "Range: bytes=10-\r\n")
                .starts_with("HTTP/1.1 416")
        );
        let head = rig.ask("HEAD", &path, host, "");
        assert!(head.starts_with("HTTP/1.1 200") && head.ends_with("\r\n\r\n"));
        assert!(rig.ask("POST", &path, host, "").starts_with("HTTP/1.1 405"));
    }

    #[test]
    fn strangers_and_other_files_get_nothing() {
        let rig = Rig::new();
        let (host, token) = (rig.media.host.as_str(), rig.media.token.as_str());
        let good = format!("/{token}/{}", rig.sound);
        for bad in ["evil.example", "localhost", "127.0.0.1", ""] {
            assert!(rig.ask("GET", &good, bad, "").starts_with("HTTP/1.1 403"));
        }
        for path in [
            format!("/wrong/{}", rig.sound),
            format!("/{}", rig.sound),
            format!("/{token}/"),
            format!("/{token}/../earwitness.db"),
            format!("/{token}/{}?x", rig.sound),
            format!("/{token}/-1"),
        ] {
            let got = rig.ask("GET", &path, host, "");
            assert!(got.starts_with("HTTP/1.1 403"), "{path}: {got}");
        }
        assert!(rig.get(99_999).starts_with("HTTP/1.1 404"));
        // A link in place of the recording.
        let dir = rig.tmp.path().join("meetings").join(&rig.id);
        let file = dir.join("parts/001/mic.flac");
        std::fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", &file).unwrap();
        assert!(rig.get(rig.sound).starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn a_meeting_that_is_being_deleted_is_cut_off() {
        let rig = Rig::new();
        let (meeting, file, _) = rig.media.find(rig.sound).unwrap();
        let mut playing = Open {
            media: rig.media.clone(),
            meeting,
            file: file.take(10),
        };
        let mut two = [0; 2];
        playing.read_exact(&mut two).unwrap();
        let closed = rig.media.close(std::slice::from_ref(&rig.id));
        assert!(playing.read(&mut two).is_err());
        assert!(rig.get(rig.sound).starts_with("HTTP/1.1 404"));
        drop(closed);
        assert!(rig.get(rig.sound).starts_with("HTTP/1.1 206"));
    }
}
