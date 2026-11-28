#![cfg_attr(all(not(debug_assertions), not(test)), windows_subsystem = "windows")]

mod app;
mod hashing;
mod i18n;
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
use i18n::message;

fn main() {
    let settings = settings::Settings::load();
    let language = settings.language.resolve();
    if let Err(error) = run(settings, language) {
        rfd::MessageDialog::new()
            .set_title("Hash Tools")
            .set_level(rfd::MessageLevel::Error)
            .set_description(
                message!(
                    "無法啟動 Hash Tools（{error}）",
                    "Could not start Hash Tools ({error})",
                    "Hash Tools を起動できませんでした（{error}）"
                )
                .get(language),
            )
            .show();
    }
}

fn run(settings: settings::Settings, language: i18n::Language) -> Result<(), slint::PlatformError> {
    let taskbar_icon = taskbar_icon(language)?;
    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("software".into())
        .with_winit_window_attributes_hook(move |attributes| {
            attributes.with_taskbar_icon(Some(taskbar_icon.clone()))
        })
        .select()?;
    let window = MainWindow::new()?;
    language
        .select_catalog()
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let _timer = app::connect(&window, settings, language);
    window.run()
}

fn taskbar_icon(language: i18n::Language) -> Result<Icon, slint::PlatformError> {
    let image = slint::Image::load_from_svg_data(include_bytes!("../assets/hash-tools.svg"))
        .map_err(|error| slint::PlatformError::Other(error.to_string()))?;
    let pixels = image.to_rgba8().ok_or_else(|| {
        slint::PlatformError::Other(
            message!(
                "無法轉換內嵌的工作列圖示",
                "Could not convert the embedded taskbar icon",
                "埋め込みのタスクバーアイコンを変換できませんでした"
            )
            .get(language)
            .into(),
        )
    })?;
    Icon::from_rgba(pixels.as_bytes().to_vec(), pixels.width(), pixels.height())
        .map_err(|error| slint::PlatformError::Other(error.to_string()))
}
