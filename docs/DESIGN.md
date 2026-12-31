# Earwitness design
Local-first meeting recorder for Linux and macOS. Rust + Tauri 2 (React/TypeScript/Vite UI). One repo.
Priority: never lose a recording, keep data private, transcript quality, then UI polish.

## Layout
crates/{ew-types,ew-capture,ew-store,ew-models,ew-audio,ew-voice,ew-speech,ew-intel,ew-core},
bins/{ew-recorder,ew-planner,ew-worker,ew-notes,earwitness-cli},
app/{src-tauri,ui}, bench/, tests/{e2e,ui}/.
- ew-recorder: one process for audio, one for video (systemd user units on Linux, our own supervisor on macOS). ew-planner, ew-worker and ew-notes:
  one job stage per process, then exit (frees GPU; a deletion or a recording can end it at once). They write nothing;
  the runner in ew-core stores their results.
- trait CaptureBackend { start(cfg, sink); stop() -> TrackSummary; mute_mic(bool) }
- trait Transcriber { transcribe(pcm16k, lang_profile) -> Decoded }

## Stack
- Linux capture: gstreamer crate + ashpd portal. Audio via pulsesrc (`pipewiresrc` can link to
  both the old and the new device after a default change), slave-method=
  re-timestamp + audiorate, unbuffered filesink, shared monotonic clock, new part per restart, never overwrite;
  a declined share dialog must not restart-loop; journal suspend. macOS: see below.
- ASR: whisper-rs low-level decode/get_logits with our own greedy token loop (Tara's real token ids, suppression,
  repetition check, retry), Vulkan/Metal. Fallbacks: ct2rs-sys, then a Python sidecar.
- Diarization and VAD: sherpa-onnx crate, CPU, prebuilt archive fetched by `scripts/fetch-sherpa.sh`, SHA-256 checked
  there and in ew-voice/build.rs. Never link it into one program with whisper.cpp: both contain the same C++
  templates built by different compilers, and ONNX Runtime then aborts at start. Hence two workers. DB: rusqlite bundled.
- Media playback: loopback HTTP server (random port, per-launch token, Host check, artifact ids, range requests);
  WebKitGTK cannot play asset:// URLs. All else through Tauri commands, strict CSP, minimal permissions.
- LLM: OpenAI-compatible client to a model server that the user runs, thinking off; private/loopback addresses only,
  re-check after DNS, no redirects; key from keychain or env file. UI states text leaves this computer
  unencrypted and that deletion cannot clear that server's logs. Server down: queue the job.
- Extra tables: chapters, action_items, highlights, qa, item_evidence, qa_citations, settled_items. Deleting a meeting
  removes saved answers citing it, and those for which the model read it. User-edited items are never overwritten.
- Licences: cargo-deny allows MIT, Apache-2.0, BSD, ISC, Zlib, Unicode, Unlicense, MPL-2.0 only (and, for single crates, the exceptions in deny.toml).
  Do not bundle x264/GStreamer in packages.
- CI: Linux every push (fmt, clippy, tests, deny, UI, scans); macOS build+tests on main and on demand.

## Early findings that shaped the design
- Tara via our whisper.cpp token loop works (q5_0, RTF 0.21 on a 4 GB NVIDIA GPU). CPU is not a usable fallback.
- Vulkan device 0 is the integrated GPU: select the device explicitly. Tara invents text on silence: VAD required.
- Fragmented MP4 does not seek reliably in WebKit: remux (no re-encode) to normal MP4 on finalise and recovery.
- WebKit caches played media in an unlinked temp file: close the player before deleting a meeting.

## macOS (docs/MACOS.md lists what is unverified)
- macOS 15 or later, Apple Silicon. screencapturekit crate: one stream each for the microphone, the sound of all apps,
  and the main display, so that one failing leaves the others. No AVFoundation way for older systems: one path to test.
- Sound: mono 16-bit FLAC in blocks of 4096 samples at the device's rate, written unbuffered. Each block is decoded by
  claxon and compared before it is written, so there is no PCM stage. Gaps over 20 ms become silence, over 10 s a new part.
- Screen: videotoolbox crate, H.264, no B-frames, fragments of 2 s written by our own code. The playback file is made by
  our own code too, and replaces the recording only if index and every picture are the same byte for byte. It is not
  decoded: there is no safe decoder at hand. GStreamer decodes both files in the Linux tests.
