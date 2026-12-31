//! Keeping the computer cool: when to pause and when to stop the work.

use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Names a file with a temperature, instead of the sensor. For tests.
pub const TEMP_FILE_ENV: &str = "EARWITNESS_TEMP_FILE";

/// At or above this the work pauses.
pub const PAUSE: i32 = 88;
/// Below this it goes on.
pub const RESUME: i32 = 80;
/// At or above this it is stopped.
pub const STOP: i32 = 95;

/// What this computer says about its heat.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// Temperature of the processor in degrees Celsius.
    Degrees(i32),
    /// How fast macOS lets the processor run, in percent. Below 100 it is holding it back because of heat.
    SpeedLimit(u8),
    /// The computer does not tell.
    Unknown,
}

/// The heat of this computer now.
pub fn read() -> Reading {
    let real = if cfg!(target_os = "macos") {
        // No temperature without unsafe code or root. `pmset` says when macOS holds the processor back, but on Apple
        // silicon it often says nothing; the pressure level is there on both.
        match output("/usr/bin/pmset", &["-g", "therm"]).map_or(Reading::Unknown, |o| pmset(&o)) {
            Reading::Unknown => output("/usr/bin/notifyutil", &["-g", PRESSURE])
                .map_or(Reading::Unknown, |o| pressure(&o)),
            said => said,
        }
    } else {
        sensor(Path::new("/sys/class")).map_or(Reading::Unknown, Reading::Degrees)
    };
    match std::env::var_os(TEMP_FILE_ENV) {
        Some(file) => {
            let fake = fs::read_to_string(file)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            overridden(real, fake, cfg!(debug_assertions))
        }
        None => real,
    }
}

/// The reading when the test file is named. Only a debug build takes the file at its word. A release build lets it
/// make things hotter, never cooler, so that a variable left in the environment cannot switch the stop off.
fn overridden(real: Reading, fake: Option<i32>, trusted: bool) -> Reading {
    if trusted {
        return fake.map_or(Reading::Unknown, Reading::Degrees);
    }
    match (real, fake) {
        (Reading::Degrees(r), Some(f)) => Reading::Degrees(r.max(f)),
        (_, Some(f)) if f >= PAUSE => Reading::Degrees(f),
        _ => real,
    }
}

/// What `pmset -g therm` of macOS says. It often says nothing, above all on Apple silicon.
fn pmset(output: &str) -> Reading {
    output
        .lines()
        .filter_map(|line| line.trim().split_once('='))
        .find(|(name, _)| name.trim() == "CPU_Speed_Limit")
        .and_then(|(_, value)| value.trim().parse().ok())
        .map_or(Reading::Unknown, Reading::SpeedLimit)
}

const PRESSURE: &str = "com.apple.system.thermalpressurelevel";

