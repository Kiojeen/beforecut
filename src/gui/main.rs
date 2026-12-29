//! The window. It checks and downloads through the same library as the command line.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod reveal;
#[cfg(test)]
mod tests;
mod view;
slint::include_modules!();

use beforecut::{fetch, project::Caches};

fn main() -> Result<(), slint::PlatformError> {
    let ui = MainWindow::new()?;
    // A folder can be named, as for the command line.
    if let Some(dir) = std::env::args_os().nth(1) {
        ui.set_folder(dir.to_string_lossy().as_ref().into());
    }
    let app = app::App::new(&ui, || Caches::from_env(vec![]), fetch::steps);
    let ended = ui.run();
    app.finish();
    ended
}
