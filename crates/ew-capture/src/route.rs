//! Decides which output device the remote track and which input device the microphone track should record.
//! Pure logic, no system calls.

use ew_types::journal::RouteReason;
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

/// Stay on a call app's device this long after its stream disappears, because apps reopen streams.
const CALL_GRACE: Duration = Duration::from_secs(10);
/// Silence on the current device before looking at others. Doubles up to the maximum while nothing is found.
const SEARCH_AFTER: Duration = Duration::from_secs(5);
const SEARCH_MAX: Duration = Duration::from_secs(60);
/// An app must record and play for this long before the microphone follows it: dictation tools beep.
const CALL_PROOF: Duration = Duration::from_secs(3);

/// A stream playing to an output device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Playback {
    pub index: u64,
    pub app: String,
    pub sink: String,
}

/// A stream recording from an input device.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    pub index: u64,
    pub app: String,
    pub source: String,
}

/// The audio streams at one moment, without our own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub default_sink: String,
    pub sinks: Vec<String>,
    /// Streams that are not paused.
    pub playing: Vec<Playback>,
    /// Apps recording from a real microphone.
    pub mic_apps: HashSet<String>,
    /// Input devices, without the monitors of outputs.
    pub sources: Vec<String>,
    /// Streams that are not paused and record from one of `sources`.
    pub capturing: Vec<Capture>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Route {
    pub sink: String,
    pub reason: RouteReason,
}

#[derive(Debug)]
pub struct Router {
    /// Apps seen using a microphone. Remembered, because an app may close it while the user is muted.
    call_apps: HashSet<String>,
    route: Option<Route>,
    moved: Option<Instant>,
    call_seen: Option<Instant>,
    search_after: Duration,
    searched: Option<Instant>,
}

impl Default for Router {
    fn default() -> Self {
        Self {
            call_apps: HashSet::new(),
            route: None,
            moved: None,
            call_seen: None,
            search_after: SEARCH_AFTER,
            searched: None,
        }
    }
}

impl Router {
    /// `silent_for` is how long the remote track has been silent.
    pub fn decide(&mut self, snap: &Snapshot, now: Instant, silent_for: Duration) -> Route {
        self.call_apps.extend(snap.mic_apps.iter().cloned());
        if silent_for < SEARCH_AFTER {
            self.search_after = SEARCH_AFTER;
        }
        // Silence from before the last move says nothing about the current device.
        let silent_for = self
            .moved
            .map_or(silent_for, |t| silent_for.min(now.duration_since(t)));
        let route = self.choose(snap, now, silent_for);
        if self.route.as_ref().is_none_or(|r| r.sink != route.sink) {
            self.moved = Some(now);
        }
        self.route = Some(route.clone());
        route
    }

    fn choose(&mut self, snap: &Snapshot, now: Instant, silent_for: Duration) -> Route {
        let current = self
            .route
            .clone()
            .filter(|r| r.reason != RouteReason::Default && snap.sinks.contains(&r.sink));

        let calls = || {
            snap.playing
                .iter()
                .filter(|p| self.call_apps.contains(&p.app) && snap.sinks.contains(&p.sink))
        };
        if let Some(newest) = calls().max_by_key(|p| p.index) {
            // An app may play to several devices. Do not jump between them.
            let sink = match &current {
                Some(c) if calls().any(|p| p.sink == c.sink) => c.sink.clone(),
                _ => newest.sink.clone(),
            };
            self.call_seen = Some(now);
            return Route {
                sink,
                reason: RouteReason::CallApp,
            };
        }

        if let Some(old) = &self.route {
            let in_grace = self
                .call_seen
                .is_some_and(|t| now.duration_since(t) < CALL_GRACE);
            let gone = !snap.sinks.contains(&old.sink);
            if old.reason == RouteReason::CallApp && in_grace && !gone {
                return old.clone();
            }
            // The call is over or its device is gone: give the default a chance before searching.
            if old.reason == RouteReason::CallApp || gone {
                return self.found(snap.default_sink.clone(), snap);
            }
        }

        // No call app is known, for example when the user only listens. If the current device is silent, try the
        // next one that something plays to.
        let here = current
            .as_ref()
            .filter(|c| c.reason == RouteReason::Search)
            .map_or(&snap.default_sink, |c| &c.sink);
        let waited = self
            .searched
            .is_none_or(|t| now.duration_since(t) >= self.search_after);
        if silent_for >= SEARCH_AFTER && waited {
            let mut active: Vec<&String> = snap
                .sinks
                .iter()
                .filter(|s| {
                    **s == *here
                        || **s == snap.default_sink
                        || snap.playing.iter().any(|p| p.sink == **s)
                })
                .collect();
            active.sort();
            if active.len() > 1 {
                let at = active.iter().position(|s| *s == here).unwrap_or(0);
                let next = active[(at + 1) % active.len()].clone();
                self.searched = Some(now);
                self.search_after = (self.search_after * 2).min(SEARCH_MAX);
                return self.found(next, snap);
            }
        }
        match current {
            // Stay while something still plays there.
            Some(c)
                if c.reason == RouteReason::Search
                    && snap.playing.iter().any(|p| p.sink == c.sink) =>
            {
                c
            }
            _ => self.found(snap.default_sink.clone(), snap),
        }
    }