fn output(program: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(program).args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The thermal pressure that macOS publishes: 0 nominal, 1 moderate, 2 heavy, 3 trapping, 4 sleeping. Heavy pauses
/// the work and above that stops it; they are given as the speed limits that [`advise`] acts on that way.
fn pressure(output: &str) -> Reading {
    let mut words = output.split_whitespace();
    if words.next() != Some(PRESSURE) {
        return Reading::Unknown;
    }
    match words.next().and_then(|level| level.parse::<u8>().ok()) {
        Some(0 | 1) => Reading::SpeedLimit(100),
        Some(2) => Reading::SpeedLimit(70),
        Some(3 | 4) => Reading::SpeedLimit(50),
        _ => Reading::Unknown,
    }
}

/// The most threads to use: one if nothing would tell us that it is too hot.
pub fn threads(reading: Reading, wanted: usize) -> usize {
    match reading {
        Reading::Unknown => 1,
        _ => wanted,
    }
}

/// How long to rest after a piece of work that took `worked`: only if the computer does not tell its heat.
pub fn rest(reading: Reading, worked: Duration) -> Option<Duration> {
    (reading == Reading::Unknown)
        .then(|| worked.clamp(Duration::from_secs(2), Duration::from_secs(30)))
}

fn sensor(class: &Path) -> Option<i32> {
    let read = |path: &Path| fs::read_to_string(path).ok().map(|s| s.trim().to_owned());
    let degrees = |path: &Path| read(path)?.parse::<i32>().ok().map(|m| m / 1000);
    let list = |dir: &str| {
        fs::read_dir(class.join(dir))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
    };
    const CPU: [&str; 4] = ["k10temp", "coretemp", "zenpower", "cpu_thermal"];
    let chip = list("hwmon")
        .filter(|d| read(&d.join("name")).is_some_and(|n| CPU.contains(&n.as_str())))
        .filter_map(|d| degrees(&d.join("temp1_input")))
        .max();
    chip.or_else(|| {
        list("thermal")
            .filter(|d| {
                read(&d.join("type"))
                    .is_some_and(|t| t.contains("pkg") || t.contains("cpu") || t == "acpitz")
            })
            .filter_map(|d| degrees(&d.join("temp")))
            .max()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Advice {
    Work,
    Pause,
    Stop,
}

/// What to do at a temperature, given whether the work is paused now.
pub fn advise(reading: Reading, paused: bool) -> Advice {
    match reading {
        Reading::Degrees(t) if t >= STOP => Advice::Stop,
        Reading::Degrees(t) if t >= PAUSE || (paused && t >= RESUME) => Advice::Pause,
        Reading::SpeedLimit(limit) if limit <= 50 => Advice::Stop,
        Reading::SpeedLimit(limit) if limit < 100 => Advice::Pause,
        _ => Advice::Work,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_at_88_goes_on_below_80_and_stops_at_95() {
        use Advice::{Pause, Stop, Work};
        for (t, paused, want) in [
            (87, false, Work),
            (88, false, Pause),
            (87, true, Pause),
            (80, true, Pause),
            (79, true, Work),
            (94, false, Pause),
            (95, false, Stop),
            (95, true, Stop),
        ] {
            assert_eq!(advise(Reading::Degrees(t), paused), want, "{t} {paused}");
        }
        assert_eq!(advise(Reading::Unknown, true), Work);
    }

    #[test]
    fn reads_the_processor_and_not_the_disk() {
        let tmp = tempfile::tempdir().unwrap();
        for (dir, name, value) in [("hwmon0", "nvme", "99000"), ("hwmon1", "k10temp", "61250")] {
            let dir = tmp.path().join("hwmon").join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("name"), format!("{name}\n")).unwrap();
            fs::write(dir.join("temp1_input"), value).unwrap();
        }
        assert_eq!(sensor(tmp.path()), Some(61));
        assert_eq!(sensor(&tmp.path().join("none")), None);
    }

    #[test]
    fn a_test_file_cannot_switch_the_stop_off_in_a_release_build() {
        use Reading::{Degrees, SpeedLimit, Unknown};
        for (real, fake, want) in [
            (Degrees(96), Some(50), Degrees(96)),
            (Degrees(96), None, Degrees(96)),
            (Degrees(60), Some(96), Degrees(96)),
            // Without a sensor a cool file must not end the careful mode.
            (Unknown, Some(50), Unknown),
            (Unknown, Some(96), Degrees(96)),
            (SpeedLimit(70), Some(50), SpeedLimit(70)),
        ] {
            assert_eq!(overridden(real, fake, false), want, "{real:?} {fake:?}");
        }
        assert_eq!(overridden(Degrees(96), Some(50), true), Degrees(50));
    }

    #[test]
    fn macos_speed_limit_is_a_signal_and_silence_is_not() {
        let slow = "Note: No thermal warning level has been recorded\n\
                    2026-01-01 CPU Power notify\n\tCPU_Scheduler_Limit \t= 100\n\
                    \tCPU_Available_CPUs \t= 8\n\tCPU_Speed_Limit \t= 70\n";
        assert_eq!(pmset(slow), Reading::SpeedLimit(70));
        let fine = "\tCPU_Speed_Limit \t= 100\n";
        assert_eq!(pmset(fine), Reading::SpeedLimit(100));
        let silent = "Note: No thermal warning level has been recorded\n\
                      Note: No performance warning level has been recorded\n\
                      Note: No CPU power status has been recorded\n";
        assert_eq!(pmset(silent), Reading::Unknown);
        assert_eq!(pmset("CPU_Speed_Limit = junk"), Reading::Unknown);
        assert_eq!(advise(Reading::SpeedLimit(100), false), Advice::Work);
        assert_eq!(advise(Reading::SpeedLimit(99), false), Advice::Pause);
        assert_eq!(advise(Reading::SpeedLimit(50), false), Advice::Stop);
    }

    #[test]
    fn the_pressure_level_of_macos_is_read() {
        let level = |n: &str| pressure(&format!("{PRESSURE} {n}\n"));
        assert_eq!(advise(level("0"), false), Advice::Work);
        assert_eq!(advise(level("1"), false), Advice::Work);
        assert_eq!(advise(level("2"), false), Advice::Pause);
        assert_eq!(advise(level("3"), false), Advice::Stop);
        assert_eq!(level("junk"), Reading::Unknown);
        assert_eq!(pressure(""), Reading::Unknown);
        assert_eq!(pressure("something else 0"), Reading::Unknown);
    }
}
