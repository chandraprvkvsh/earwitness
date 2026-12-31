# Earwitness on a Mac

**State: experimental and largely untested.** It has been built, installed and used to transcribe on one Mac with Apple
Silicon, and has had a first day of use. The list in section 5 has not been gone through completely, so this page is still for someone who
tries it: how to build, what to allow, what to try, and what to send back.

Needed: a Mac with Apple Silicon and **macOS 15 or later** (older ones cannot record the microphone through
ScreenCaptureKit), about 15 GB of free space, and an administrator for Xcode.

## 1. Build tools

1. Xcode 16 or later from the App Store. Open it once and accept the licence, then:
   `sudo xcode-select -s /Applications/Xcode.app`. The command line tools alone may be enough, but were not tried.
2. Rust 1.92 or later: <https://rustup.rs>. Node.js 22.12 or later: <https://nodejs.org>. CMake: `brew install cmake`.
3. Check: `sw_vers -productVersion` and `xcrun --sdk macosx --show-sdk-version` both say 15 or more, and `uname -m`
   says `arm64`.

## 2. Tests before anything is recorded

These record nothing and need no permission. Stop at the first failure and send it (see section 7).

```sh
scripts/fetch-sherpa.sh
cargo test --locked -p ew-types -p ew-capture 2>&1 | tee ~/earwitness-1.txt     # Swift part, file writers
cargo test --locked -p ew-store -p ew-core -p ew-recorder -p earwitness-cli 2>&1 | tee ~/earwitness-2.txt
cargo build --locked -p ew-worker --features metal 2>&1 | tee ~/earwitness-3.txt
```

The tests `supervisor` and `hold` matter most in the second line: they check the locks that keep a recording safe.
A few tests may assume Linux; send those failures too.

If `RUSTFLAGS` is set, unset it: it would replace the settings in `.cargo/config.toml`. If a program ends with
"Library not loaded: @rpath/libswift...", that is the reason.

## 3. Install

```sh
./install-macos.sh --dry-run      # what is missing, and what would be done
./install-macos.sh                # builds ~/Applications/Earwitness.app and links ~/.local/bin/earwitness-cli
```

**Signing.** Without `--sign` the app is signed "ad hoc". macOS then ties the permissions to this exact build and
probably forgets them at the next one, while the settings still show them as allowed. To avoid that, make a
certificate once: Keychain Access, Certificate Assistant, Create a Certificate, name `Earwitness Dev`, type *Code
Signing*. Then always use `./install-macos.sh --sign "Earwitness Dev"`. To start over with the permissions:

```sh
tccutil reset ScreenCapture io.github.chandraprvkvsh.earwitness; tccutil reset Microphone io.github.chandraprvkvsh.earwitness
```

### Check the installation

```sh
export PATH="$HOME/.local/bin:$PATH"
earwitness-cli doctor             # only the models should be missing
earwitness-cli models pull        # shows sizes and licences and asks first
```

## 4. Permissions

macOS gives permissions to the **app from which something was started**. So start the first recording in
Earwitness.app, not in Terminal: from Terminal, Terminal gets the permission.

1. `open ~/Applications/Earwitness.app`, choose "Record a meeting", "Sound", and start.
2. The first time macOS asks about recording the screen and sound of the Mac, and the recording fails. Allow
   Earwitness in System Settings, Privacy & Security, **Screen & System Audio Recording**. This is needed for sound
   alone too: macOS has no smaller permission for this way of recording.
3. Quit Earwitness with "Quit" in its menu bar icon (closing the window is not enough) and open it again.
4. Start again. macOS asks for the **Microphone**: allow it. It is also in the settings, under Microphone.
   A start waits up to 5 minutes for your answer to a question; "Cancel", `record stop` or quitting the app ends it.
   If something is refused, the app says which permission is missing and where it is.
5. If you set up a language model server in your network, macOS asks about the **Local Network** when notes are made.

macOS repeats the question about the screen from time to time (monthly on macOS 15).

## 5. What to try

