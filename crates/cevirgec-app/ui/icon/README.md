# App icon

A geometric fox reading a book whose cover carries the app in one sign: a
marked word with its meaning above it. Drawn for cevirgec, in the colours of
the app's theme; same license as the project.

- `cevirgec.svg`: the source. Edit this one.
- `cevirgec-256.png`: window and taskbar icon (`ui/app.slint`).
- `cevirgec.ico`: Windows exe icon, 16 to 256 px (`build.rs`).
- `crates/cevirgec-android/res/mipmap-*/ic_launcher_foreground.png`: Android
  launcher icon, as an adaptive icon: the drawing without its rounded square,
  on the same green (`res/values/colors.xml`); the launcher gives the shape.

After changing the SVG, run `./build.sh` (needs ImageMagick) and commit the
outputs with it.
