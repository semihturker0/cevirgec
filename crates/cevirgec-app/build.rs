// Compiles the `.slint` UI into Rust code at build time, so nothing is
// interpreted at run time. Translations under `lang/` are embedded in the
// binary: no loose files to ship.
fn main() {
    let config = slint_build::CompilerConfiguration::new().with_bundled_translations("lang");
    slint_build::compile_with_config("ui/app.slint", config).expect("UI should compile");

    embed_course();

    // The icon Windows shows for the exe file itself (Explorer, shortcuts).
    // The window's own icon is set in app.slint. Checked by target, not by
    // `cfg!`: build scripts run on the machine that builds, not the target.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("ui/icon/cevirgec.ico");
        // Explorer → Properties → Details. Version numbers come from
        // Cargo.toml. Code signing checks these fields too, so they must
        // name the product the same way in every build.
        res.set("ProductName", "çevirgeç");
        res.set("FileDescription", "çevirgeç");
        res.set("CompanyName", "çevirgeç contributors");
        res.set("LegalCopyright", "AGPL-3.0-or-later");
        res.set("OriginalFilename", "cevirgec.exe");
        res.compile().expect("Windows resources should compile");
    }
}

/// Builds the course (D22) into the app: writes `course_files.rs` with every
/// lesson file under `course/en-tr`, as (path, text) pairs. A new lesson is
/// picked up by adding its file; nothing to list by hand. The course is
/// checked by a core test, not here.
fn embed_course() {
    use std::path::{Path, PathBuf};

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../course/en-tr");
    // Cargo watches a whole folder: any new or changed lesson rebuilds.
    println!("cargo:rerun-if-changed={}", root.display());
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    let mut folders = vec![root.clone()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(&folder).expect("course folder").flatten() {
            let path = entry.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|e| e == "toml") {
                let relative = path.strip_prefix(&root).expect("inside the course");
                let relative = relative.to_string_lossy().replace('\\', "/");
                files.push((relative, path));
            }
        }
    }
    files.sort();
    let mut out = String::from(
        "/// The course's files, made by build.rs.\npub(crate) const COURSE_FILES: &[(&str, &str)] = &[\n",
    );
    for (relative, path) in &files {
        // Debug formatting quotes and escapes the paths (Windows' \\ too).
        out += &format!(
            "    ({relative:?}, include_str!({:?})),\n",
            path.display().to_string()
        );
    }
    out += "];\n";
    let target = Path::new(&std::env::var("OUT_DIR").expect("OUT_DIR")).join("course_files.rs");
    std::fs::write(target, out).expect("write course_files.rs");
}
