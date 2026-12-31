//! The level of a track over the last seconds.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

/// How far back the level of `record status` looks, so that a pause between sentences does not look like a dead track.
const RECENT: Duration = Duration::from_secs(10);

/// The loudest level of the last seconds.
#[derive(Debug, Default)]
pub struct Recent(VecDeque<(Instant, f64)>);

impl Recent {
    pub fn push(&mut self, at: Instant, db: f64) {
        self.0
            .retain(|(t, _)| at.saturating_duration_since(*t) < RECENT);
        self.0.push_back((at, db));
    }

    /// -200 if there was no level in that time, as for digital silence.
    pub fn peak_db(&self, now: Instant) -> f64 {
        self.0
            .iter()
            .filter(|(t, _)| now.saturating_duration_since(*t) < RECENT)
            .fold(-200.0, |max, (_, db)| max.max(*db))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recent_level_outlasts_a_pause_but_not_for_ever() {
        let begun = Instant::now();
        let at = |s| begun + Duration::from_secs(s);
        let mut recent = Recent::default();
        assert_eq!(recent.peak_db(at(0)), -200.0);
        recent.push(at(0), -20.0);
        recent.push(at(3), -200.0);
        assert_eq!(recent.peak_db(at(9)), -20.0);
        assert_eq!(recent.peak_db(at(10)), -200.0);
    }
}
