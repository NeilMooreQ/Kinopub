//! KinopubSetup.exe: installs Kinopub for this user (no administrator
//! rights) into `%LOCALAPPDATA%\Programs\Kinopub`, with a Start menu
//! shortcut, an optional desktop one and an entry in Windows' «Apps» to
//! remove it. The files come from the newest release on GitHub (checked by
//! size and SHA-256), or from beside the installer when they lie there.
//! Copied into the folder as `uninstall.exe`, it removes Kinopub again
//! (`--uninstall`; with `--quiet`, without a window).
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

slint::include_modules!();

use kinopub_core::release::{self, APP, MPV};
use std::path::{Path, PathBuf};

const NAME: &str = "Kinopub";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Kinopub";

fn local_app_data() -> PathBuf {
    std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir)
}

/// Where Kinopub goes (`KINOPUB_INSTALL_DIR` overrides it, for checks).
fn folder() -> PathBuf {
    std::env::var_os("KINOPUB_INSTALL_DIR").map(PathBuf::from).unwrap_or_else(|| local_app_data().join("Programs").join(NAME))
}

fn main() -> Result<(), slint::PlatformError> {
    // `--uninstall`, or started as the folder's `uninstall.exe` (by hand).
    let removing = std::env::args().any(|a| a == "--uninstall")
        || std::env::current_exe().ok().and_then(|e| e.file_stem().map(|s| s.to_string_lossy().eq_ignore_ascii_case("uninstall"))).unwrap_or(false);
    // Without a window (Windows' «QuietUninstallString»): the program goes,
    // the viewer's data stays.
    if removing && std::env::args().any(|a| a == "--quiet") {
        if uninstall(false).is_ok() {
            remove_folder_after_exit();
        }
        return Ok(());
    }
    let ui = SetupWindow::new()?;
    ui.set_removing(removing);
    ui.set_folder(folder().display().to_string().into());
    ui.on_quit(|| {
        let _ = slint::quit_event_loop();
    });
    ui.on_open_app(|| {
        let _ = std::process::Command::new(folder().join(APP)).current_dir(folder()).spawn();
        let _ = slint::quit_event_loop();
    });
    let weak = ui.as_weak();
    ui.on_go(move || {
        let Some(ui) = weak.upgrade() else { return };
        ui.set_stage(1);
        ui.set_progress(0.);
        let (desktop, wipe, weak) = (ui.get_desktop(), ui.get_wipe(), weak.clone());
        std::thread::spawn(move || {
            let report = {
                let weak = weak.clone();
                move |p: f32, text: String| {
                    let _ = weak.upgrade_in_event_loop(move |ui| {
                        ui.set_progress(p);
                        ui.set_status(text.into());
                    });
                }
            };
            let result = if removing { uninstall(wipe) } else { install(desktop, &report) };
            let _ = weak.upgrade_in_event_loop(move |ui| match result {
                Ok(text) => {
                    ui.set_stage(2);
                    ui.set_status(text.into());
                }
                Err(e) => {
                    ui.set_stage(3);
                    ui.set_status(e.into());
                }
            });
        });
    });
    ui.run()?;
    if removing && ui.get_stage() == 2 {
        remove_folder_after_exit();
    }
    Ok(())
}

