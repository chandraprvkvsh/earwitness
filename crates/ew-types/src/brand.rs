//! Every user-visible or system-visible product name. Rename the product here and nowhere else.

/// Display name.
pub const NAME: &str = "Earwitness";
/// Lower-case name used in directories, unit names and stream names.
pub const SLUG: &str = "earwitness";
/// systemd user unit of the audio recorder. A fixed name means only one recording can run at a time.
pub const AUDIO_UNIT: &str = "earwitness-audio.service";
/// systemd user unit of the video recorder.
pub const VIDEO_UNIT: &str = "earwitness-video.service";
/// systemd user unit that turns finished recordings into text.
pub const JOBS_UNIT: &str = "earwitness-jobs.service";
/// systemd user timer and service that try again while notes wait for the language model server.
pub const RETRY_UNIT: &str = "earwitness-retry";
/// Overrides the data directory.
pub const DATA_DIR_ENV: &str = "EARWITNESS_DATA_DIR";
/// Property that marks our own sound streams with their track name.
pub const TRACK_PROPERTY: &str = "earwitness.track";
/// Set for a recorder that must say "ready" and "alive" on its standard output, where there is no systemd.
pub const NOTIFY_ENV: &str = "EARWITNESS_NOTIFY";
