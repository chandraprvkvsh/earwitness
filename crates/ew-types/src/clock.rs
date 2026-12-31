//! Clocks. Tracks are aligned with `CLOCK_MONOTONIC`, which GStreamer's system clock also uses on Linux. It stands
//! still while Linux sleeps and goes on while macOS sleeps.

use rustix::time::{ClockId, clock_gettime};
use std::time::{SystemTime, UNIX_EPOCH};

fn read(id: ClockId) -> u64 {
    let t = clock_gettime(id);
    t.tv_sec as u64 * 1_000_000_000 + t.tv_nsec as u64
}

/// Nanoseconds on the monotonic clock, only comparable within one boot.
pub fn mono_ns() -> u64 {
    read(ClockId::Monotonic)
}

/// Total time this boot has spent suspended.
#[cfg(target_os = "linux")]
pub fn suspended_ns() -> u64 {
    // Read monotonic first, so a delay between the reads cannot make the result negative.
    let mono = mono_ns();
    read(ClockId::Boottime).saturating_sub(mono)
}

/// Time spent suspended since the first call.
#[cfg(not(target_os = "linux"))]
pub fn suspended_ns() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    // On macOS `Instant` stands still during sleep and the monotonic clock does not. UNVERIFIED on a Mac.
    static BEGIN: OnceLock<(Instant, u64)> = OnceLock::new();
    let (instant, mono) = BEGIN.get_or_init(|| (Instant::now(), mono_ns()));
    let awake = instant.elapsed().as_nanos() as u64;
    (mono_ns() - mono).saturating_sub(awake)
}

/// Milliseconds since the Unix epoch.
pub fn wall_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// Identifies the current boot, because monotonic times from different boots cannot be compared.
pub fn boot_id() -> Option<String> {
    let id = if cfg!(target_os = "macos") {
        let out = std::process::Command::new("/usr/sbin/sysctl")
            .args(["-n", "kern.bootsessionuuid"])
            .output()
            .ok()?;
        String::from_utf8(out.stdout).ok()?
    } else {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?
    };
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}
