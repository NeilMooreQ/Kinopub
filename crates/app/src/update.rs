//! Quiet updates: now and then the newest release is looked up on GitHub;
//! a newer one is downloaded next to the exe, checked (size, SHA-256) and
//! put in place of the files of this one. Looked for first at launch: then
//! the new version starts at once; later (every 6 h) it starts when the app
//! sits in the tray with nothing playing. Nothing interrupts the film.
//!
//! Windows lets a running exe (or a loaded dll) be renamed, not
//! overwritten: the current file becomes `<name>.old`, the new one takes its
//! name. A marker counts the new version's starts: if it does not settle
//! within three, the old files are put back and that version is skipped.
//!
//! Off for builds under `target\` and with `KINOPUB_NO_UPDATE` set.
use kinopub_core::release::{self, APP, MPV};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};

pub const CURRENT: &str = env!("CARGO_PKG_VERSION");
/// How often to look.
const EVERY: Duration = Duration::from_secs(6 * 3600);
/// Starts a new version may take to settle before it is undone.
const TRIES: u32 = 3;

/// A version put in place this session (it starts with the next launch).
static READY: Mutex<Option<String>> = Mutex::new(None);

fn exe() -> Option<PathBuf> {
    std::env::current_exe().ok()
}

fn dir() -> Option<PathBuf> {
    exe()?.parent().map(Path::to_path_buf)
}

/// The app's file (also after a quiet update renamed the running one).
#[cfg_attr(not(windows), allow(dead_code))]
pub fn app_path() -> PathBuf {
    dir().map(|d| d.join(APP)).unwrap_or_else(|| PathBuf::from(APP))
}

fn enabled() -> bool {
    // The releases carry Windows' files only.
    if cfg!(not(windows)) || std::env::var_os("KINOPUB_NO_UPDATE").is_some() {
        return false;
    }
    // A build being worked on is not replaced from the releases.
    exe().is_some_and(|e| !e.to_string_lossy().to_lowercase().contains("\\target\\"))
}

#[derive(Serialize, Deserialize)]
struct Pending {
    version: String,
    starts: u32,
}

fn marker(dir: &Path) -> PathBuf {
    dir.join("update.pending")
}

fn skipped(dir: &Path) -> PathBuf {
    dir.join("update.skip")
}

fn old(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".old");
    PathBuf::from(s)
}

fn fresh(path: &Path) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(".new");
    PathBuf::from(s)
}

/// What the settings say about the version.
pub fn line() -> String {
    match READY.lock().unwrap().clone() {
        Some(v) => format!("Версия {CURRENT} · {v} установится при следующем запуске"),
        None if enabled() => format!("Версия {CURRENT} · обновляется сама"),
        None => format!("Версия {CURRENT}"),
    }
}

/// At start, before anything else: a new version counts its starts, and
/// one that keeps failing gives way to the old files again.
pub fn guard() {
    if !enabled() {
        return;
    }
    let Some(dir) = dir() else { return };
    let Some(mut p) = std::fs::read(marker(&dir)).ok().and_then(|b| serde_json::from_slice::<Pending>(&b).ok()) else {
        return;
    };
    if p.version != CURRENT {
        // The old files started (put back by hand?): nothing to count.
        let _ = std::fs::remove_file(marker(&dir));
        return;
    }
    p.starts += 1;
    if p.starts <= TRIES {
        if let Ok(json) = serde_json::to_vec(&p) {
            let _ = std::fs::write(marker(&dir), json);
        }
        return;
    }
    // Undone: the old files back, this version skipped, the old app started.
    for name in [APP, MPV] {
        let (cur, was) = (dir.join(name), old(&dir.join(name)));
        if was.exists() {
            let mut bad = cur.as_os_str().to_os_string();
            bad.push(".bad");
            let _ = std::fs::remove_file(&bad);
            let _ = std::fs::rename(&cur, &bad);
            let _ = std::fs::rename(&was, &cur);
        }
    }
    let _ = std::fs::write(skipped(&dir), CURRENT);
    let _ = std::fs::remove_file(marker(&dir));
    if std::process::Command::new(dir.join(APP)).spawn().is_ok() {
        std::process::exit(0);
    }
}

/// The new version runs well: the old files go.
pub fn settle() {
    let Some(dir) = dir() else { return };
    let pending = std::fs::read(marker(&dir)).ok().and_then(|b| serde_json::from_slice::<Pending>(&b).ok());
    // Not while this very process is the old one (put aside under us).
    if pending.as_ref().is_some_and(|p| p.version != CURRENT) || READY.lock().unwrap().is_some() {
        return;
    }
    let _ = std::fs::remove_file(marker(&dir));
    for name in [APP, MPV] {
        let _ = std::fs::remove_file(old(&dir.join(name)));
        let mut bad = dir.join(name).into_os_string();
        bad.push(".bad");
        let _ = std::fs::remove_file(bad);
    }
}

