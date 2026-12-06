// Compiles the `.slint` UI into Rust code at build time, so nothing is
// interpreted at run time. Translations under `lang/` are embedded in the
// binary: no loose files to ship.
fn main() {
    let config = slint_build::CompilerConfiguration::new().with_bundled_translations("lang");
    slint_build::compile_with_config("ui/app.slint", config).expect("UI should compile");
}
