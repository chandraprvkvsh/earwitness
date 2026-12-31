//! Shared data types: branding, paths, clocks, the meeting journal and the recorder control protocol.

pub mod brand;
pub mod clock;
pub mod control;
pub mod job;
pub mod journal;
pub mod notes;
pub mod paths;
pub mod worker;

pub use journal::{Event, Journal, Record, Source, Track};

/// `eprintln!` for a process that records: its standard error is a log, and `eprintln!` would end the process if the
/// disk that the log is on is full.
#[macro_export]
macro_rules! log_line {
    ($($arg:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($arg)*);
    }};
}

/// "1 turn", "2 turns". For words that take an "s".
pub fn plural(n: usize, one: &str) -> String {
    format!("{n} {one}{}", if n == 1 { "" } else { "s" })
}

#[cfg(test)]
mod tests {
    use super::plural;

    #[test]
    fn one_is_not_plural() {
        assert_eq!(plural(0, "turn"), "0 turns");
        assert_eq!(plural(1, "turn"), "1 turn");
        assert_eq!(plural(2, "turn"), "2 turns");
    }
}
