//! The connection to the server. It goes to private addresses only, which are looked up and checked once and then
//! kept. It follows no redirect and uses no proxy, so that a transcript cannot end up anywhere else.

use crate::{Config, Fault, Form, Model, Result};
use serde_json::{Value, json};
use std::cell::Cell;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::Duration;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{NextTimeout, TcpConnector};

const CONNECT: Duration = Duration::from_secs(5);
/// A long text takes minutes on a slow computer.
const ANSWER: Duration = Duration::from_secs(300);
/// Pauses before trying again when the server is busy or just starting.
const PAUSES: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(4)];
const MAX_ANSWER: u64 = 4 << 20;

/// Addresses that belong to this computer or to a private network. Link-local ones do not: clouds keep the keys of
/// their machines there.
fn is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => ip.is_loopback() || ip.is_private(),
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => is_private(IpAddr::V4(v4)),
            None => ip.is_loopback() || ip.is_unique_local(),
        },
    }
}

/// Gives the addresses that were checked, whatever the name server says by now.
#[derive(Debug)]
struct Pinned(Vec<SocketAddr>);

impl Resolver for Pinned {
    fn resolve(
        &self,
        _: &Uri,
        _: &ureq::config::Config,
        _: NextTimeout,
    ) -> std::result::Result<ResolvedSocketAddrs, ureq::Error> {
        let mut out = self.empty();
        for address in self.0.iter().take(16) {
            out.push(*address);
        }
        Ok(out)
    }
}

pub struct Client {
    agent: ureq::Agent,
    url: String,
    model: String,
    authorization: Option<ureq::http::HeaderValue>,
    /// Whether the server understands more than the plain request.
    extras: Cell<bool>,
    pauses: [Duration; 2],
}

/// What the server said, without its words.
enum Reply {
    Text(String),
    CutOff,
    Status(u16),
}

impl Client {
    /// Look up the server and check where it is. Sends nothing.
    pub fn new(config: &Config) -> Result<Self> {
        Self::resolving(config, |host, port| {
            Ok((host, port).to_socket_addrs()?.collect())
        })
    }

