//! Loopback media server: random port, per-launch token in the path, Host check, single ranges.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

// A paused player leaves its response half read, which blocks one thread until it reconnects.
const THREADS: usize = 16;

/// Serve the media files in `dir`. Returns the base URL. `on_report` gets the page's POSTed report.
pub fn start(
    dir: PathBuf,
    on_report: impl Fn(String) + Send + Sync + 'static,
) -> Result<String, Box<dyn std::error::Error + Send + Sync>> {
    let server = Arc::new(Server::http("127.0.0.1:0")?);
    let port = server.server_addr().to_ip().ok_or("no port")?.port();
    let mut random = [0u8; 16];
    File::open("/dev/urandom")?.read_exact(&mut random)?;
    let token: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let host = format!("127.0.0.1:{port}");
    let base = format!("http://{host}/{token}");
    let ctx = Arc::new((dir, host, token, on_report));
    for _ in 0..THREADS {
        let (server, ctx) = (server.clone(), ctx.clone());
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                if std::env::var_os("MEDIA_LOG").is_some() {
                    let path = request.url().rsplit('/').next().unwrap_or("");
                    let range = header(&request, "Range");
                    eprintln!("{} {path} {range:?}", request.method());
                }
                let (dir, host, token, on_report) = &*ctx;
                let Some(name) = authorise(&request, host, token) else {
                    let _ = request.respond(Response::empty(403));
                    continue;
                };
                if name == "report" && *request.method() == Method::Post {
                    let mut body = String::new();
                    let read = request.as_reader().take(1 << 20).read_to_string(&mut body);
                    let _ = request.respond(cors(Response::empty(204)));
                    if read.is_ok() {
                        on_report(body);
                    }
                } else if let Err(e) = serve_file(request, dir, &name) {
                    // The player drops connections all the time when it seeks.
                    if !matches!(
                        e.kind(),
                        io::ErrorKind::BrokenPipe | io::ErrorKind::ConnectionReset
                    ) {
                        eprintln!("{name}: {e}");
                    }
                }
            }
        });
    }
    Ok(base)
}

fn header(request: &Request, name: &'static str) -> Option<String> {
    let h = request.headers().iter().find(|h| h.field.equiv(name))?;
    Some(h.value.to_string())
}

/// The file name asked for, if the Host and token are right.
fn authorise(request: &Request, host: &str, token: &str) -> Option<String> {
    if header(request, "Host").as_deref() != Some(host) {
        return None;
    }
    let name = request
        .url()
        .strip_prefix('/')?
        .strip_prefix(token)?
        .strip_prefix('/')?;
    Some(name.to_owned())
}

pub fn content_type(name: &str) -> Option<&'static str> {
    // Names are a fixed set of plain characters, so a path can never leave the directory.
    if name.starts_with('.')
        || !name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return None;
    }
    match name.rsplit_once('.')?.1 {
        "mp4" => Some("video/mp4"),
        "flac" => Some("audio/flac"),
        "ogg" => Some("audio/ogg"),
        _ => None,
    }
}

/// Let the page read pixels, and keep recordings out of the browser cache.
fn cors<R: Read>(response: Response<R>) -> Response<R> {
    let any = Header::from_bytes("Access-Control-Allow-Origin", "*").expect("valid header");
    let no_store = Header::from_bytes("Cache-Control", "no-store").expect("valid header");
    response.with_header(any).with_header(no_store)
}

fn serve_file(request: Request, dir: &Path, name: &str) -> io::Result<()> {
    let Some(kind) = content_type(name) else {
        return request.respond(Response::empty(404));
    };
    let mut file = match File::open(dir.join(name)) {
        Ok(f) => f,
        Err(_) => return request.respond(Response::empty(404)),
    };
    let size = file.metadata()?.len();
    let head = |k: &str, v: &str| Header::from_bytes(k, v).expect("valid header");
    let mut headers = vec![head("Content-Type", kind), head("Accept-Ranges", "bytes")];
    let (status, start, len) = match header(&request, "Range")
        .as_deref()
        .map(|r| parse_range(r, size))
    {
        None => (200, 0, size),
        Some(Some((start, end))) => {
            headers.push(head(
                "Content-Range",
                &format!("bytes {start}-{end}/{size}"),
            ));
            (206, start, end - start + 1)
        }
        Some(None) => {
            let range = head("Content-Range", &format!("bytes */{size}"));
            return request.respond(Response::empty(416).with_header(range));
        }
    };
    file.seek(SeekFrom::Start(start))?;
    let length = usize::try_from(len).map_err(io::Error::other)?;
    // Never fall back to chunked encoding: the player needs Content-Length.
    let response = Response::new(
        StatusCode(status),
        headers,
        file.take(len),
        Some(length),
        None,
    )
    .with_chunked_threshold(usize::MAX);
    request.respond(cors(response))
}

/// One `bytes=a-b`, `bytes=a-` or `bytes=-n` range as inclusive offsets; None if unusable.
fn parse_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (start, end) = value.strip_prefix("bytes=")?.split_once('-')?;
    let last = size.checked_sub(1)?;
    let (start, end) = match (start, end) {
        ("", n) => (
            size.saturating_sub(n.parse().ok().filter(|&n: &u64| n > 0)?),
            last,
        ),
        (s, "") => (s.parse().ok()?, last),
        (s, e) => (s.parse().ok()?, e.parse::<u64>().ok()?.min(last)),
    };
    (start <= end).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;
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
            "bytes=a-b",
            "bytes=0-1,5-6",
            "items=0-1",
        ] {
            assert_eq!(parse_range(bad, 100), None, "{bad}");
        }
        assert_eq!(parse_range("bytes=0-", 0), None);
    }

    #[test]
    fn names_cannot_escape() {
        for bad in [
            "../a.mp4",
            "a/b.mp4",
            ".mp4",
            "%2e%2e%2fa.mp4",
            "a.txt",
            "mp4",
        ] {
            assert_eq!(content_type(bad), None, "{bad}");
        }
        assert_eq!(content_type("a-1.mp4"), Some("video/mp4"));
    }

    #[test]
    fn serves_ranges_and_rejects_strangers() {
        let dir = std::env::temp_dir().join(format!("media-window-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.flac"), b"0123456789").unwrap();
        let base = start(dir.clone(), |_| {}).unwrap();
        let (host, token) = base
            .strip_prefix("http://")
            .unwrap()
            .split_once('/')
            .unwrap();
        let get = |path: &str, host_header: &str| {
            let mut s = TcpStream::connect(host).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: {host_header}\r\nRange: bytes=2-4\r\nConnection: close\r\n\r\n").unwrap();
            let mut out = String::new();
            s.read_to_string(&mut out).unwrap();
            out
        };
        let ok = get(&format!("/{token}/a.flac"), host);
        assert!(ok.starts_with("HTTP/1.1 206"), "{ok}");
        assert!(
            ok.contains("Content-Range: bytes 2-4/10") && ok.ends_with("\r\n\r\n234"),
            "{ok}"
        );
        assert!(get(&format!("/{token}/a.flac"), "evil.example").starts_with("HTTP/1.1 403"));
        assert!(get("/wrong/a.flac", host).starts_with("HTTP/1.1 403"));
        assert!(get(&format!("/{token}/none.flac"), host).starts_with("HTTP/1.1 404"));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
