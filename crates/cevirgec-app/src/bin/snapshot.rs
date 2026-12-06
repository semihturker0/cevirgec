//! Renders the main window to a PNG without a display.
//!
//! cargo run -p cevirgec-app --bin snapshot -- [--dark] [--lang tr] [--word consensus] [--out file.png]
//!
//! It swaps Slint's normal windowing backend for the software renderer and
//! draws one frame into a pixel buffer. Useful on servers and in CI.

use std::error::Error;
use std::fs::File;
use std::io::BufWriter;
use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, WindowAdapter};
use slint::{ComponentHandle, Rgb8Pixel};

const WIDTH: u32 = 1280;
const HEIGHT: u32 = 820;

struct Headless(Rc<MinimalSoftwareWindow>);

impl Platform for Headless {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, slint::PlatformError> {
        Ok(self.0.clone())
    }
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    let at = args.iter().position(|a| a == name)?;
    args.get(at + 1).cloned()
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<String> = std::env::args().collect();
    let dark = args.iter().any(|a| a == "--dark");
    let lang = arg_value(&args, "--lang").unwrap_or_else(|| "tr".into());
    let word = arg_value(&args, "--word").unwrap_or_else(|| "consensus".into());
    let out = arg_value(&args, "--out").unwrap_or_else(|| "snapshot.png".into());

    let window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(Headless(window.clone())))?;

    let ui = cevirgec_app::build_ui(&lang)?;
    ui.global::<cevirgec_app::Theme>().set_dark(dark);
    window.set_size(slint::PhysicalSize::new(WIDTH, HEIGHT));
    ui.show()?;

    // Simulate a click inside the chosen word.
    if let Some(at) = ui.get_document_text().find(word.as_str()) {
        ui.invoke_select_word_at((at + 1) as i32);
    }

    slint::platform::update_timers_and_animations();
    let mut pixels = vec![Rgb8Pixel { r: 0, g: 0, b: 0 }; (WIDTH * HEIGHT) as usize];
    window.draw_if_needed(|renderer| {
        renderer.render(&mut pixels, WIDTH as usize);
    });

    let mut encoder = png::Encoder::new(BufWriter::new(File::create(&out)?), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let bytes: Vec<u8> = pixels.iter().flat_map(|p| [p.r, p.g, p.b]).collect();
    encoder.write_header()?.write_image_data(&bytes)?;

    println!("{out}");
    Ok(())
}