    fn resolving(
        config: &Config,
        look_up: impl Fn(&str, u16) -> std::io::Result<Vec<SocketAddr>>,
    ) -> Result<Self> {
        let wrong = |what: &str| {
            Fault::Settings(format!("the address of the language model server {what}"))
        };
        let uri: Uri = config
            .url
            .parse()
            .map_err(|_| wrong("is not a web address"))?;
        if uri.scheme_str() != Some("http") {
            return Err(wrong(
                "must begin with http://, because encryption is not supported",
            ));
        }
        let authority = uri.authority().ok_or_else(|| wrong("has no host"))?;
        if authority.as_str().contains('@') || uri.query().is_some() {
            return Err(wrong("must not hold a password or a query"));
        }
        let host = authority.host().trim_matches(['[', ']']);
        let addresses = look_up(host, authority.port_u16().unwrap_or(80))
            .map_err(|_| Fault::Unavailable("the language model server was not found".into()))?;
        if addresses.is_empty() {
            return Err(Fault::Unavailable(
                "the language model server was not found".into(),
            ));
        }
        // One public address among them is enough to refuse: which one is used is not ours to say.
        if !addresses.iter().all(|a| is_private(a.ip())) {
            return Err(wrong(
                "is not on this computer or a private network, so nothing is sent to it",
            ));
        }
        let authorization = match &config.key {
            Some(key) => {
                let mut value = ureq::http::HeaderValue::from_str(&format!("Bearer {key}"))
                    .map_err(|_| {
                        Fault::Settings("the key of the language model server is malformed".into())
                    })?;
                value.set_sensitive(true);
                Some(value)
            }
            None => None,
        };
        let settings = ureq::config::Config::builder()
            .proxy(None)
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(CONNECT))
            .timeout_global(Some(ANSWER))
            .user_agent("local-client")
            .build();
        Ok(Self {
            agent: ureq::Agent::with_parts(settings, TcpConnector::default(), Pinned(addresses)),
            url: format!("{}/chat/completions", config.url),
            model: config.model.clone(),
            authorization,
            extras: Cell::new(true),
            pauses: PAUSES,
        })
    }

    fn send(&self, form: &Form<'_>, extras: bool) -> std::result::Result<Reply, ureq::Error> {
        let mut body = json!({
            "model": self.model,
            "messages": [
                {"role": "system", "content": form.system},
                {"role": "user", "content": form.user},
            ],
            "temperature": 0,
            "max_tokens": form.max_tokens,
            "stream": false,
            "chat_template_kwargs": {"enable_thinking": false},
        });
        if extras {
            // Some servers only stop thinking with this one.
            body["reasoning_effort"] = json!("none");
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": form.name, "schema": form.schema, "strict": true},
            });
        }
        let mut request = self
            .agent
            .post(&self.url)
            .header("content-type", "application/json");
        if let Some(value) = &self.authorization {
            request = request.header("authorization", value.clone());
        }
        let mut response = request.send(body.to_string())?;
        let status = response.status().as_u16();
        if status != 200 {
            return Ok(Reply::Status(status));
        }
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_ANSWER)
            .read_to_vec()?;
        // Not what an endpoint of this kind answers: something else is listening there.
        let Ok(answer) = serde_json::from_slice::<Value>(&bytes) else {
            return Ok(Reply::Status(0));
        };
        let choice = &answer["choices"][0];
        if choice["finish_reason"] == "length" {
            return Ok(Reply::CutOff);
        }
        Ok(match choice["message"]["content"].as_str() {
            Some(text) => Reply::Text(text.to_owned()),
            None => Reply::Status(0),
        })
    }

    /// Send, and again after a pause if the server is busy or cannot be reached.
    fn patiently(&self, form: &Form<'_>, extras: bool) -> Result<Reply> {
        let mut pauses = self.pauses.iter();
        loop {
            let why = match self.send(form, extras) {
                Ok(Reply::Status(408 | 429 | 500..=599)) => {
                    "the language model server is busy or has a problem"
                }
                Ok(reply) => return Ok(reply),
                // It may still be working on the answer, so do not ask for a second one.
                Err(ureq::Error::Timeout(t)) if t != ureq::Timeout::Connect => {
                    return Err(Fault::Unavailable(
                        "the language model server took too long".into(),
                    ));
                }
                Err(ureq::Error::BodyExceedsLimit(_)) => {
                    return Err(Fault::Unusable("it is far too long".into()));
                }
                Err(_) => "the language model server cannot be reached",
            };
            match pauses.next() {
                Some(pause) => std::thread::sleep(*pause),
                None => return Err(Fault::Unavailable(why.into())),
            }
        }
    }
}

/// The JSON object in an answer, which some models wrap in other text.
fn object(text: &str) -> Option<Value> {
    let text = text
        .rsplit_once("</think>")
        .map_or(text, |(_, after)| after);
    let (from, to) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(from..=to)?)
        .ok()
        .filter(Value::is_object)
}