    fn found(&self, sink: String, snap: &Snapshot) -> Route {
        let reason = if sink == snap.default_sink {
            RouteReason::Default
        } else {
            RouteReason::Search
        };
        Route { sink, reason }
    }
}

/// Finds the microphone that the call app uses.
#[derive(Debug, Default)]
pub struct MicRouter {
    /// Apps that record and play right now, and since when.
    both: HashMap<String, Instant>,
    /// Apps that did so for long enough. Remembered, because an app may stop playing while nobody else talks.
    call_apps: HashSet<String>,
    source: Option<String>,
    call_seen: Option<Instant>,
    looked: bool,
}

impl MicRouter {
    /// The device to record, or `None` for the system default.
    pub fn decide(&mut self, snap: &Snapshot, now: Instant) -> Option<String> {
        self.learn(snap, now);
        let calls = || {
            snap.capturing
                .iter()
                .filter(|c| self.call_apps.contains(&c.app) && snap.sources.contains(&c.source))
        };
        if let Some(newest) = calls().max_by_key(|c| c.index) {
            // An app may record from several devices. Do not jump between them.
            if !calls().any(|c| Some(&c.source) == self.source.as_ref()) {
                self.source = Some(newest.source.clone());
            }
            self.call_seen = Some(now);
        } else {
            let in_grace = self
                .call_seen
                .is_some_and(|t| now.duration_since(t) < CALL_GRACE);
            self.source = self
                .source
                .take()
                .filter(|s| in_grace && snap.sources.contains(s));
        }
        self.source.clone()
    }