Use a video with speech for "the others", and tell anyone near you that you record. After each step look at the
result in the app. `earwitness-cli record status` in a second window shows the tracks while it runs.

| # | Do | Right if |
|---|---|---|
| 1 | Record 1 minute: speak, and play a video | Both tracks play and hold the right sound; none is silent or has the wrong speed |
| 2 | Play nothing for 2 minutes, then a video | One `remote` file, sound at the right time after the silence |
| 3 | Press mute, speak, unmute, speak | Nothing of the muted part is in the file; the others are |
| 4 | Change the input in System Settings, Sound while recording; also plug in or connect a headset | A new part within about 5 s, from the new microphone; the others go on without a gap |
| 5 | Change the output while recording | The others go on in the same file |
| 6 | "Sound and screen", 2 minutes: move windows, then leave the screen still for 30 s | It plays and can be searched; the length is right; writing is sharp |
| 7 | Clap once in front of a video call or clock app with the screen recorded | Picture and sound fit within 0.1 s |
| 8 | Stop the screen with the purple icon in the menu bar | The screen ends, and the app says so. If the system stops the sound too, it stays stopped |
| 9 | While recording: `pkill -KILL ew-recorder` | It goes on by itself within a second or two; before that at most about 5 s of sound and 10 s of screen are lost |
| 10 | While recording: quit the app | `earwitness-cli record status` still shows the recording; opening the app shows it too |
| 11 | While recording: close the lid for 1 minute, open it | A new part after it; both parts play |
| 12 | Record 30 minutes with the screen | Sound and picture still fit at the end; note the size and the processor use of `ew-recorder` |
| 13 | After stopping: wait for the text | Text appears. Note how long it took for how much sound |

Check that nothing is left running after a stop: `pgrep -fl ew-recorder` prints nothing.

To see the recorder alone, without the app (Terminal needs the permissions then):

```sh
mkdir -p /tmp/ew-test && ~/Applications/Earwitness.app/Contents/MacOS/ew-recorder audio --meeting /tmp/ew-test
```

End it with Ctrl-C. For the screen use `video` instead of `audio`, and `--source display:NUMBER` for another display.

## 6. Where things are

| What | Where |
|---|---|
| Recordings, database, models | `~/Library/Application Support/Earwitness` |
| Locks, sockets, pointer to the current recording | `~/Library/Application Support/Earwitness/run` |
| Logs of the recorders and of background transcription | `~/Library/Logs/Earwitness/audio.log`, `video.log`, `work.log` |

`./install-macos.sh --uninstall` removes the app and the link, and keeps all of these.

## 7. What to send back

For a failed build: the whole output from the first `error` on, and the output of

```sh
sw_vers; uname -m; xcodebuild -version; xcrun --sdk macosx --show-sdk-version; rustc -V; git rev-parse --short HEAD
```

For something that went wrong while recording, also: the number of the step above, what you saw, and

```sh
tail -n 200 ~/Library/Logs/Earwitness/{audio,video,work}.log
earwitness-cli doctor
cat "$HOME/Library/Application Support/Earwitness/meetings/<id>/journal.jsonl"
ls -lR "$HOME/Library/Application Support/Earwitness/meetings/<id>"
log show --last 10m --predicate 'subsystem == "com.apple.TCC" AND eventMessage CONTAINS "earwitness"' | tail -n 60
ls -t ~/Library/Logs/DiagnosticReports | grep -i -e ew- -e earwitness | head      # crash reports
```

**Read it before you send it.** It holds your user name in paths, names of devices such as "My AirPods", and the
title of the meeting. Do not send the recordings themselves, unless they are of a test with nothing private in it.

## 8. What is assumed and not verified

From documentation, the source of the crates, or experience of others. If something fails, look here first.

