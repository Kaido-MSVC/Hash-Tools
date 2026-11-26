#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod app;
mod hashing;
mod jobs;
mod manifest;
mod scope;
mod settings;
#[cfg(test)]
mod tests;

use slint::ComponentHandle;
use slint::winit_030::winit::{platform::windows::WindowAttributesExtWindows, window::Icon};

#[allow(
    clippy::all,
    clippy::pedantic,
    clippy::allow_attributes,
    clippy::allow_attributes_without_reason,
    clippy::as_conversions,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::clone_on_ref_ptr,
    clippy::fn_params_excessive_bools,
    clippy::redundant_clone,
    clippy::todo,
    clippy::unwrap_used,
    clippy::wildcard_imports,
    missing_debug_implementations,
    unreachable_pub,
    reason = "Slint 1.19.1 generates this module from the declarative UI"
)]
mod generated {
    slint::include_modules!();
}
use generated::{Data, MainWindow};

fn main() {
    if let Err(error) = run() {
        rfd::MessageDialog::new()
            .set_title("Hash Tools")
            .set_level(rfd::MessageLevel::Error)
            .set_description(format!("無法啟動雜湊工具（{error}）"))
            .show();
    }
}

fn run() -> Result<(), slint::PlatformError> {
    let taskbar_icon = taskbar_icon()?;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(move |attributes| {
            attributes.with_taskbar_icon(Some(taskbar_icon.clone()))
        })
        .select()?;
    let window = MainWindow::new()?;
    let _timer = app::connect(&window);
    window.run()
}

fn taskbar_icon() -> Result<Icon, slint::PlatformError> {
    let image = slint::Image::load_from_svg_data(include_bytes!("../assets/hash-tools.svg"))
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let pixels = image
        .to_rgba8()
        .ok_or_else(|| slint::PlatformError::Other("無法轉換已內嵌的工作列圖示".into()))?;
    Icon::from_rgba(pixels.as_bytes().to_vec(), pixels.width(), pixels.height())
        .map_err(|error| slint::PlatformError::Other(error.to_string()))
}