    fn learn(&mut self, snap: &Snapshot, now: Instant) {
        let both: HashSet<&String> = snap
            .capturing
            .iter()
            .map(|c| &c.app)
            .filter(|app| snap.playing.iter().any(|p| p.app == **app))
            .collect();
        self.both.retain(|app, _| both.contains(app));
        for app in both {
            let since = *self.both.entry(app.clone()).or_insert(now);
            // A call that was there before the recording needs no proof: its first words would be lost.
            if !self.looked || now.duration_since(since) >= CALL_PROOF {
                self.call_apps.insert(app.clone());
            }
        }
        self.looked = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOUD: Duration = Duration::ZERO;

    fn snap(default: &str, playing: &[(u64, &str, &str)], mic: &[&str]) -> Snapshot {
        Snapshot {
            default_sink: default.into(),
            sinks: ["a", "b", "c"].map(String::from).to_vec(),
            playing: playing
                .iter()
                .map(|(index, app, sink)| Playback {
                    index: *index,
                    app: (*app).into(),
                    sink: (*sink).into(),
                })
                .collect(),
            mic_apps: mic.iter().map(|s| (*s).into()).collect(),
            ..Snapshot::default()
        }
    }

    fn at(r: &Route) -> (&str, RouteReason) {
        (&r.sink, r.reason)
    }

    #[test]
    fn follows_the_default_without_a_call() {
        let mut r = Router::default();
        let now = Instant::now();
        let music = [(1, "player", "b")];
        assert_eq!(
            at(&r.decide(&snap("a", &music, &[]), now, LOUD)),
            ("a", RouteReason::Default)
        );
        assert_eq!(
            at(&r.decide(&snap("c", &music, &[]), now, LOUD)),
            ("c", RouteReason::Default)
        );
    }

    #[test]
    fn follows_a_call_app_and_stays_when_it_closes_the_mic() {
        let mut r = Router::default();
        let now = Instant::now();
        let streams = [(1, "player", "a"), (2, "meet", "b")];
        assert_eq!(
            at(&r.decide(&snap("a", &streams, &["meet"]), now, LOUD)),
            ("b", RouteReason::CallApp)
        );
        assert_eq!(
            at(&r.decide(&snap("a", &streams, &[]), now, LOUD)),
            ("b", RouteReason::CallApp)
        );
        // A second stream on another device does not pull us away.
        let two = [(2, "meet", "b"), (3, "meet", "c")];
        assert_eq!(
            at(&r.decide(&snap("a", &two, &[]), now, LOUD)),
            ("b", RouteReason::CallApp)
        );
        // The app moved.
        assert_eq!(
            at(&r.decide(&snap("a", &[(3, "meet", "c")], &[]), now, LOUD)),
            ("c", RouteReason::CallApp)
        );
    }

    #[test]
    fn a_dictation_tool_without_playback_changes_nothing() {
        let mut r = Router::default();
        let s = snap("a", &[(1, "player", "b")], &["dictation"]);
        assert_eq!(
            at(&r.decide(&s, Instant::now(), LOUD)),
            ("a", RouteReason::Default)
        );
    }

    #[test]
    fn returns_to_the_default_after_the_call() {
        let mut r = Router::default();
        let now = Instant::now();
        r.decide(&snap("a", &[(1, "meet", "b")], &["meet"]), now, LOUD);
        let after = snap("a", &[], &[]);
        assert_eq!(
            r.decide(&after, now + Duration::from_secs(5), LOUD).sink,
            "b"
        );
        assert_eq!(
            r.decide(&after, now + Duration::from_secs(11), LOUD).sink,
            "a"
        );
    }

    #[test]
    fn leaves_a_removed_device_at_once() {
        let mut r = Router::default();
        let now = Instant::now();
        r.decide(&snap("a", &[(1, "meet", "b")], &["meet"]), now, LOUD);
        let mut gone = snap("a", &[], &[]);
        gone.sinks.retain(|s| s != "b");
        assert_eq!(r.decide(&gone, now, LOUD).sink, "a");
    }

    #[test]
    fn searches_other_devices_only_when_silent() {
        let mut r = Router::default();
        let start = Instant::now();
        let at_s = |s| start + Duration::from_secs(s);
        let quiet = Duration::from_secs(6);
        let s = snap("a", &[(1, "listener", "b")], &[]);
        assert_eq!(r.decide(&s, start, LOUD).sink, "a");
        assert_eq!(
            at(&r.decide(&s, at_s(6), quiet)),
            ("b", RouteReason::Search)
        );
        // Sound found: stay.
        assert_eq!(r.decide(&s, at_s(20), LOUD).sink, "b");
        // Silent here too: go back to the default.
        assert_eq!(
            at(&r.decide(&s, at_s(40), quiet)),
            ("a", RouteReason::Default)
        );
    }

    #[test]
    fn silence_from_before_a_move_does_not_count() {
        let mut r = Router::default();
        let start = Instant::now();
        let at_s = |s| start + Duration::from_secs(s);
        let long = Duration::from_secs(30);
        let call = [(1, "player", "b"), (2, "meet", "c")];
        r.decide(&snap("a", &call, &["meet"]), start, LOUD);
        // The call ended and its device was silent. The default gets a fair chance before the search goes on.
        let after = snap("a", &[(1, "player", "b")], &[]);
        assert_eq!(r.decide(&after, at_s(11), long).sink, "a");
        assert_eq!(r.decide(&after, at_s(13), long).sink, "a");
        assert_eq!(r.decide(&after, at_s(17), long).sink, "b");
    }

    /// `capturing`: stream number, app, input device. `playing`: apps.
    fn mics(capturing: &[(u64, &str, &str)], playing: &[&str]) -> Snapshot {
        Snapshot {
            sources: ["built-in", "headset", "webcam"].map(String::from).to_vec(),
            capturing: capturing
                .iter()
                .map(|(index, app, source)| Capture {
                    index: *index,
                    app: (*app).into(),
                    source: (*source).into(),
                })
                .collect(),
            ..snap(
                "a",
                &playing.iter().map(|p| (1, *p, "a")).collect::<Vec<_>>(),
                &[],
            )
        }
    }

    /// Runs the steps (seconds, snapshot, expected device) through one router.
    fn check_mic(steps: &[(u64, Snapshot, Option<&str>)]) {
        let mut r = MicRouter::default();
        let start = Instant::now();
        for (s, snap, expected) in steps {
            let got = r.decide(snap, start + Duration::from_secs(*s));
            assert_eq!(got.as_deref(), *expected, "after {s} s");
        }
    }

    #[test]
    fn mic_follows_a_running_call_at_once_and_a_new_one_after_proof() {
        let call = || mics(&[(1, "meet", "headset")], &["meet"]);
        check_mic(&[(0, call(), Some("headset"))]);
        check_mic(&[
            (0, mics(&[], &[]), None),
            (1, call(), None),
            (3, call(), None),
            (4, call(), Some("headset")),
        ]);
    }

    #[test]
    fn mic_never_follows_dictation() {
        let dictate = [(9, "dictate", "webcam")];
        check_mic(&[
            (0, mics(&dictate, &["player"]), None),
            (20, mics(&dictate, &["player"]), None),
            // Two beeps are not one long sound.
            (21, mics(&dictate, &["dictate"]), None),
            (22, mics(&dictate, &[]), None),
            (25, mics(&dictate, &["dictate"]), None),
            (26, mics(&dictate, &[]), None),
        ]);
        // Next to a call, though its stream is newer.
        let both = [(1, "meet", "headset"), (9, "dictate", "webcam")];
        check_mic(&[
            (0, mics(&both, &["meet"]), Some("headset")),
            (5, mics(&both, &["meet"]), Some("headset")),
            (6, mics(&dictate, &[]), Some("headset")),
            (16, mics(&dictate, &[]), None),
        ]);
    }

    #[test]
    fn mic_moves_with_the_app_and_does_not_jump_between_its_streams() {
        let two = [(1, "meet", "headset"), (2, "meet", "webcam")];
        check_mic(&[
            (0, mics(&two[..1], &["meet"]), Some("headset")),
            (1, mics(&two, &["meet"]), Some("headset")),
            (2, mics(&two, &["meet"]), Some("headset")),
            (3, mics(&two[1..], &["meet"]), Some("webcam")),
            // Nobody else talks, so the app stopped playing.
            (60, mics(&two[1..], &[]), Some("webcam")),
        ]);
    }

    #[test]
    fn mic_rides_out_a_reopened_stream_and_then_returns_to_the_default() {
        let call = || mics(&[(1, "meet", "headset")], &["meet"]);
        check_mic(&[
            (0, call(), Some("headset")),
            (1, mics(&[], &["meet"]), Some("headset")),
            (9, call(), Some("headset")),
            (18, mics(&[], &["meet"]), Some("headset")),
            (19, mics(&[], &["meet"]), None),
            (60, mics(&[], &["meet"]), None),
            // Known by now, so no words are lost.
            (61, call(), Some("headset")),
        ]);
    }

    #[test]
    fn mic_leaves_a_removed_device_at_once() {
        let mut gone = mics(&[], &["meet"]);
        gone.sources.retain(|s| s != "headset");
        check_mic(&[
            (
                0,
                mics(&[(1, "meet", "headset")], &["meet"]),
                Some("headset"),
            ),
            (1, gone, None),
            // Back again, but nobody uses it.
            (2, mics(&[], &["meet"]), None),
        ]);
    }

    #[test]
    fn mic_ignores_a_device_that_is_not_an_input() {
        check_mic(&[(0, mics(&[(1, "meet", "a.monitor")], &["meet"]), None)]);
    }
}
