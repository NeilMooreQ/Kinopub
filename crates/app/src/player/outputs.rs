//! Where the sound goes: Windows' default output, followed as it changes,
//! or one picked in the player's menu (until the app closes).
use super::*;
use std::time::Duration;

/// mpv's outputs (its name, the name to show); the first is the default.
static LIST: Mutex<Vec<(String, String)>> = Mutex::new(Vec::new());

/// The picked output's name; empty: Windows' default.
static PICKED: Mutex<String> = Mutex::new(String::new());

/// The voice's track as last asked of mpv.
static VOICE: Mutex<String> = Mutex::new(String::new());

/// The voice's track (`aid`), remembered for `revive`.
pub(super) fn set_voice(mpv: &mpv::Mpv, aid: &str) {
    *VOICE.lock().unwrap() = aid.to_string();
    mpv.set("aid", aid);
}

/// mpv drops the voice's track when an output fails to open (one going
/// away as another comes): picked again, on the output there is now.
fn revive(mpv: &mpv::Mpv) {
    let voice = VOICE.lock().unwrap().clone();
    if !voice.is_empty() && mpv.get("aid").as_deref() == Some("no") {
        mpv.set("aid", &voice);
    }
}

/// The system's own driver among mpv's.
const DRIVER: &str = if cfg!(target_os = "macos") { "coreaudio/" } else { "wasapi/" };

/// The outputs out of mpv's `audio-device-list`: the default and the
/// system's own (the same devices under mpv's other drivers are left out).
fn parse(json: &str) -> Vec<(String, String)> {
    let all: Vec<serde_json::Value> = serde_json::from_str(json).unwrap_or_default();
    let mut list = vec![("auto".to_string(), "По умолчанию".to_string())];
    list.extend(all.iter().filter_map(|d| {
        let name = d["name"].as_str().filter(|n| n.starts_with(DRIVER))?;
        Some((name.to_string(), d["description"].as_str().unwrap_or(name).to_string()))
    }));
    list
}

/// mpv's thread: an output came or went.
pub(super) fn outputs_changed(mpv: &'static mpv::Mpv) {
    let list = parse(&mpv.get("audio-device-list").unwrap_or_default());
    // The picked one is gone: the default again.
    let picked = {
        let mut picked = PICKED.lock().unwrap();
        let at = list.iter().position(|(name, _)| *name == *picked);
        if at.is_none() && !picked.is_empty() {
            picked.clear();
            send(|mpv| {
                mpv.set("audio-device", "auto");
                revive(mpv);
            });
        }
        at.unwrap_or(0)
    };
    let names: Vec<SharedString> = list.iter().map(|(_, shown)| shown.as_str().into()).collect();
    *LIST.lock().unwrap() = list;
    if let Some(w) = WINDOW.get() {
        on_ui(w, move |ui| {
            ui.set_player_outputs(ModelRc::new(VecModel::from(names)));
            ui.set_player_output(picked as i32);
        });
    }
}

/// The menu: the sound to another output.
pub fn pick_output(app: &Rc<App>, i: i32) {
    let Some((name, _)) = LIST.lock().unwrap().get(i.max(0) as usize).cloned() else { return };
    *PICKED.lock().unwrap() = if name == "auto" { String::new() } else { name.clone() };
    send(move |mpv| {
        mpv.set("audio-device", &name);
        revive(mpv);
    });
    if let Some(ui) = app.ui.upgrade() {
        ui.set_player_output(i);
    }
}

/// mpv's output closed and opened again, on the default there is now.
pub fn reopen_output() {
    send(|mpv| {
        if mpv.get("idle-active").as_deref() != Some("yes") {
            let _ = mpv.command(&["ao-reload"]).inspect_err(|e| eprintln!("mpv: {e}"));
        }
    });
}

/// Windows' default output looked at every two seconds while a film is
/// open: when it is another
/// (headphones on, a screen plugged in) and none is picked, mpv opens its
/// output again. (It is meant to follow by itself and does not always.)
pub(super) fn follow_default() {
    let _ = std::thread::Builder::new().name("sound output".into()).spawn(|| {
        let Some(system) = crate::sound::Outputs::new() else { return };
        let mut last = system.default_id();
        let mut looked = true;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            // Only a film's sound follows (a new one opens on the default).
            if !crate::eco::watching() {
                looked = false;
                continue;
            }
            let now = system.default_id();
            if now == last {
                looked = true;
                continue;
            }
            last = now;
            if !std::mem::replace(&mut looked, true) {
                continue;
            }
            if last.is_none() || !PICKED.lock().unwrap().is_empty() {
                continue;
            }
            // Once Windows has settled on it.
            std::thread::sleep(Duration::from_millis(500));
            reopen_output();
            std::thread::sleep(Duration::from_millis(1500));
            send(revive);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn outputs_are_the_default_and_windows_own() {
        let list = parse(r#"[{"name":"auto","description":"Autoselect device"},{"name":"wasapi/{1}","description":"Динамики"},{"name":"openal/Динамики","description":"Динамики"}]"#);
        assert_eq!(list, [("auto".to_string(), "По умолчанию".to_string()), ("wasapi/{1}".to_string(), "Динамики".to_string())]);
        assert_eq!(parse("").len(), 1);
    }
}