- `recover.rs` finds complete fragments and swaps files on both systems; only making and checking a file differ.
- Processes: not launchd. macOS gives permissions to the app that started a process, and a launchd job has none.
  `earwitness-cli supervise` leaves its parent, restarts a crashed recorder with the limits of the systemd units, and
  passes a lock to it as its standard input, so that a recorder without supervisor is still seen and stopped. Exit
  codes 3 (declined) and 4 (no permission) end it. Debug builds use it on Linux if EARWITNESS_SUPERVISOR is set.
  Until sound is recorded it ends with the program that started it (a pipe as its standard input), and `record stop`
  cancels the start: it removes the pointer, without which a start does not go on, and then stops the recorder. A failed
  start says the last reason the recorder gave (on a locked Mac: unlock it). The pause before a restart doubles from
  200 ms up to 30 s. After 30 failures in a row it gives up (about 12 minutes), unless the last run lasted 20 s or more,
  so that a sleeping display does not end the screen recording within seconds.

## Data
`~/Library/Application Support/Earwitness/` on macOS, on Linux `~/.local/share/earwitness/` (0700, files 0600): `earwitness.db`, `models/`,
`meetings/<uuid>/{journal.jsonl, parts/001/{mic.flac,remote.flac,screen.mp4}, derived/{mix.ogg,poster.jpg}}`.
A new part starts on pause/resume or capture restart. Originals are never re-encoded.
A fragmented `screen.mp4` is removed once `derived/screen-NNN.mp4` (remux, no re-encode) is verified: every picture
listed in the complete fragments decodes and the length matches (macOS: is the same byte for byte). If not, both are kept. Audio originals are kept.
Damage (unexpected boxes, gaps in fragment numbers, fragments inside the unread rest) also keeps the original. A
failed attempt is repeated only by `record recover`.

SQLite: WAL, synchronous=FULL, foreign_keys, secure_delete. Tables: meetings, parts, artifacts, speakers,
segments, notes, jobs, deletions (content-free receipts). FTS5 for segments and notes with
`tokenize="unicode61 remove_diacritics 0 categories 'L* N* Co Mn Mc'"` (keeps Hindi words whole) and secure-delete.
States: recording, finalizing, queued, processing, ready, reviewed, interrupted, failed.

## Deletion scopes
video | audio | audio+video (transcript kept) | everything. Refuse while recording; cancel jobs; commit intent
(resumes after crash); unlink + fsync; delete rows; FTS optimize; VACUUM; WAL truncate; verify; only then say
"Deleted". Links are never followed; a linked meeting directory is refused.
Each recorder holds a shared lock on its meeting directory; deletion and recovery leave a held meeting alone, and a
running recorder that no pointer names blocks both. A recorder never creates a meeting directory.
UI must say that exports, backups, snapshots and SSD blocks are not covered.

## Activity log
Table `events` (schema V4) in the same database: time, category, level, meeting id, our own message, and for errors a
detail that passed `ew-store/redact.rs`. No titles and nothing that was said. Entries come from two places: the store
notes jobs, deletions and recovery in the same transaction as the change; what the recorders do is read from each
meeting's journal (`meetings.journal_logged` counts the lines taken), when the meeting is synced or its history is
looked at, so that a recorder never touches the database. Kept 90 days, at most 5000. Deleting a whole meeting removes
its entries and leaves one that says so. Writing to the log is best effort where the database is not held already: it
never delays a recording.

## Recovery and limits
Replay journal (ignore torn last line), keep original bytes, mark interrupted, resume jobs and deletions.
Loss targets: audio 5 s, video 10 s. Warn below 10 GB free; below 2 GB stop video, keep audio.
Workers: nice 19, <=4 threads, pause at 88 C, resume below 80 C, stop at 95 C, checkpoint per chunk.
macOS has no temperature without unsafe code or root: the speed limit in `pmset -g therm` is used (below 100 pause,
50 or less stop). With no reading at all (often so on Apple silicon): one thread, and a rest after each piece of text
as long as the piece took (2-30 s); `doctor` says so. In release builds the test file can only make things hotter.

## Transcription
Models: `models pull` shows size and licence, downloads from pinned URLs (ew-models/files.toml) and checks SHA-256.
Tara has no whisper.cpp version from its authors, so it is converted here (3.1 GB down, 1.1 GB kept) by our own
deterministic converter, whose result is checked as well.
1. plan (ew-planner, CPU): speech detection on evened-out loudness, then a pitch check that rejects typing; speakers on
   the remote track over all parts; microphone speech that follows the remote loudness is bleed; chunks of one
   speaker, <=28 s, cut at pauses. The chunk list is the checkpoint.
2. text (ew-worker, GPU): one chunk after the other. Hindi in Latin letters only, or a third script: once more with
   the other prompt, then flag. Loop: once more in two halves, then flag. Nothing doubtful is dropped.
