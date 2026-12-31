//! Watches sound devices and moves the remote track to the device the call app plays to, and the microphone track to
//! the one it records from.
//!
//! Uses `pactl` (package pulseaudio-utils), which works with both PipeWire and PulseAudio. Each question costs a process,
//! so [`View`] keeps the answers and asks again only for what an event says has changed.

use crate::route::{Capture, MicRouter, Playback, Router, Snapshot};
use crate::{EventSink, MicApp};
use ew_types::brand::TRACK_PROPERTY;
use ew_types::journal::RouteReason;
use ew_types::{Event, Track};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Shortest time between two looks at the devices, however many events arrive.
const MIN_GAP: Duration = Duration::from_millis(200);
const TICK: Duration = Duration::from_secs(1);
/// Moving a stream here removes the pin, so the sound server follows the default by itself again.
const DEFAULT_SOURCE: &str = "@DEFAULT_SOURCE@";

#[derive(Default)]
struct Shared {
    devices: HashMap<Track, String>,
    remote_silence: Duration,
    child: Option<Child>,
    stopping: bool,
}

pub struct DeviceWatcher {
    shared: Arc<Mutex<Shared>>,
    wake: Sender<Stale>,
    thread: Option<JoinHandle<()>>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(|e| e.into_inner())
}

impl DeviceWatcher {
    pub fn start(sink: Arc<dyn EventSink>) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let (wake, woken) = channel();
        let thread = {
            let (shared, wake) = (shared.clone(), wake.clone());
            std::thread::spawn(move || watch(&shared, &wake, &woken, &*sink))
        };
        Self {
            shared,
            wake,
            thread: Some(thread),
        }
    }

    pub fn device(&self, track: Track) -> Option<String> {
        lock(&self.shared).devices.get(&track).cloned()
    }

    pub fn set_remote_silence(&self, silence: Duration) {
        lock(&self.shared).remote_silence = silence;
    }
}