impl Model for Client {
    fn fill(&self, form: &Form<'_>) -> Result<Value> {
        for _ in 0..2 {
            let mut reply = self.patiently(form, self.extras.get())?;
            if let Reply::Status(400 | 422) = reply
                && self.extras.get()
            {
                // Either the server does not know a setting, or the text is too long. The plain request tells.
                reply = self.patiently(form, false)?;
                if !matches!(reply, Reply::Status(_)) {
                    self.extras.set(false);
                }
            }
            match reply {
                Reply::Text(text) => {
                    if let Some(object) = object(&text) {
                        return Ok(object);
                    }
                }
                Reply::CutOff | Reply::Status(400 | 413 | 422) => return Err(Fault::TooLong),
                Reply::Status(401 | 403) => {
                    return Err(Fault::Settings(
                        "the language model server refused the key".into(),
                    ));
                }
                Reply::Status(300..=399) => {
                    return Err(Fault::Settings(
                        "the language model server wants to send us elsewhere, which is not followed".into(),
                    ));
                }
                Reply::Status(404 | 405) => {
                    return Err(Fault::Settings(
                        "the language model server knows no such address or model; the address usually ends in /v1"
                            .into(),
                    ));
                }
                Reply::Status(_) => {}
            }
        }
        Err(Fault::Unusable("it is not in the form asked for".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};

    const KEY: &str = "k3y-that-must-not-show";

    /// Answers each connection with the next of the given replies, then keeps giving the last. Remembers requests.
    fn server(replies: Vec<String>) -> (u16, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for (n, stream) in listener.incoming().enumerate() {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let (mut head, mut length) = (String::new(), 0);
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                        length = n.trim().parse().unwrap();
                    }
                    head.push_str(&line);
                }
                let mut body = vec![0; length];
                reader.read_exact(&mut body).unwrap();
                log.lock()
                    .unwrap()
                    .push(head + &String::from_utf8(body).unwrap());
                let _ = stream.write_all(replies[n.min(replies.len() - 1)].as_bytes());
            }
        });
        (port, seen)
    }

    fn http(status: &str, body: &str) -> String {
        format!(
            "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
            body.len()
        )
    }

    fn says(content: &str, finish: &str) -> String {
        let body = json!({"choices": [{"message": {"content": content}, "finish_reason": finish}]});
        http("200 OK", &body.to_string())
    }

    fn client(port: u16) -> Client {
        let config = Config::new(&format!("http://localhost:{port}/v1/"), "m", Some(KEY));
        let mut client = Client::new(&config).unwrap();
        client.pauses = [Duration::from_millis(5); 2];
        client
    }

    fn ask(client: &Client) -> Result<Value> {
        client.fill(&Form {
            name: "test",
            system: "s",
            user: "u",
            schema: json!({"type": "object"}),
            max_tokens: 10,
        })
    }

    #[test]
    fn a_request_has_thinking_off_and_the_answer_is_taken_out_of_its_wrapping() {
        let (port, seen) = server(vec![says(
            "<think>{}</think>```json\n{\"a\": 1}\n```",
            "stop",
        )]);
        assert_eq!(ask(&client(port)).unwrap(), json!({"a": 1}));
        let seen = seen.lock().unwrap();
        assert!(
            seen[0].starts_with("POST /v1/chat/completions ")
                && seen[0].contains(r#""chat_template_kwargs":{"enable_thinking":false}"#)
                && seen[0].contains(r#""reasoning_effort":"none""#)
                && seen[0].contains(&format!("Bearer {KEY}")),
            "{}",
            seen[0]
        );
    }

    #[test]
    fn no_failure_shows_the_key_or_what_the_server_wrote() {
        let echo = format!("{{\"error\": \"bad key {KEY}\"}}");
        for (reply, settings) in [
            (http("401 Unauthorized", &echo), true),
            (http("404 Not Found", &echo), true),
            (http("500 Oops", &echo), false),
            (http("429 Slow down", &echo), false),
            (http("200 OK", &echo), false),
            (http("200 OK", "<html>"), false),
            (says("no json here", "stop"), false),
            (says("{\"cut\": ", "length"), false),
            ("garbage".to_owned(), false),
            (String::new(), false),
        ] {
            let (port, _) = server(vec![reply.clone()]);
            let fault = ask(&client(port)).unwrap_err();
            assert_eq!(matches!(fault, Fault::Settings(_)), settings, "{reply}");
            let shown = format!("{fault} {fault:?}");
            assert!(
                !shown.contains(KEY) && !shown.contains(&port.to_string()),
                "{shown}"
            );
        }
    }

    #[test]
    fn a_busy_server_is_asked_again_and_one_that_is_down_is_unavailable() {
        let (port, seen) = server(vec![http("503 Busy", ""), says("{}", "stop")]);
        assert_eq!(ask(&client(port)).unwrap(), json!({}));
        assert_eq!(seen.lock().unwrap().len(), 2);
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        assert!(matches!(ask(&client(port)), Err(Fault::Unavailable(_))));
    }

    #[test]
    fn a_redirect_is_not_followed() {
        let (elsewhere, seen) = server(vec![says("{}", "stop")]);
        let (port, _) = server(vec![format!(
            "HTTP/1.1 307 Moved\r\nlocation: http://127.0.0.1:{elsewhere}/v1/chat/completions\r\n\
             content-length: 0\r\nconnection: close\r\n\r\n"
        )]);
        assert!(matches!(ask(&client(port)), Err(Fault::Settings(_))));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_plain_server_gets_a_plain_request() {
        let (port, seen) = server(vec![http("400 Bad Request", ""), says("{}", "stop")]);
        let client = client(port);
        assert_eq!(ask(&client).unwrap(), json!({}));
        assert_eq!(ask(&client).unwrap(), json!({}));
        let seen = seen.lock().unwrap();
        let schemas: Vec<_> = seen.iter().map(|r| r.contains("response_format")).collect();
        assert_eq!(schemas, [true, false, false]);
        // Refused both ways: it is the text.
        let (port, _) = server(vec![http("400 Bad Request", "")]);
        assert_eq!(ask(&self::client(port)), Err(Fault::TooLong));
    }

    #[test]
    fn only_private_addresses_are_accepted() {
        let with = |url: &str, ips: &[&str]| {
            let ips: Vec<SocketAddr> = ips.iter().map(|ip| ip.parse().unwrap()).collect();
            Client::resolving(&Config::new(url, "m", Some(KEY)), |_, _| Ok(ips.clone())).map(|_| ())
        };
        for ip in [
            "127.0.0.1:1",
            "10.1.2.3:1",
            "172.16.0.1:1",
            "192.168.1.1:1",
            "[::1]:1",
            "[fd00::1]:1",
            "[::ffff:10.0.0.1]:1",
        ] {
            assert_eq!(with("http://name/v1", &[ip]), Ok(()), "{ip}");
        }
        for ip in [
            "8.8.8.8:1",
            "172.32.0.1:1",
            "169.254.169.254:1",
            "0.0.0.0:1",
            "100.64.0.1:1",
            "[2001:4860::1]:1",
            "[fe80::1]:1",
            "[::ffff:8.8.8.8]:1",
            "[::]:1",
        ] {
            assert!(
                matches!(with("http://name/v1", &[ip]), Err(Fault::Settings(_))),
                "{ip}"
            );
            // Not even next to a good one.
            assert!(with("http://name/v1", &["10.0.0.1:1", ip]).is_err(), "{ip}");
        }
        for url in [
            "https://name/v1",
            "ftp://name",
            "name",
            "http://user:pw@name/v1",
            "http://name/v1?x=1",
        ] {
            let fault = with(url, &["127.0.0.1:1"]).unwrap_err();
            assert!(!fault.to_string().contains("pw"), "{fault}");
        }
    }

    /// The name is looked up once. Whatever it means later, the connection goes to the address that was checked.
    #[test]
    fn the_checked_address_is_kept_and_proxies_are_ignored() {
        let (port, seen) = server(vec![says("{}", "stop")]);
        let lookups = Cell::new(0);
        let config = Config::new(&format!("http://no.such.name.invalid:{port}/v1"), "m", None);
        let client = Client::resolving(&config, |_, port| {
            lookups.set(lookups.get() + 1);
            Ok(vec![SocketAddr::from(([127, 0, 0, 1], port))])
        })
        .unwrap();
        assert!(client.agent.config().proxy().is_none());
        for _ in 0..2 {
            assert_eq!(ask(&client).unwrap(), json!({}));
        }
        assert_eq!((lookups.get(), seen.lock().unwrap().len()), (1, 2));
    }
}
