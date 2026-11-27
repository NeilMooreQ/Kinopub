fn main() {
    slint_build::compile("ui/app.slint").unwrap();
    icon();
    // libmpv next to the exe (vendor/mpv, not in git: see README).
    let dll = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../vendor/mpv/libmpv-2.dll");
    println!("cargo:rerun-if-changed={}", dll.display());
    if dll.exists() {
        let out = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap());
        // OUT_DIR is target/<profile>/build/<crate...>/out: the profile is
        // the parent of the nearest "build".
        if let Some(profile) = out.ancestors().find(|p| p.file_name().is_some_and(|n| n == "build")).and_then(|p| p.parent()) {
            let to = profile.join("libmpv-2.dll");
            let stale = std::fs::metadata(&to).map(|m| m.len()).ok() != std::fs::metadata(&dll).map(|m| m.len()).ok();
            if stale {
                let _ = std::fs::copy(&dll, &to);
            }
        }
    }
}

/// The exe's icon (icon/kinopub.ico, drawn by icon/make.py): a resource
/// compiled with the Windows SDK's rc.exe (`RC` overrides where it is) and
/// handed to the linker. Without the SDK the exe simply has no icon.
fn icon() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("icon");
    println!("cargo:rerun-if-changed={}", dir.join("kinopub.ico").display());
    println!("cargo:rerun-if-changed={}", dir.join("kinopub.rc").display());
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() != Ok("msvc") {
        return;
    }
    let Some(rc) = std::env::var_os("RC").map(std::path::PathBuf::from).or_else(find_rc) else {
        println!("cargo:warning=rc.exe not found: the exe goes without its icon");
        return;
    };
    let res = std::path::PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("kinopub.res");
    let ok = std::process::Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(dir.join("kinopub.rc"))
        .current_dir(&dir)
        .status()
        .is_ok_and(|s| s.success());
    if ok {
        println!("cargo:rustc-link-arg-bins={}", res.display());
    } else {
        println!("cargo:warning=rc.exe failed: the exe goes without its icon");
    }
}

/// The newest x64 rc.exe of the Windows 10/11 SDK.
fn find_rc() -> Option<std::path::PathBuf> {
    let root = std::path::Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let mut versions: Vec<_> = std::fs::read_dir(root).ok()?.flatten().map(|e| e.path()).filter(|p| p.join("x64").join("rc.exe").exists()).collect();
    versions.sort();
    versions.pop().map(|p| p.join("x64").join("rc.exe"))
}
