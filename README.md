# Earwitness

A meeting recorder that keeps your meetings on your computer. It records your microphone and what you hear (and, if
you want, the screen), writes a transcript of Hindi, Hinglish and English on your own GPU, and can have notes written
by a language model that you run yourself.

**Status: early.** Version 0.1.0, built from source. **Not yet used with real meetings**: it has been tested with made-up
meetings, virtual sound devices and short clips of read speech, mostly on Linux. **macOS is experimental and largely
untested.** Do not rely on it for anything you cannot afford to lose; see [Known limits](#known-limits).

[Quickstart](#quickstart) · [Screenshots](#screenshots) · [Use](#use) · [Privacy](#privacy) ·
[Troubleshooting](#troubleshooting) · [Known limits](#known-limits) · [macOS](#macos)

![A meeting: summary and tasks on the left, shared screen and transcript on the right](docs/screenshots/meeting-light.png)

## Quickstart

Linux (Debian or Ubuntu packages are checked for you). You need Rust 1.92+, Node.js 22.12+, a GPU with Vulkan, and
about 4.5 GB free for the model download and conversion, plus several GB for the build. For a Mac see [macOS](#macos).

```
git clone https://github.com/chandraprvkvsh/earwitness earwitness && cd earwitness
./install.sh --dry-run                # changes nothing; prints the apt line for missing packages
./install.sh                          # builds, installs into ~/.local; no sudo
~/.local/bin/earwitness-cli models pull   # shows sizes and licences, asks, then downloads 3.1 GB
~/.local/bin/earwitness-cli doctor        # checks the setup
```

Install the packages that `--dry-run` names **before** you build: without the Vulkan ones the installer only warns and
builds without GPU support.

Then tell everyone in the meeting, get their agreement ([Consent and the law](#consent-and-the-law)), and start
"Earwitness" from the applications menu, or:

```
earwitness-cli record start --title "First test"
earwitness-cli record stop            # transcription starts by itself
earwitness-cli list                   # shows the meeting id
earwitness-cli show <id> --transcript
```

(This needs `~/.local/bin` on your `PATH`.) Notes, tasks and questions also need a language model server of your own;
see [Notes](#notes).

## Screenshots

All pictures show made-up data.

| Meetings | Tasks |
|---|---|
| ![List of meetings](docs/screenshots/library-light.png) | ![Tasks from all meetings](docs/screenshots/actions-light.png) |
| **Ask** | **Record** |
| ![A question and its answer](docs/screenshots/ask-light.png) | ![Record a meeting](docs/screenshots/record-light.png) |
| **While recording (stand-in devices), dark** | **A meeting, dark** |
| ![Recording](docs/screenshots/recording-dark.png) | ![A meeting in the dark theme](docs/screenshots/meeting-dark.png) |

## The app

| View | What is there |
|---|---|
| Meetings | All meetings by day, with search in what was said, titles and notes |
| A meeting | Summary, tasks, decisions, transcript, player, screen recording, clips, export as Markdown |
| Tasks | Tasks from all meetings, by date or by meeting |
| Ask | Questions about one meeting or all, answered with the lines they come from |
| Activity | What was recorded, transcribed, deleted and what went wrong |
| Storage | What takes up space, and deletion |
| Settings | Recording, appearance, speech models, language model server, health check |

**Ctrl K** (Cmd K on a Mac) opens one field to search meetings and what was said, open a view and run commands.
**Ctrl 1** to **6** go to the views in the menu, and **?** lists all keyboard shortcuts.

## What it does

- Records any meeting app (in a browser or on the desktop) from the system's sound, without plugins or bots. Your
  side and the others' are separate files. It follows the output device that the call app really uses.
- Survives crashes: what was written stays, and `earwitness-cli record recover` finishes it.
- Transcribes on your GPU after the meeting, with speakers, and shows Hindi in Devanagari or in Latin letters.
- With your own model server: title, summary, decisions, tasks, chapters, and questions answered from what was said.
  Tasks and answers point to the lines they come from; what the lines do not bear out is marked "unsupported".
- Search, playback that follows the transcript, sound clips, and deletion of video, sound or everything.
- An "Activity" view: what was recorded, which devices were used, what transcription and notes did, what was deleted
  and what went wrong, per meeting or all together, with search and export. It is kept on this computer for 90 days
  (at most 5000 entries) and holds no transcript text, titles or keys.

## What it does not do

- No cloud, account, telemetry or update check. No bot joins your call.
- No live transcript, and no phone calls.
- No notes without a model server that you provide. No model is bundled.
- It does not mute when you mute in the call app: use its own mute button, or `earwitness-cli record mute`.
- It is not a legal record. Transcripts and notes contain mistakes; check what matters against the sound.

## Requirements

- Linux with a systemd user session, PipeWire or PulseAudio, and GStreamer. Developed on Ubuntu 26.04 with GNOME on
  Wayland; other systems are untried.
- For transcription, a GPU with Vulkan and about 1.6 GB of free memory (tried on one 4 GB NVIDIA GPU). On the
  processor it is several times slower than real time and very hot: not usable.
- To build: Rust 1.92 or later ([rustup](https://rustup.rs)), Node.js 22.12 or later, and the system packages that the
  installer names. The build downloads Rust crates, npm packages and a prebuilt speech library (sherpa-onnx, from
  GitHub, SHA-256 checked), needs several GB of disk and takes a while.
- About 3.1 GB to download for the models, about 1.1 GB kept.

## Install options and updates

On GNOME, `./install.sh --mute-key '<Super><Shift>m'` also adds a shortcut that mutes and unmutes from any app. It
changes a setting of your desktop, so it is only done when you ask; `--dry-run` shows it first. A key that is in use is
refused. The app lists the key under "Keyboard shortcuts". On other desktops bind
`earwitness-cli record mute --toggle --notify` yourself. A notification says whether you are muted now, or that it did
not work. "Do not disturb" hides the first kind; the tray icon shows the state too.

`--prefix DIR` installs elsewhere. Run `./install.sh` again after `git pull` to update. `./uninstall.sh` removes the
programs, the shortcut, the desktop entry and the icon; your recordings, notes, models and settings in
`~/.local/share/earwitness` stay.

## Use

```
earwitness-cli record start --title "Weekly sync" [--video]
earwitness-cli record mute            # and: record mute --off, or --toggle
earwitness-cli record status
earwitness-cli record stop            # transcription then starts by itself
earwitness-cli list
earwitness-cli show <id> --transcript [--roman]
earwitness-cli search pricing
earwitness-cli transcribe <id> --again --language english   # or hindi, hinglish
earwitness-cli clip <id> --from 1:00 --to 1:30 --out clip.wav
earwitness-cli delete <id> --scope everything --yes         # cannot be undone
```

`earwitness-cli --help` lists the rest. The language is Hinglish unless you choose another; it is not detected.

### Notes

Write an env file:

```
LOCAL_LLM_BASE_URL=http://localhost:8000/v1
LOCAL_LLM_MODEL=name-of-the-model
LOCAL_LLM_API_KEY=only-if-needed
```

Keep it private (`chmod 600`), then:

```
earwitness-cli notes setup --env-file /path/to/file
earwitness-cli notes check            # sends a test sentence, nothing from a meeting
earwitness-cli notes make             # makes the notes that wait
earwitness-cli ask "What did we decide about pricing?"
```

The server must speak the OpenAI protocol over `http://` (**https is not supported**) and be on this computer or a
private network. It was tried with only one server and one model; others are untried.

## Models

The models have their own licences, separate from this program's. The table states what each publisher's page or
licence file said on 2027-01-01. UNCHECKED: the licences and terms of the data and base models they were trained from
(tara's page names Whisper
large-v3 as its base and the Gram Vaani corpus as training data), of the FLEURS and HiACC clips used below, and of the converted copies
as redistributions. Check them yourself before commercial use or redistribution.

Downloaded by you from their publishers, checked by size and SHA-256, never part of this repository. Sources and exact
versions: `crates/ew-models/files.toml`.

| Model | For | Licence | Download |
|---|---|---|---|
| [Trelis/tara](https://huggingface.co/Trelis/tara) | speech to text | Apache-2.0 | 3.1 GB (1.1 GB kept after conversion) |
| [Silero VAD](https://github.com/snakers4/silero-vad) | finding speech | MIT | 0.6 MB |
| [pyannote segmentation 3.0](https://huggingface.co/csukuangfj/sherpa-onnx-pyannote-segmentation-3-0) | speaker changes | MIT | 1.5 MB |
| [NVIDIA TitaNet-S](https://catalog.ngc.nvidia.com/orgs/nvidia/nemo/models/titanet_small) | telling voices apart | Apache-2.0 (the NeMo licence) | 40 MB |

## How good is it? (Hinglish)

Measured on **20 clips, 173 seconds in all**, of openly licensed **read speech** (6 Hindi and 6 English from FLEURS,
8 Hinglish from HiACC), on one 4 GB NVIDIA GPU. This says little about real meetings, with people talking over each other,
far microphones, accents, noise and names. Measure your own: [bench/README.md](bench/README.md).

Word error rate (words wrong, missing or added per 100; lower is better). "Ignoring script" counts दिवाली and
"diwali" as the same word.

| | as written | ignoring script and spelling |
|---|---|---|
| All 20 clips | 8.0 % | 5.2 % |
| Hinglish (8) | 8.2 % | 6.8 % |
| Hindi (6) | 12.7 % | 5.9 % |
| English (6) | 3.3 % | 2.4 % |
| The same clips three times in one 12-minute recording | 11.0 % | 9.1 % |

- Speed: processing took 0.27 of the recording's length for the 12-minute file (0.49 to 0.72 on single short clips).
- Speakers: on 28 conversations put together from clips, the number was right in 27, and 3 % of the time went to the
  wrong voice. The threshold was chosen on the same clips, so expect worse.
- Notes: on made-up meetings, the planted tasks were found and unanswerable questions were answered "not found". The
  same person wrote the meetings and the prompts, so this is not evidence of how it does on yours.
- Not measured: real meetings, both sides at once, music or laughter, meetings longer than 12 minutes.

## Privacy

- Recordings, transcripts and notes are in `~/.local/share/earwitness`, readable only by your user. **They are not
  encrypted**: use disk encryption.
- The installed program uses the network for `models pull` (GitHub and Hugging Face, HTTPS) and, only if you set it
  up, for your model server. Building it also downloads dependencies (see [Requirements](#requirements)).
- **The model server is spoken to in plain HTTP.** Transcript text, your questions and the API key go unencrypted.
  On a shared or untrusted network others can read them. Use a server on this computer (`localhost`), or a network or
  tunnel that you trust. Only loopback and private addresses are accepted.
- The player serves media on `127.0.0.1` with a new secret for each start.

### Upgrades

Before a new version changes the database, it keeps a copy of the old one as `earwitness.db.before-upgrade` in the
data directory, readable only by you. To go back to the older version, close Earwitness, remove `earwitness.db` and the
files beginning with `earwitness.db-`, and rename the copy to `earwitness.db`; what happened since is then missing from
the list. The copy holds the old text, so it is removed as soon as you delete a meeting, its media, a note or a task,
and otherwise when Earwitness is used after 14 days.

### What deletion cannot do

"Delete" removes the files and database rows and compacts the database. It cannot reach:

- exports (also of the activity), clips and copies that you made, backups and file system snapshots;
- blocks that an SSD still holds;
- the logs or caches of your model server, which has received the text.

## Consent and the law

Recording people is regulated, and the rules differ between countries and states: in many places everyone in the
conversation must be told, or must agree. Workplaces and data protection laws add rules on keeping and sharing
recordings and transcripts. Find out what applies to you, tell the people, and get their agreement before you record.
The app asks you to confirm this; the command line does not. This is not legal advice, and the responsibility is yours.

## Troubleshooting

| Problem | Try |
|---|---|
| Something does not work | `earwitness-cli doctor` |
| `earwitness-cli` not found | Add `~/.local/bin` to `PATH`, or log in again |
| The build fails | `./install.sh --dry-run` names missing packages |
| `doctor` says a model is missing | `earwitness-cli models pull`. Without internet on this computer: `models pull --from DIR` with the files fetched elsewhere |
| The installer warned "building without Vulkan" | Install the packages it names, then run `./install.sh` again |
| Wrong language in a transcript | `earwitness-cli transcribe <id> --again --language english` (or `hindi`, `hinglish`) |
| The model server address is refused | It must begin with `http://` and resolve only to this computer or a private network |
| Transcription is very slow, or the wrong GPU is used | `earwitness-cli gpu`, then `gpu use <name>`. An integrated GPU is several times slower |
| A meeting stays without a transcript | `earwitness-cli models list`, then `earwitness-cli transcribe` |
| It pauses while transcribing | The processor is at 88 °C or more; it goes on below 80 °C |
| Notes stay waiting | `earwitness-cli notes check`. Background work sees only the env file, not your shell's variables |
| A side is silent | `earwitness-cli record status`; check the microphone and the output that the call app uses, or without a call the system's default ones |
| A recording was cut off | `earwitness-cli record recover` |
| No tray icon | The desktop needs AppIndicator support (on GNOME an extension) |
| No screen to choose for video | `xdg-desktop-portal` and your desktop's portal backend must run |

## Known limits

- Not yet used with real meetings. Also not tried: real call apps, real and Bluetooth devices, unplugging, suspend, a full disk, the tray
  and "Record?" prompt on a real desktop, the file dialogs, screen readers.
- One microphone and one output are recorded at a time. On Linux both follow the call app: a program that records and
  plays sound at once. A call that begins during a recording is followed after about 4 seconds, and the system's default
  microphone is recorded until then, and again 10 seconds after the call app closes its own. A dictation tool that also
  plays sound for over 3 seconds, or dictation in a browser that plays something, is taken for a call. On macOS the
  microphone is always the system's default one.
- A mute key that works in any app needs a shortcut of the desktop; see [Install options](#install-options-and-updates). It was tried against a
  separate settings file, not by pressing it on a real desktop.
- The language is set per meeting and is not detected.
- The others' track is held in memory while speakers are worked out (estimated up to 0.8 GB per hour).
- Search finds whole words. Clips are sound only.
- The second check sometimes turns down true tasks and answers. Titles, summaries and chapter names are not checked.
- GPU temperature is not watched.
- No ready-made packages.

## macOS

**Experimental and largely untested.** For Apple Silicon and macOS 15 or later. It has been built, installed and used
to transcribe on one Mac, with a first day of use; the [list of things to try](docs/MACOS.md#5-what-to-try) has not been
gone through. [docs/MACOS.md](docs/MACOS.md) says how to build it, what to allow, and what to report.

## More

[Design](docs/DESIGN.md) · [Security](SECURITY.md) · [Contributing](CONTRIBUTING.md) ·
[Third-party software](THIRD_PARTY.md) · Licence: [Apache-2.0](LICENSE), [NOTICE](NOTICE).
Copyright The Earwitness Authors. Models and third-party software keep their own licences.
