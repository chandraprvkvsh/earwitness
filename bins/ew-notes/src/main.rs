//! Third stage of a job: writes notes from the transcript. See [`ew_types::worker`]. The only worker that talks to
//! the network, and only to the language model server that the user chose.

use ew_intel::{Client, Config, Fault, make_notes};
use ew_types::job::{Report, Request, Stage};
use ew_types::worker::{Result, Say, serve};
use std::process::ExitCode;

fn main() -> ExitCode {
    serve(|request, say| match request.stage {
        Stage::Notes => notes(request, say),
        Stage::Plan | Stage::Text => Err("this is the work of the speech workers".into()),
    })
}

fn notes(request: &Request, say: Say<'_>) -> Result<()> {
    let input = request.notes.as_ref().ok_or("there is no transcript")?;
    let made = Config::load(input.env_file.as_deref())
        .and_then(|config| Client::new(&config))
        .and_then(|client| make_notes(&client, input));
    say(match made {
        Ok(notes) => Report::Notes { notes },
        // Wrong settings are put right by the user, so the job waits for that as well.
        Err(Fault::Unavailable(message) | Fault::Settings(message)) => {
            Report::Unavailable { message }
        }
        Err(e @ (Fault::TooLong | Fault::Unusable(_))) => Report::Failed {
            message: e.to_string(),
        },
    })
}