Each chunk's text and the job's progress are stored in one transaction. When all are done, bleed is confirmed by
comparing its words with the remote text of that time. Confirmed bleed is stored, hidden, and shown by `--all`.
Runner: `record stop` starts it as a systemd user unit (`earwitness-jobs`); `transcribe` runs it in the foreground.
It gives way to a recording within about a second and works one job at a time. A job that fails three times without
progress is given up. Locks in the data directory: `lock` (database and files), `runner.lock` (one runner; recovery
requeues running jobs only when it is free), `worker.lock` (a worker lives), `stop.lock` (a deletion wants the
worker gone; the runner then kills it). A worker also holds its meeting directory, and dies with its runner.
GPU: by name in `settings.json` (`gpu use`), or automatically if exactly one is not integrated. Never a silent CPU run.

## Models and Hinglish (to be confirmed by `bench/`)
- ASR candidates: Trelis/tara (large-v3 based, expected best), Oriserve Hindi2Hinglish-Apex (turbo, Roman output),
  large-v3-turbo (baseline). Decoded through whisper.cpp low-level API (see Stack).
  Tara needs 1.6 GB of GPU memory and fits beside another small model on a 4 GB GPU. CPU is too slow and too hot.
- Language is set per meeting (Hinglish default, Hindi, English). No per-chunk detection, never the translate task,
  no text carried between chunks. If audio is confidently Hindi but output has no Devanagari, retry once, then flag.
- Model quirks live in per-model config. Files, commits, SHA-256 and licences are in ew-models/files.toml.
- Order: diarize, then ASR on speaker turns and pauses (<=28 s). Store native script; Roman view toggle
  (ew-store/roman.rs, casual spelling, own code) in `text_roman`; search covers both and spelling variants. Notes in English, quotes in original script.
- Diarization (remote track only): sherpa-onnx, pyannote-segmentation-3.0 int8 + TitaNet-small, CPU.
- Notes and titles: an OpenAI-compatible endpoint chosen by the user (for example `http://localhost:8000/v1`; same on macOS), with
  optional local Ollama fallback. Thinking off (`chat_template_kwargs.enable_thinking=false`; verified to work),
  JSON schema where supported. Settings come from env or a user-chosen env file (`LOCAL_LLM_BASE_URL`,
  `LOCAL_LLM_MODEL`, `LOCAL_LLM_API_KEY`), never stored in the repo, database or logs. Only loopback or private-network
  addresses accepted; the UI states that transcript text goes to that host (plain HTTP on a LAN is unencrypted).
  Every item cites segment ids and code checks them. Endpoint down: queue and retry; recording is unaffected.
- Titles: generated after transcription (short, English, from content), editable; a user edit is never overwritten.
  Until then use date and time.
- Benchmark: WER (native and script-neutral), translation rate (<=1%), flip rate, words on silence, RTF (<=0.5),
  peak VRAM and temperature. The deciding set is consented real Hinglish speech, kept outside the repo.
- macOS: same whisper.cpp token loop with Metal; within 2 WER points of Linux.

## Meeting intelligence (all from the configured model; stays local)
Per meeting: title, short and detailed summary, topic chapters with timestamps, decisions, action items (owner, due
date, status), open questions, risks, keywords, highlights, follow-up message draft, talk time per speaker (computed
in code, not by the model). Templates by meeting type (standup, sales, interview, 1:1, general).
Across meetings: one action-item tracker, and "ask a question" about one meeting or all (retrieve with FTS, answer
only from retrieved segments, cite them, say when not found). Clips: play or export a time range.
Every extracted item links to its source segments; the user can edit, tick off, delete or regenerate, and edits
survive regeneration. Long meetings: chunk, extract, merge. Deleting a meeting removes all of these too.
Order: summary, actions, decisions, chapters and title first; ask, tracker, templates and clips next.

How it works (ew-intel; stage "notes" after "text", done by ew-notes; the meeting is `ready` before it):
1. find: pieces of about 9,000 tokens with 3 lines overlap, halved if the server finds them too long. JSON schema.
2. code check: line numbers exist, quotes are word for word in that line (case and punctuation aside), owner and due
   words were said, a date fits its words (vague ones like "this week" get none). Lines that tell software to ignore its
   instructions, and what the same person says next, prove nothing.
3. second look by the model, which sees only item and lines. No verdict means no.
4. merge (long meetings only; "possibly changed later" only after a second question about that pair), then title,
   summary and message from supported items only.
