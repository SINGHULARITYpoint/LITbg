# Security policy

## Reporting a vulnerability

Please don't open a public issue for a security problem. Use GitHub's private reporting instead:
**Security tab → Report a vulnerability** on this repository. Include what you found, how to reproduce it and which version.
You'll get a reply within a week.

## What LITbg touches

Knowing this helps you judge what's in scope:

- The engine and the command line never make network connections. There's no updater and no telemetry. The control panel's
  web view only loads the files bundled inside `litbg-app.exe`.
- It reads video files you point it at, and (for the Lively import) Lively's layout and library files under your user profile.
- Its control channel is a Windows named pipe (`\\.\pipe\litbg.engine.<your user name>`) that rejects remote clients and
  uses Windows' default pipe permissions, so only your own account, administrators and the system can send commands. The commands
  can set which video plays, pause, change settings and stop the engine. They can't run programs.
- It writes to `%APPDATA%\LITbg` and, for "start with Windows", one value in
  `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
- Video decoding goes through the Windows Media Foundation decoders and your GPU driver. A malformed video is therefore a
  Windows or driver concern first, but crashes triggered by a crafted file are welcome reports.

## Downloads

LITbg is only published from this repository. Releases will list a SHA-256 for each file. Anyone asking you to paste a command
into PowerShell to "install" or "fix" LITbg is not us.