/// Puts the files in place, makes the shortcuts and the «Apps» entry.
fn install(desktop: bool, report: &impl Fn(f32, String)) -> Result<String, String> {
    if running() {
        return Err("Закройте Kinopub (значок в трее → «Выход») и нажмите «Ещё раз».".into());
    }
    let dir = folder();
    std::fs::create_dir_all(&dir).map_err(|e| format!("Папка не создаётся: {e}"))?;
    let here = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    // Beside the installer (offline, or a build being checked): from there.
    let version = match here.as_ref().filter(|h| h.join(APP).exists() && h.join(MPV).exists() && **h != dir) {
        Some(h) => {
            report(0.2, "Копируем файлы…".into());
            for name in [APP, MPV] {
                put(&h.join(name), &dir.join(name), true)?;
            }
            env!("CARGO_PKG_VERSION").to_string()
        }
        None => {
            report(0.0, "Ищем последнюю версию…".into());
            let r = release::latest().map_err(|e| format!("GitHub недоступен: {e}"))?;
            let mut todo = Vec::new();
            for name in [APP, MPV] {
                let a = r.asset(name).ok_or(format!("В релизе нет {name}"))?;
                // The player library is large: kept when it is the same.
                if release::sha256_file(&dir.join(name)).as_deref() != Some(a.sha256.as_str()) {
                    todo.push(a.clone());
                }
            }
            let total: u64 = todo.iter().map(|a| a.size).sum::<u64>().max(1);
            let mut before = 0u64;
            for a in &todo {
                let tmp = dir.join(format!("{}.download", a.name));
                release::download(a, &tmp, |done, _| {
                    let all = before + done;
                    report(all as f32 / total as f32, format!("Скачиваем Kinopub {} — {} из {} МБ", r.version, all >> 20, total >> 20));
                })
                .map_err(|e| format!("Не скачалось: {e}"))?;
                put(&tmp, &dir.join(&a.name), false)?;
                before += a.size;
            }
            r.version
        }
    };
    report(1.0, "Ярлыки…".into());
    // Itself, to remove Kinopub later.
    if let Ok(me) = std::env::current_exe()
        && me != dir.join("uninstall.exe")
    {
        put(&me, &dir.join("uninstall.exe"), true)?;
    }
    let exe = dir.join(APP);
    shortcut(&start_menu()?.join(format!("{NAME}.lnk")), &exe)?;
    let on_desktop = desktop_dir()?.join(format!("{NAME}.lnk"));
    if desktop {
        shortcut(&on_desktop, &exe)?;
    } else {
        let _ = std::fs::remove_file(&on_desktop);
    }
    register(&dir, &version).map_err(|e| format!("Запись в «Приложения» не удалась: {e}"))?;
    Ok(format!("Kinopub {version} установлен."))
}

/// `from` to `to`, the file there first put aside (a running one can be
/// renamed, not overwritten).
fn put(from: &Path, to: &Path, copy: bool) -> Result<(), String> {
    if to.exists() {
        let aside = to.with_extension("old");
        let _ = std::fs::remove_file(&aside);
        std::fs::rename(to, &aside).map_err(|e| format!("{}: {e}", to.display()))?;
    }
    let r = if copy { std::fs::copy(from, to).map(|_| ()) } else { std::fs::rename(from, to) };
    r.map_err(|e| format!("{}: {e}", to.display()))
}

/// Kinopub's window is open.
fn running() -> bool {
    use windows::{Win32::UI::WindowsAndMessaging::FindWindowW, core::w};
    // SAFETY: a lookup by title.
    unsafe { FindWindowW(None, w!("Kinopub")) }.is_ok_and(|h| !h.is_invalid())
}

fn uninstall(wipe: bool) -> Result<String, String> {
    if running() {
        return Err("Закройте Kinopub (значок в трее → «Выход») и нажмите «Ещё раз».".into());
    }
    let _ = std::fs::remove_file(start_menu()?.join(format!("{NAME}.lnk")));
    let _ = std::fs::remove_file(desktop_dir()?.join(format!("{NAME}.lnk")));
    unregister();
    if wipe {
        let _ = std::fs::remove_dir_all(local_app_data().join(NAME));
        let _ = kinopub_core::store::TokenStore::clear(&kinopub_core::store::CredentialStore::default());
    }
    Ok("Kinopub удалён.".into())
}

/// The folder goes once this process (its `uninstall.exe`) has exited.
fn remove_folder_after_exit() {
    use std::os::windows::process::CommandExt;
    let dir = folder();
    if !dir.join(APP).exists() && !dir.join("uninstall.exe").exists() {
        return;
    }
    // CREATE_NO_WINDOW; a moment's wait, then the folder.
    let _ = std::process::Command::new("cmd")
        .raw_arg(format!("/c ping -n 3 127.0.0.1 >nul & rmdir /s /q \"{}\"", dir.display()))
        .creation_flags(0x0800_0000)
        .current_dir(std::env::temp_dir())
        .spawn();
}

