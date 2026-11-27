# Third-party

- **kodi.kino.pub** — https://github.com/quarckster/kodi.kino.pub, BSD-3-Clause.
  The login flow, the API's endpoints and the client id/secret (`crates/kinopub-core/src/auth.rs`)
  follow its `resources/lib/auth.py`, `client.py` and `settings.py`. No code is copied.
- Crates: see `Cargo.lock`; each direct dependency is pinned after checking who published it and when.
- **mpv / libmpv** — https://mpv.io, GPL-2.0-or-later (the shinchiro Windows builds include GPL parts).
  Loaded at run time from `libmpv-2.dll` next to the exe; not in this repository (see README).
