// Compiles the `.slint` UI into Rust code at build time, so nothing is
// interpreted at run time. Translations under `lang/` are embedded in the
// binary: no loose files to ship.
fn main() {
    let config = slint_build::CompilerConfiguration::new().with_bundled_translations("lang");
    slint_build::compile_with_config("ui/app.slint", config).expect("UI should compile");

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
