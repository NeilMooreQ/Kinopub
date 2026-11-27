# Kinopub

kino.pub for Windows, in the manner of the Apple TV app: Rust, Slint, libmpv.

- `crates/kinopub-core` — the device login, the token (Windows Credential Manager), the API, its models. No UI.
- `crates/kp` — a console over the core: `kp login`, `kp fresh serial`, `kp item <id>`, `kp raw <path> k=v`.
- `crates/app` — the app (`kinopub.exe`).

## libmpv

The player needs `libmpv-2.dll` in `vendor/mpv/` (not in git); the build copies it next to the exe.
Taken from the `mpv-dev-x86_64-<date>-git-<hash>.7z` of
[shinchiro/mpv-winbuild-cmake](https://github.com/shinchiro/mpv-winbuild-cmake/releases)
(the Windows builds mpv.io links to); check its SHA-256 against the release's digest.

## Switches for checks

`KINOPUB_OPEN=<id>` opens a title at start, `KINOPUB_PLAY=1` plays it, `KINOPUB_MUTE=1` silences mpv,
`KINOPUB_MPV_LOG=<file>` writes mpv's log, `KINOPUB_SHOT=<png>` (after `KINOPUB_SHOT_AFTER` s, scrolled
`KINOPUB_SHOT_SCROLL` px) saves the window and quits; in the player it saves the frame as drawn and,
beside it, mpv's own picture of the decoded frame.