/// Starts the looking (in the background), and settles a new version once
/// it has run for a while.
pub fn start() {
    if !enabled() {
        return;
    }
    let _ = std::thread::Builder::new().name("update".into()).spawn(|| {
        // At launch, first: a newer version is put in place and started at
        // once (unless something already plays).
        std::thread::sleep(Duration::from_secs(2));
        let began = std::time::Instant::now();
        match once() {
            Ok(()) if READY.lock().unwrap().is_some() => {
                let _ = slint::invoke_from_event_loop(|| crate::with_app(|app| crate::tray::restart_if_idle(app, true)));
            }
            Ok(()) => {}
            Err(e) => eprintln!("update: {e}"),
        }
        std::thread::sleep(Duration::from_secs(30).saturating_sub(began.elapsed()));
        settle();
        let mut first = true;
        loop {
            if !std::mem::take(&mut first)
                && READY.lock().unwrap().is_none()
                && let Err(e) = once()
            {
                eprintln!("update: {e}");
            }
            // Ready: started anew as soon as the app sits unseen in the
            // tray with nothing playing (else it would wait for weeks).
            let mut waited = Duration::ZERO;
            while waited < EVERY {
                std::thread::sleep(Duration::from_secs(60));
                waited += Duration::from_secs(60);
                if READY.lock().unwrap().is_some() {
                    let _ = slint::invoke_from_event_loop(|| crate::with_app(|app| crate::tray::restart_if_idle(app, false)));
                }
            }
        }
    });
}

fn once() -> Result<(), String> {
    let dir = dir().ok_or("no folder")?;
    let r = release::latest()?;
    if !release::newer(&r.version, CURRENT) || std::fs::read_to_string(skipped(&dir)).is_ok_and(|v| v.trim() == r.version) {
        return Ok(());
    }
    let app = r.asset(APP).ok_or("no app in the release")?;
    let mut staged = vec![(fresh(&dir.join(APP)), dir.join(APP))];
    release::download(app, &staged[0].0, |_, _| {})?;
    // The player library only when it changed.
    if let Some(mpv) = r.asset(MPV)
        && release::sha256_file(&dir.join(MPV)).as_deref() != Some(mpv.sha256.as_str())
    {
        let to = fresh(&dir.join(MPV));
        release::download(mpv, &to, |_, _| {})?;
        staged.push((to, dir.join(MPV)));
    }
    swap(&staged)?;
    let json = serde_json::to_vec(&Pending { version: r.version.clone(), starts: 0 }).map_err(|e| e.to_string())?;
    std::fs::write(marker(&dir), json).map_err(|e| e.to_string())?;
    eprintln!("update: {} ready for the next start", r.version);
    *READY.lock().unwrap() = Some(r.version);
    Ok(())
}

/// The new files in place of the current ones (all or none).
fn swap(staged: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let mut done: Vec<&(PathBuf, PathBuf)> = Vec::new();
    for pair in staged {
        let (new, cur) = pair;
        let was = old(cur);
        let _ = std::fs::remove_file(&was);
        let moved = (!cur.exists() || std::fs::rename(cur, &was).is_ok()) && std::fs::rename(new, cur).is_ok();
        if !moved {
            // Back as it was: this pair, then the ones before it.
            if !cur.exists() {
                let _ = std::fs::rename(&was, cur);
            }
            for (_, c) in done {
                let _ = std::fs::remove_file(c);
                let _ = std::fs::rename(old(c), c);
            }
            for (n, _) in staged {
                let _ = std::fs::remove_file(n);
            }
            return Err(format!("{} could not be replaced", cur.display()));
        }
        done.push(pair);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn swap_moves_all_or_none() {
        let d = std::env::temp_dir().join(format!("kinopub-swap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let (a, b) = (d.join("a.exe"), d.join("b.dll"));
        std::fs::write(&a, "old a").unwrap();
        std::fs::write(&b, "old b").unwrap();
        std::fs::write(fresh(&a), "new a").unwrap();
        std::fs::write(fresh(&b), "new b").unwrap();
        swap(&[(fresh(&a), a.clone()), (fresh(&b), b.clone())]).unwrap();
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "new a");
        assert_eq!(std::fs::read_to_string(old(&b)).unwrap(), "old b");
        // The second one has no new file: the first is put back.
        std::fs::write(fresh(&a), "newer a").unwrap();
        assert!(swap(&[(fresh(&a), a.clone()), (fresh(&b), b.clone())]).is_err());
        assert_eq!(std::fs::read_to_string(&a).unwrap(), "new a");
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "new b");
        let _ = std::fs::remove_dir_all(&d);
    }
}