impl Drop for DeviceWatcher {
    fn drop(&mut self) {
        {
            let mut s = lock(&self.shared);
            s.stopping = true;
            if let Some(child) = &mut s.child {
                let _ = child.kill();
            }
        }
        let _ = self.wake.send(Stale::All);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn watch(
    shared: &Arc<Mutex<Shared>>,
    wake: &Sender<Stale>,
    woken: &Receiver<Stale>,
    sink: &dyn EventSink,
) {
    let mut router = Router::default();
    let mut mic = MicRoute::default();
    let mut view = View::default();
    let mut look: Option<Look> = None;
    let mut subscribed: Option<JoinHandle<()>> = None;
    let mut complained = false;
    loop {
        if lock(shared).stopping {
            break;
        }
        if subscribed.as_ref().is_none_or(JoinHandle::is_finished) {
            subscribed = subscribe(shared, wake);
            view = View::default();
            look = None;
        }
        let changed = match woken.recv_timeout(if look.is_none() { Duration::ZERO } else { TICK }) {
            Ok(what) => {
                view.forget(what);
                true
            }
            // Also if the last look failed.
            Err(RecvTimeoutError::Timeout) => look.is_none() || !view.is_full(),
            Err(RecvTimeoutError::Disconnected) => break,
        };
        while let Ok(what) = woken.try_recv() {
            view.forget(what);
        }
        if changed {
            look = view.look().or(look);
            if look.is_none() && !complained {
                complained = true;
                ew_types::log_line!(
                    "cannot read sound devices with pactl; only the default devices are recorded"
                );
            }
        }
        if let Some(l) = &look {
            apply(l, &mut router, shared, sink);
            mic.apply(l, shared, sink);
        }
        std::thread::sleep(if look.is_some() { MIN_GAP } else { TICK });
    }
    if let Some(mut child) = lock(shared).child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    if let Some(t) = subscribed {
        let _ = t.join();
    }
}

fn apply(look: &Look, router: &mut Router, shared: &Mutex<Shared>, sink: &dyn EventSink) {
    let silence = lock(shared).remote_silence;
    let route = router.decide(&look.snapshot, Instant::now(), silence);
    if let Some(ours) = look.ours.get(&Track::Remote) {
        let wanted = format!("{}.monitor", route.sink);
        let now = &ours.source;
        if *now == wanted {
            report(shared, sink, Track::Remote, &route.sink, route.reason);
        } else {
            // The special name removes the pin, so the sound server follows the default by itself again.
            let target = match route.reason {
                RouteReason::Default => "@DEFAULT_MONITOR@",
                _ => &wanted,
            };
            // The move causes an event, and the next look checks the result.
            pactl(&["move-source-output", &ours.index.to_string(), target]);
        }
    }
}

#[derive(Default)]
struct MicRoute {
    router: MicRouter,
    /// The stream of ours that was moved to a device, and so does not follow the default any more.
    pinned: Option<u64>,
}

impl MicRoute {
    fn apply(&mut self, look: &Look, shared: &Mutex<Shared>, sink: &dyn EventSink) {
        let wanted = self.router.decide(&look.snapshot, Instant::now());
        let Some(ours) = look.ours.get(&Track::Mic) else {
            return;
        };
        let (target, reason) = self.step(ours, wanted.as_deref());
        // Also when the server moved it: the journal says what was recorded, not what was wanted.
        report(shared, sink, Track::Mic, &ours.source, reason);
        let Some(target) = target else { return };
        // The move causes an event, and the next look checks the result.
        if pactl(&["move-source-output", &ours.index.to_string(), target]).is_some() {
            self.pinned = (target != DEFAULT_SOURCE).then_some(ours.index);
        }
    }

    /// Where to move our stream, if anywhere, and why it is where it is now.
    fn step<'a>(&self, ours: &Ours, wanted: Option<&'a str>) -> (Option<&'a str>, RouteReason) {
        match wanted {
            Some(w) if w == ours.source => (None, RouteReason::CallApp),
            Some(w) => (Some(w), RouteReason::Default),
            // Only undo our own move. The user may have chosen a device for this stream by hand.
            None => (
                (self.pinned == Some(ours.index)).then_some(DEFAULT_SOURCE),
                RouteReason::Default,
            ),
        }
    }
}

fn report(
    shared: &Mutex<Shared>,
    sink: &dyn EventSink,
    track: Track,
    device: &str,
    reason: RouteReason,
) {
    let old = lock(shared).devices.insert(track, device.to_owned());
    if old.as_deref() != Some(device) {
        sink.emit(Event::DeviceChanged {
            track,
            device: device.to_owned(),
            reason,
        });
    }
}

fn command(args: &[&str]) -> Command {
    let mut c = Command::new("pactl");
    c.args(args)
        .env("LC_ALL", "C.UTF-8")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    c
}

fn pactl(args: &[&str]) -> Option<Vec<u8>> {
    let out = command(args).output().ok()?;
    out.status.success().then_some(out.stdout)
}

fn list<T: DeserializeOwned>(args: &[&str]) -> Option<T> {
    let mut full = vec!["-f", "json"];
    full.extend(args);
    serde_json::from_slice(&pactl(&full)?).ok()
}

/// What must be asked again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stale {
    All,
    Server,
    Sinks,
    Sources,
    Inputs,
    Outputs,
}

impl Stale {
    /// From a line such as `Event 'change' on sink-input #12`. `None` if it changes nothing that is looked at.
    fn of(line: &str) -> Option<Self> {
        let (event, what) = line.strip_prefix("Event ")?.split_once(" on ")?;
        match (event, what.split(' ').next()?) {
            // Names a new default device.
            (_, "server") => Some(Self::Server),
            (_, "sink-input") => Some(Self::Inputs),
            (_, "source-output") => Some(Self::Outputs),
            // Devices change with every step of their volume, but never their number and name.
            ("'change'", _) => None,
            (_, "sink") => Some(Self::Sinks),
            (_, "source") => Some(Self::Sources),
            // Clients come and go with every pactl call, including ours.
            _ => None,
        }
    }
}

/// Wake the watcher whenever devices or streams change.
fn subscribe(shared: &Arc<Mutex<Shared>>, wake: &Sender<Stale>) -> Option<JoinHandle<()>> {
    let mut child = command(&["subscribe"])
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let out = child.stdout.take()?;
    {
        let mut s = lock(shared);
        if let Some(mut old) = s.child.replace(child) {
            let _ = old.wait();
        }
    }
    let wake = wake.clone();
    Some(std::thread::spawn(move || {
        // Whatever happened before the first event was not told: the subscription had not begun yet.
        let mut first = true;
        for line in BufReader::new(out).lines() {
            let Ok(line) = line else { break };
            let what = if std::mem::take(&mut first) {
                Some(Stale::All)
            } else {
                Stale::of(&line)
            };
            if what.is_some_and(|w| wake.send(w).is_err()) {
                break;
            }
        }
    }))
}

#[derive(Clone, Deserialize)]
struct Info {
    default_sink_name: String,
}

#[derive(Clone, Deserialize)]
struct Device {
    index: u64,
    name: String,
}