fn known_folder(id: &windows::core::GUID) -> Result<PathBuf, String> {
    use windows::Win32::UI::Shell::{KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    // SAFETY: the returned string is read, then freed.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).map_err(|e| e.to_string())?;
        let s = p.to_string().map_err(|e| e.to_string());
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

fn start_menu() -> Result<PathBuf, String> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Programs)
}

fn desktop_dir() -> Result<PathBuf, String> {
    known_folder(&windows::Win32::UI::Shell::FOLDERID_Desktop)
}

/// A `.lnk` to `target`.
fn shortcut(at: &Path, target: &Path) -> Result<(), String> {
    use windows::{
        Win32::{
            System::Com::{CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, IPersistFile},
            UI::Shell::{IShellLinkW, ShellLink},
        },
        core::{HSTRING, Interface},
    };
    // SAFETY: COM on this thread, one object, released when dropped.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).map_err(|e| e.to_string())?;
        link.SetPath(&HSTRING::from(target.as_os_str())).map_err(|e| e.to_string())?;
        if let Some(dir) = target.parent() {
            link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str())).map_err(|e| e.to_string())?;
        }
        link.SetIconLocation(&HSTRING::from(target.as_os_str()), 0).map_err(|e| e.to_string())?;
        link.SetDescription(&HSTRING::from("kino.pub для Windows")).map_err(|e| e.to_string())?;
        let file: IPersistFile = link.cast().map_err(|e| e.to_string())?;
        file.Save(&HSTRING::from(at.as_os_str()), true).map_err(|e| e.to_string())
    }
}

/// The entry in Windows' «Apps» (this user's).
fn register(dir: &Path, version: &str) -> Result<(), String> {
    use windows::{
        Win32::System::Registry::{HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ, RegCloseKey, RegCreateKeyExW, RegSetValueExW},
        core::HSTRING,
    };
    let size_kb: u32 = [APP, MPV, "uninstall.exe"].iter().filter_map(|n| std::fs::metadata(dir.join(n)).ok()).map(|m| (m.len() / 1024) as u32).sum();
    let uninstall = format!("\"{}\" --uninstall", dir.join("uninstall.exe").display());
    let strings = [
        ("DisplayName", NAME.to_string()),
        ("DisplayVersion", version.to_string()),
        ("Publisher", "NeilMooreQ".to_string()),
        ("DisplayIcon", format!("{},0", dir.join(APP).display())),
        ("InstallLocation", dir.display().to_string()),
        ("UninstallString", uninstall.clone()),
        ("QuietUninstallString", format!("{uninstall} --quiet")),
        ("URLInfoAbout", "https://github.com/NeilMooreQ/Kinopub".to_string()),
    ];
    // SAFETY: a key of this user's, written and closed.
    unsafe {
        let mut key = HKEY::default();
        RegCreateKeyExW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), None, None, REG_OPTION_NON_VOLATILE, KEY_WRITE, None, &mut key, None).ok().map_err(|e| e.to_string())?;
        for (name, value) in strings {
            let wide: Vec<u16> = value.encode_utf16().chain([0]).collect();
            let bytes = std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * 2);
            let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_SZ, Some(bytes));
        }
        for (name, value) in [("NoModify", 1u32), ("NoRepair", 1), ("EstimatedSize", size_kb)] {
            let _ = RegSetValueExW(key, &HSTRING::from(name), None, REG_DWORD, Some(&value.to_le_bytes()));
        }
        let _ = RegCloseKey(key);
    }
    Ok(())
}

fn unregister() {
    use windows::{
        Win32::System::Registry::{HKEY_CURRENT_USER, RegDeleteTreeW},
        core::HSTRING,
    };
    // SAFETY: this user's key only.
    unsafe {
        let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY));
    }
}
