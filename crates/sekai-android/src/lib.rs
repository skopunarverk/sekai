//! Android tablet `NativeActivity` entrypoint for Sekai.

#![warn(clippy::all, rust_2018_idioms)]

#[cfg(target_os = "android")]
use android_activity::AndroidApp;

/// Launches the Sekai `eframe` + `wgpu` application inside Android's built-in `NativeActivity`.
///
/// # Arguments
///
/// * `app` - Handle provided by `android-activity` encapsulating the Android `NativeActivity`
///   lifecycle, input queue, and app-scoped internal/external storage directories.
#[cfg(target_os = "android")]
#[no_mangle]
pub fn android_main(app: AndroidApp) {
    use std::sync::Arc;

    use eframe::{egui, egui_wgpu, wgpu};

    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info"))
        .try_init();

    if let Some(export_root) = app
        .external_data_path()
        .or_else(|| app.internal_data_path())
    {
        log::info!(
            "Sekai Android storage root initialized at {}",
            export_root.display()
        );
        sekai::register_android_data_dir(export_root);
    }

    let persistence_path = app
        .internal_data_path()
        .or_else(|| app.external_data_path())
        .map(|dir| dir.join("app.ron"));

    let viewport = egui::ViewportBuilder::default()
        .with_title("Sekai - World & Atlas Generator")
        .with_fullscreen(true);

    let native_options = eframe::NativeOptions {
        vsync: true,
        persist_window: false,
        persistence_path,
        android_app: Some(app),
        wgpu_options: egui_wgpu::WgpuConfiguration {
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: Some(1),
            on_surface_error: Arc::new(|err| {
                log::warn!("Android WGPU surface event: {err:?}");
                egui_wgpu::SurfaceErrorAction::SkipFrame
            }),
            wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew {
                // The spherical vertex shader needs read-only storage buffers. GLES does
                // not guarantee them, so the manifest requires Vulkan 1.1 explicitly.
                instance_descriptor: wgpu::InstanceDescriptor {
                    backends: wgpu::Backends::VULKAN,
                    ..Default::default()
                },
                device_descriptor: Arc::new(sekai::gpu::wgpu_device_descriptor),
                ..Default::default()
            }),
        },
        viewport,
        ..Default::default()
    };

    if let Err(err) = eframe::run_native(
        "Sekai - World Generator",
        native_options,
        Box::new(|cc| Ok(Box::new(sekai::TemplateApp::new(cc)))),
    ) {
        log::error!("Sekai Android renderer exited with error: {err}");
    }
}
