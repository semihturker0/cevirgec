use slint::ComponentHandle; // brings `run()` into scope

fn main() -> Result<(), slint::PlatformError> {
    let ui = cevirgec_app::build_ui(&cevirgec_app::system_lang())?;
    ui.run()
}