#[derive(Clone, Deserialize)]
struct SinkInput {
    index: u64,
    sink: u64,
    #[serde(default)]
    corked: bool,
    #[serde(default)]
    properties: HashMap<String, String>,
}

#[derive(Clone, Deserialize)]
struct SourceOutput {
    index: u64,
    source: u64,
    #[serde(default)]
    corked: bool,
    #[serde(default)]
    properties: HashMap<String, String>,
}

struct Ours {
    index: u64,
    source: String,
}

/// One consistent enough view of the sound server.
struct Look {
    snapshot: Snapshot,
    ours: HashMap<Track, Ours>,
}

/// The last answers of the sound server. What is missing is asked for when it is needed.
#[derive(Default)]
struct View {
    info: Option<Info>,
    sinks: Option<Vec<Device>>,
    sources: Option<Vec<Device>>,
    inputs: Option<Vec<SinkInput>>,
    outputs: Option<Vec<SourceOutput>>,
}

fn fill<'a, T: DeserializeOwned>(slot: &'a mut Option<T>, args: &[&str]) -> Option<&'a T> {
    if slot.is_none() {
        *slot = list(args);
    }
    slot.as_ref()
}

fn has(devices: &[Device], index: u64) -> bool {
    devices.iter().any(|d| d.index == index)
}

impl View {
    fn forget(&mut self, what: Stale) {
        match what {
            Stale::All => *self = Self::default(),
            Stale::Server => self.info = None,
            Stale::Sinks => self.sinks = None,
            Stale::Sources => self.sources = None,
            Stale::Inputs => self.inputs = None,
            Stale::Outputs => self.outputs = None,
        }
    }

    fn is_full(&self) -> bool {
        self.info.is_some()
            && self.sinks.is_some()
            && self.sources.is_some()
            && self.inputs.is_some()
            && self.outputs.is_some()
    }

    fn sinks(&mut self) -> Option<&Vec<Device>> {
        fill(&mut self.sinks, &["list", "short", "sinks"])
    }

    fn sources(&mut self) -> Option<&Vec<Device>> {
        fill(&mut self.sources, &["list", "short", "sources"])
    }

    /// Streams first, then their devices: a stream at a device that is not in the list means that the list is old.
    fn look(&mut self) -> Option<Look> {
        let info = fill(&mut self.info, &["info"])?.clone();
        let inputs = fill(&mut self.inputs, &["list", "sink-inputs"])?.clone();
        let sinks = self.sinks()?;
        if inputs.iter().any(|i| !has(sinks, i.sink))
            || !sinks.iter().any(|s| s.name == info.default_sink_name)
        {
            self.sinks = None;
        }
        let sinks = self.sinks()?.clone();
        let (sources, outputs) = self.recording()?;
        Some(Look::from_parts(info, sinks, sources, inputs, outputs))
    }

    fn recording(&mut self) -> Option<(Vec<Device>, Vec<SourceOutput>)> {
        let outputs = fill(&mut self.outputs, &["list", "source-outputs"])?.clone();
        let sources = self.sources()?;
        if outputs.iter().any(|o| !has(sources, o.source)) {
            self.sources = None;
        }
        Some((self.sources()?.clone(), outputs))
    }

    fn mic_apps(&mut self) -> Option<Vec<MicApp>> {
        let (sources, outputs) = self.recording()?;
        let inputs = fill(&mut self.inputs, &["list", "sink-inputs"])?;
        Some(mic_apps_of(&sources, inputs, &outputs))
    }
}

/// Browsers play and record from different processes at times, so prefer the program name to the process id.
fn app_key(properties: &HashMap<String, String>) -> Option<String> {
    [
        "application.process.binary",
        "application.process.id",
        "application.name",
    ]
    .iter()
    .find_map(|k| properties.get(*k))
    .cloned()
}

