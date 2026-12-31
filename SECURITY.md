# Security

## Report a problem

Please report it privately: in this repository, "Security" → "Report a vulnerability". If that is not offered, open
an issue that only asks for a private way to reach the maintainer, without details. Never put recordings, transcripts
or keys in a report; use made-up data.

There is no bug bounty and no promised response time. Only the newest commit on `main` is supported.

## What is protected

Recordings, transcripts, notes and the key of the model server. In scope, for example:

- another user of the computer, or a web page, reading data (file modes, the loopback media server);
- words in a meeting or a model's answer that make the program do something, or show invented text as supported;
- a deletion that leaves data behind that the program says is deleted;
- a tampered model file or download being accepted;
- a way to send data anywhere but the model server you chose.

## Not protected (known)

- Other programs that run as your user, and root. They can read the data directory.
- Data at rest is not encrypted.
- The model server connection is plain HTTP (see README, "Privacy"). The server is trusted with what it is sent.
- Deletion does not cover exports, backups, snapshots, SSD blocks or the server's logs.
- The native libraries that read audio, video and model files (GStreamer, WebKitGTK, whisper.cpp, ONNX Runtime) are
  not sandboxed.
