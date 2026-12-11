use dioxus::prelude::*;

fn main() {
    LaunchBuilder::new()
        .with_cfg(desktop! {
            use dioxus::desktop::{Config, LogicalSize, WindowBuilder};

            // The background colour matches the app, so the window does not
            // flash white before the stylesheet loads.
            Config::new()
                .with_window(
                    WindowBuilder::new()
                        .with_title("tocca")
                        .with_inner_size(LogicalSize::new(1280.0, 800.0)),
                )
                .with_background_color((10, 10, 10, 255))
        })
        .launch(tocca::ui::App);
}
