fn main() {
    slint_build::compile("ui/app.slint").unwrap();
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
