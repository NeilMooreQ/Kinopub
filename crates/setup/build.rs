fn main() {
    slint_build::compile("ui/setup.slint").unwrap();
    icon();
    // A manifest of its own: no elevation, sharp on high DPI.
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("setup.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}", manifest.display());
    }
}

/// The installer's icon (the app's: ../app/icon): a resource
/// compiled with the Windows SDK's rc.exe (`RC` overrides where it is) and
/// handed to the linker. Without the SDK the exe simply has no icon.
fn icon() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../app/icon");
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