impl Look {
    fn from_parts(
        info: Info,
        sinks: Vec<Device>,
        sources: Vec<Device>,
        inputs: Vec<SinkInput>,
        outputs: Vec<SourceOutput>,
    ) -> Self {
        let source_names: HashMap<u64, String> =
            sources.into_iter().map(|d| (d.index, d.name)).collect();
        let sink_names: HashMap<u64, String> =
            sinks.into_iter().map(|d| (d.index, d.name)).collect();
        let mut snapshot = Snapshot {
            default_sink: info.default_sink_name,
            sinks: sink_names.values().cloned().collect(),
            sources: source_names
                .values()
                .filter(|s| !s.ends_with(".monitor"))
                .cloned()
                .collect(),
            ..Snapshot::default()
        };
        let own_pid = std::process::id().to_string();
        let mut ours = HashMap::new();
        for o in outputs {
            let Some(source) = source_names.get(&o.source) else {
                continue;
            };
            if o.properties.get("application.process.id") == Some(&own_pid) {
                let track = match o.properties.get(TRACK_PROPERTY).map(String::as_str) {
                    Some("mic") => Track::Mic,
                    Some("remote") => Track::Remote,
                    _ => continue,
                };
                ours.insert(
                    track,
                    Ours {
                        index: o.index,
                        source: source.clone(),
                    },
                );
            } else if !source.ends_with(".monitor") {
                let Some(app) = app_key(&o.properties) else {
                    continue;
                };
                // Another recorder of ours, or the inside of a virtual device such as an echo canceller.
                let not_an_app = o.properties.contains_key(TRACK_PROPERTY)
                    || o.properties.get("node.virtual").map(String::as_str) == Some("true");
                if !o.corked && !not_an_app {
                    snapshot.capturing.push(Capture {
                        index: o.index,
                        app: app.clone(),
                        source: source.clone(),
                    });
                }
                snapshot.mic_apps.insert(app);
            }
        }
        for i in inputs.into_iter().filter(|i| !i.corked) {
            if let (Some(app), Some(sink)) = (app_key(&i.properties), sink_names.get(&i.sink)) {
                snapshot.playing.push(Playback {
                    index: i.index,
                    app,
                    sink: sink.clone(),
                });
            }
        }
        Self { snapshot, ours }
    }
}

/// Tells which other apps use a microphone, whenever that changes. Only looks; it never opens a device.
pub struct MicWatcher {
    shared: Arc<Mutex<Shared>>,
}