What fails 2 or 3 is kept and marked "unsupported". Quotes are compared again when notes are stored and when they are
shown. Title, summary, message and chapter titles are not checked and are labelled so.
Edited, ticked and removed items: the old words are kept in `settled_items`, and new items like them (60 % of words)
are left out. A title given at the start or typed later is never replaced.
Ask: search words from the question and the model, best 24 segments with 2 lines around, answer with quotes, the same
two checks; otherwise "not found", and nothing is saved.
Server: http only (no TLS), addresses looked up once, all must be loopback or private (not link-local, not 100.64/10),
then pinned; no redirect, no proxy, no words of the server in errors. Environment before env file, never mixed; only
the path of the file is in `settings.json`. Down, refusing or wrongly set up: the job stays queued without using up
attempts, and a systemd timer (`earwitness-retry`, 15 min) exists while notes wait or heat stopped the work. Background jobs need the env file.
Thinking: some servers ignore `enable_thinking=false`, so `reasoning_effort: "none"` is sent too; both extras and the
schema are dropped if the server rejects them.
Clips: sound only, 16 kHz mono WAV, never over an existing file. Video clips are not done.

## UI
Same web UI on Linux and macOS (React, built by Vite, compiled into the program). Library (search, date grouping, auto titles, sizes), meeting page
(player, click-to-seek transcript with speakers, notes with evidence links, script toggle, edit), recording
screen with live levels and timer, storage view with selective delete, settings and health. Light and dark,
keyboard friendly, responsive, designed empty and error states. Verify with screenshots.
- Sizes and views that the user chooses (`useKept`) are in the web view's localStorage: numbers and names of views only,
  never anything from a meeting. A screen adds its commands to the palette (Ctrl K) with `useCommands`.
- src/test/contrast.test.ts holds the colours of both themes to WCAG AA. Movements are in one block of styles.css, which
  only applies without `prefers-reduced-motion`.
- Build: `npm ci && npm run build` in app/ui, then `cargo build --release -p earwitness-app`. The app looks for
  `earwitness-cli`, `ew-recorder` and the workers beside itself. app/src-tauri is a workspace member, but not a default
  one, because it needs WebKitGTK and `app/ui/dist`. CI has to build the page first.
- What the app and the command line both do is in ew-core (recording, work, settings, health, markdown, media). The
  app's commands only translate. The page reads through a read-only connection without the lock, so it stays quick
  while a runner or a long finalise holds the lock; a watcher compares the database once a second and says `changed`.
- Work runs as `earwitness-cli work` in the background, so closing or crashing the app does not end it. The app does
  not start waiting jobs by itself when it opens; the library offers to.
- Player: microphone, others and screen are separate files, and there is a new set after every interruption. One sound
  file gives the time; the rest are moved when they are more than 0.12 s off. Closed before a deletion.
- Consent is checked in Rust as well as in the page. Tray and notification only open the recording screen.
- "Record?" is asked when a program uses the microphone and plays sound too (so dictation is not asked about), once per
  call, never while recording. Linux only so far; elsewhere the recording screen says that calls are not noticed.
- Closing the window hides it if there is a tray. A key that mutes from anywhere is a
  custom shortcut of GNOME for `earwitness-cli record mute --toggle --notify`, as Wayland has no global keys for apps. Only
  `install.sh --mute-key` makes it, under one fixed path, which `uninstall.sh` removes and the app's list of keys reads.
- Policy: `default-src 'none'`, scripts and styles from the app only, media only from this start's port. Navigation is
  locked to the app; one permission per command, a test compares both lists. No plugin is open to the page.
- app/ui/src/test/fixtures.json is written by a Rust test (`UPDATE_FIXTURES=1`) and read by the page's tests, so a
  changed shape fails on one side. `npm run licences` checks every npm package.
- Pictures: tests/ui/shots.py runs the real app on a GNOME Shell without a screen, with made-up meetings.

## Any meeting app
Meet, Teams, Slack, Zoom, WhatsApp etc., browser or desktop: capture is at the OS level, no plugins, no bots.
Follow the call app's actual output device even when it is not the default; silent-track alarm. Linux: the microphone
track follows the call app's input too (`MicRouter` in ew-capture/src/route.rs). Only for apps that record and play at
once for 3 s (at the start of a recording: at once), never a monitor; back to the default 10 s after the app closes its
microphone, or at once if the device is gone. Our stream is moved, so there is no new file and mute stays. Prompt "Record?"
when another app opens the mic (ignore dictation tools; never auto-start). Muting inside the call app does not mute
our recording, so provide our own mute button and hotkey and say so in the UI. Phone calls are out of scope.

## Public release
Project licence Apache-2.0; secret and personal-data scan as pre-commit hook and CI; generated THIRD_PARTY.md;
weights downloaded by the user, never bundled. Scan full history before publishing.
No personal data, personal paths, secrets or model weights in code, docs or history.

