//! Kentcord client library: shared by the Windows/Linux exe and the Android APK.
mod app;
mod audio;
mod ime;
mod net;
mod notify;
mod platform;
mod proto;
mod sound;
mod wallpaper;

pub use app::run;

/// Desktop entry point.
#[cfg(not(target_os = "android"))]
pub fn run_desktop() -> eframe::Result<()> {
    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Kentcord")
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([760.0, 480.0]),
        ..Default::default()
    };
    run(opts)
}

/// Android entry point (called by GameActivity).
#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: winit::platform::android::activity::AndroidApp) {
    let _ = app::CONFIG_DIR.set(app.internal_data_path().unwrap_or_else(|| "/data/local/tmp".into()));
    let _ = ime::APP.set(app.clone());
    let opts = eframe::NativeOptions { android_app: Some(app), ..Default::default() };
    let _ = run(opts);
}