| Assumption | If it is wrong | Where |
|---|---|---|
| The Swift part of `screencapturekit` builds and links with this deployment target and rpath | No build | `.cargo/config.toml` |
| A stream can have the microphone without the sound of the Mac, with a picture of 2x2 | No `mic` track | `macos/audio.rs`, `open` |
| Two or three streams can run at once in two processes | One of the tracks fails | `macos/audio.rs`, `macos/video.rs` |
| `microphoneCaptureDeviceID` takes the id that `AVCaptureDevice` gives | The wrong microphone, or none | `macos/audio.rs`, `open` |
| The new default microphone is seen without a run loop | Step 4 fails | `macos/audio.rs`, `moved` |
| Sound comes as float or integer PCM of 16, 24, 32 or 64 bits | "cannot read this kind of sound" in the log | `pcm.rs` |
| Times of samples are on the host clock | Sound and picture do not fit | `macos/mod.rs`, `mono_at` |
| A missing permission says "TCC", "declined" or -3801, in every language of the system | The start fails after 20 s with "gave no sign"; the screen is tried again for minutes | `macos/mod.rs`, `failure` |
| The encoder takes a constant quality, and 0.6 is about right | It uses 3 Mbit/s, or files are large or blurred | `macos/video.rs`, `session` |
| A held picture can be encoded again and is not drawn over | Damaged pictures while nothing moves | `macos/video.rs`, `Encode` |
| "Stop sharing" gives the code -3817 | What was stopped starts again by itself after step 8 | `macos/video.rs`, `start`; `macos/audio.rs`, `stopped` |
| A question of the system holds up the call that caused it. The crate gives up after 30 s, then it is tried again | The start fails at once, with guidance, and works the second time | `supervisor.rs`, `LIMITS`; `ew-recorder`, `giving_signs` |
| Permissions stay with the app after it quits, for processes that it started | Step 10 fails after a crash of the recorder | `supervisor.rs` |
| `flock` works on directories and passes to a child through its standard input | The tests in section 2 fail | `paths.rs`, `supervisor.rs` |
| The monotonic clock goes on during sleep and `Instant` does not | Wrong times after step 11 | `clock.rs` |
| `kern.bootsessionuuid` exists | Times of parts come from the wall clock, less exact | `clock.rs` |
| WebKit plays FLAC without a length (after a crash), our MP4, and media from `http://127.0.0.1` | The player stays empty; the files are good | `media.rs`, `Info.plist` |
| Metal gives the same text as Vulkan | Worse text; compare with `bench/` | `ew-worker` |

Known and accepted for now:

- The whole main display is recorded, without a choice. There is no question "Record?" when a call begins.
- The recorded sound is that of all apps, also of notifications and music.
- A track without anything louder than -70 dB for 60 s (`--silence-secs`) is warned about, in `record status`, on
  the app's Record screen, in the menu of the menu bar icon and by a notification. UNVERIFIED that macOS shows the
  notification of an app that is signed ad hoc. The command line alone shows nothing by itself.
- UNVERIFIED, what a call app with Apple's voice processing does to a recording (checked nowhere, no call was made).
  The recorder has no code for it: it takes the microphone and the computer's sound as ScreenCaptureKit gives them.
  Open: whether the lowering ("ducking") of other apps' sound that voice processing does reaches the recorded computer
  sound; whether the microphone then comes with another level, rate or number of channels (all channels are averaged,
  so silent ones would make the track quieter; a new rate begins a new file); and whether the call's own voices are
  in the computer sound at all. One developer reports all-zero sound for a VoIP app on iOS
  (https://developer.apple.com/forums/thread/848245, unconfirmed, and not about macOS). To check: a test call with the other
  side speaking, then `record status` and listen to both tracks.
- While a recording, a transcription or notes are being made, `caffeinate -i` keeps the Mac from idle sleep
  (`pmset -g assertions` shows it). It does not keep the display on, and does not prevent sleep from a closed lid or
  the Apple menu. UNVERIFIED that both sound tracks go on while only the display sleeps.
- The playback file is compared with the recording picture by picture, byte for byte, before the recording is removed.
  Unlike on Linux it is not decoded, so a picture that the encoder damaged would be kept as it is, not noticed.
- Background work that waits for a server, or that too much heat stopped, is tried again every 15 minutes. That ends
  with a restart of the Mac. After one, opening the app, the next recording or `earwitness-cli transcribe` starts
  what waits.