impl MicWatcher {
    /// Whether calls can be noticed on this system.
    pub fn available() -> bool {
        std::env::var_os("PATH")
            .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("pactl").is_file()))
    }

    pub fn start(mut changed: impl FnMut(Vec<MicApp>) + Send + 'static) -> Self {
        /// Apps open and close several streams in a row.
        const SETTLE: Duration = Duration::from_millis(400);
        /// The sound server is not there, or it was restarted.
        const AGAIN: Duration = Duration::from_secs(30);
        let shared = Arc::new(Mutex::new(Shared::default()));
        let theirs = shared.clone();
        std::thread::spawn(move || {
            let mut last = None;
            while !lock(&theirs).stopping {
                let (wake, woken) = channel();
                let subscribed = subscribe(&theirs, &wake);
                drop(wake);
                let mut view = View::default();
                loop {
                    let now = view.mic_apps();
                    if now.is_some() && now != last {
                        last.clone_from(&now);
                        changed(now.unwrap_or_default());
                    }
                    let Ok(what) = woken.recv() else { break };
                    view.forget(what);
                    std::thread::sleep(SETTLE);
                    while let Ok(what) = woken.try_recv() {
                        view.forget(what);
                    }
                }
                if let Some(t) = subscribed {
                    let _ = t.join();
                }
                if !lock(&theirs).stopping {
                    std::thread::sleep(AGAIN);
                }
            }
        });
        Self { shared }
    }

    pub fn stop(&self) {
        let mut s = lock(&self.shared);
        s.stopping = true;
        if let Some(mut child) = s.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn mic_apps_of(sources: &[Device], inputs: &[SinkInput], outputs: &[SourceOutput]) -> Vec<MicApp> {
    let mut out: Vec<MicApp> = Vec::new();
    for o in outputs {
        let real = sources
            .iter()
            .any(|s| s.index == o.source && !s.name.ends_with(".monitor"));
        // Our own recorder marks its streams.
        if !real || o.corked || o.properties.contains_key(TRACK_PROPERTY) {
            continue;
        }
        let Some(key) = app_key(&o.properties) else {
            continue;
        };
        if out.iter().any(|a| a.key == key) {
            continue;
        }
        out.push(MicApp {
            name: o
                .properties
                .get("application.name")
                .cloned()
                .unwrap_or_else(|| key.clone()),
            plays: inputs
                .iter()
                .any(|i| !i.corked && app_key(&i.properties).as_ref() == Some(&key)),
            key,
        });
    }
    out.sort_by(|a, b| a.key.cmp(&b.key));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_event_asks_again_only_for_what_it_changes() {
        let of = |line| Stale::of(line);
        assert_eq!(of("Event 'change' on sink-input #12"), Some(Stale::Inputs));
        assert_eq!(of("Event 'new' on source-output #3"), Some(Stale::Outputs));
        assert_eq!(of("Event 'change' on server #0"), Some(Stale::Server));
        assert_eq!(of("Event 'remove' on sink #4"), Some(Stale::Sinks));
        assert_eq!(of("Event 'new' on source #5"), Some(Stale::Sources));
        for nothing in [
            "Event 'change' on sink #4",
            "Event 'change' on source #5",
            "Event 'new' on client #6",
            "Event 'change' on card #7",
            "Got SIGINT, exiting.",
            "",
        ] {
            assert_eq!(of(nothing), None, "{nothing}");
        }
    }

    #[test]
    fn apps_at_a_real_microphone_are_seen_and_ours_is_not() {
        let sources: Vec<Device> = serde_json::from_str(
            r#"[{"index":1,"name":"alsa_input.mic"},{"index":2,"name":"alsa_output.monitor"}]"#,
        )
        .unwrap();
        let inputs: Vec<SinkInput> = serde_json::from_str(
            r#"[{"index":5,"sink":1,"properties":{"application.process.binary":"meet"}},
                {"index":6,"sink":1,"corked":true,"properties":{"application.process.binary":"dictate"}}]"#,
        )
        .unwrap();
        let outputs: Vec<SourceOutput> = serde_json::from_str(
            r#"[{"index":1,"source":1,"properties":{"application.process.binary":"meet","application.name":"Meet"}},
                {"index":2,"source":1,"properties":{"application.process.binary":"meet"}},
                {"index":3,"source":1,"properties":{"application.process.binary":"dictate"}},
                {"index":4,"source":2,"properties":{"application.process.binary":"screen"}},
                {"index":5,"source":1,"properties":{"application.process.binary":"ew-recorder","earwitness.track":"mic"}}]"#,
        )
        .unwrap();
        let app = |key: &str, name: &str, plays| MicApp {
            key: key.into(),
            name: name.into(),
            plays,
        };
        assert_eq!(
            mic_apps_of(&sources, &inputs, &outputs),
            [app("dictate", "dictate", false), app("meet", "Meet", true)]
        );
    }

    #[test]
    fn a_look_lists_only_apps_at_real_microphones() {
        let own = std::process::id();
        let look = Look::from_parts(
            serde_json::from_str(r#"{"default_sink_name":"out"}"#).unwrap(),
            serde_json::from_str(r#"[{"index":1,"name":"out"}]"#).unwrap(),
            serde_json::from_str(
                r#"[{"index":1,"name":"out.monitor"},{"index":2,"name":"mic"},{"index":3,"name":"headset"}]"#,
            )
            .unwrap(),
            Vec::new(),
            serde_json::from_str(&format!(
                r#"[{{"index":1,"source":3,"properties":{{"application.process.binary":"meet"}}}},
                    {{"index":2,"source":3,"corked":true,"properties":{{"application.process.binary":"paused"}}}},
                    {{"index":3,"source":1,"properties":{{"application.process.binary":"screen"}}}},
                    {{"index":4,"source":2,"properties":{{"application.name":"echo","node.virtual":"true"}}}},
                    {{"index":5,"source":2,"properties":{{"application.process.binary":"other","earwitness.track":"mic"}}}},
                    {{"index":6,"source":2,"properties":{{"application.process.id":"{own}","earwitness.track":"mic"}}}}]"#
            ))
            .unwrap(),
        );
        assert_eq!(
            look.snapshot.capturing,
            [Capture {
                index: 1,
                app: "meet".into(),
                source: "headset".into()
            }]
        );
        let mut sources = look.snapshot.sources;
        sources.sort();
        assert_eq!(sources, ["headset", "mic"]);
        assert_eq!(look.ours[&Track::Mic].index, 6);
    }

    #[test]
    fn only_our_own_move_of_the_microphone_is_undone() {
        let ours = Ours {
            index: 7,
            source: "headset".into(),
        };
        let mut mic = MicRoute::default();
        assert_eq!(mic.step(&ours, None), (None, RouteReason::Default));
        assert_eq!(
            mic.step(&ours, Some("webcam")),
            (Some("webcam"), RouteReason::Default)
        );
        assert_eq!(
            mic.step(&ours, Some("headset")),
            (None, RouteReason::CallApp)
        );
        mic.pinned = Some(7);
        assert_eq!(
            mic.step(&ours, None),
            (Some(DEFAULT_SOURCE), RouteReason::Default)
        );
        // The track was restarted since: its new stream follows the default already.
        mic.pinned = Some(6);
        assert_eq!(mic.step(&ours, None), (None, RouteReason::Default));
    }
}
