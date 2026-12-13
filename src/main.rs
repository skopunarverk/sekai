#![warn(clippy::all, rust_2018_idioms)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")] // hide console window on Windows in release

fn wgpu_device_descriptor(
    adapter: &eframe::wgpu::Adapter,
) -> eframe::wgpu::DeviceDescriptor<'static> {
    let base_limits = if adapter.get_info().backend == eframe::wgpu::Backend::Gl {
        eframe::wgpu::Limits::downlevel_webgl2_defaults()
    } else {
        eframe::wgpu::Limits::default()
    };
    let adapter_limits = adapter.limits();
    eframe::wgpu::DeviceDescriptor {
        label: Some("egui wgpu device"),
        required_features: eframe::wgpu::Features::default(),
        required_limits: eframe::wgpu::Limits {
            max_texture_dimension_2d: 8192.min(adapter_limits.max_texture_dimension_2d),
            max_buffer_size: adapter_limits.max_buffer_size,
            ..base_limits
        },
        memory_hints: eframe::wgpu::MemoryHints::default(),
    }
}

#[cfg(not(target_arch = "wasm32"))]
const DEFAULT_NATIVE_VIEWPORT_INNER_SIZE: [f32; 2] = [1760.0, 990.0];
#[cfg(not(target_arch = "wasm32"))]
const MIN_NATIVE_VIEWPORT_INNER_SIZE: [f32; 2] = [1280.0, 720.0];
#[cfg(not(target_arch = "wasm32"))]
const ACCEPTANCE_NATIVE_VIEWPORT_INNER_SIZE: [f32; 2] = [1280.0, 720.0];

#[cfg(not(target_arch = "wasm32"))]
fn native_acceptance_viewport_requested(
    frame_stats: Option<&str>,
    acceptance_viewport: Option<&str>,
) -> bool {
    frame_stats == Some("1") && acceptance_viewport == Some("1280x720")
}

#[cfg(not(target_arch = "wasm32"))]
fn native_viewport_inner_size(
    frame_stats: Option<&str>,
    acceptance_viewport: Option<&str>,
) -> [f32; 2] {
    if native_acceptance_viewport_requested(frame_stats, acceptance_viewport) {
        ACCEPTANCE_NATIVE_VIEWPORT_INNER_SIZE
    } else {
        DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn native_viewport_decorated(frame_stats: Option<&str>, acceptance_viewport: Option<&str>) -> bool {
    !native_acceptance_viewport_requested(frame_stats, acceptance_viewport)
}

#[cfg(not(target_arch = "wasm32"))]
fn native_viewport_app_id(
    frame_stats: Option<&str>,
    acceptance_viewport: Option<&str>,
) -> Option<&'static str> {
    native_acceptance_viewport_requested(frame_stats, acceptance_viewport)
        .then_some("sekai-frame-stats-acceptance")
}

// When compiling natively:
#[cfg(not(target_arch = "wasm32"))]
fn main() -> eframe::Result {
    use std::sync::Arc;

    use eframe::{egui_wgpu, wgpu};

    env_logger::init(); // Log to stderr (if you run with `RUST_LOG=debug`).

    let frame_stats = std::env::var("SEKAI_FRAME_STATS").ok();
    let frame_stats_viewport = std::env::var("SEKAI_FRAME_STATS_VIEWPORT").ok();
    let viewport_inner_size =
        native_viewport_inner_size(frame_stats.as_deref(), frame_stats_viewport.as_deref());
    let acceptance_viewport_requested =
        viewport_inner_size == ACCEPTANCE_NATIVE_VIEWPORT_INNER_SIZE;
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Sekai - World & Atlas Generator")
        .with_inner_size(viewport_inner_size)
        .with_decorations(native_viewport_decorated(
            frame_stats.as_deref(),
            frame_stats_viewport.as_deref(),
        ))
        .with_min_inner_size(MIN_NATIVE_VIEWPORT_INNER_SIZE)
        .with_icon(
            // NOTE: Adding an icon is optional
            eframe::icon_data::from_png_bytes(&include_bytes!("../assets/icon-256.png")[..])
                .expect("Failed to load icon"),
        );
    if let Some(app_id) =
        native_viewport_app_id(frame_stats.as_deref(), frame_stats_viewport.as_deref())
    {
        viewport = viewport.with_app_id(app_id);
    }
    let native_options = eframe::NativeOptions {
        vsync: true,
        persist_window: !acceptance_viewport_requested,
        wgpu_options: egui_wgpu::WgpuConfiguration {
            present_mode: wgpu::PresentMode::AutoVsync,
            desired_maximum_frame_latency: Some(1),
            on_surface_error: Arc::new(|e| {
                println!("WGPU error: {e:?}");
                egui_wgpu::SurfaceErrorAction::SkipFrame
            }),
            wgpu_setup: egui_wgpu::WgpuSetup::CreateNew(egui_wgpu::WgpuSetupCreateNew {
                device_descriptor: Arc::new(wgpu_device_descriptor),
                ..Default::default()
            }),
            // wgpu_setup: egui_wgpu::WgpuSetup::CreateNew( {
            //     instance_descriptor: wgpu::InstanceDescriptor {
            //         backends: wgpu::Backends::all(),
            //         flags: wgpu::InstanceFlags::default(),
            //         backend_options: wgpu::BackendOptions::default(),
            //     },
            //     power_preference: wgpu::PowerPreference::HighPerformance,
            //     device_descriptor: Arc::new(|_adapter| wgpu::DeviceDescriptor {
            //         label: Some("egui-wgpu"),
            //         ..Default::default()
            //     }),
            // }),
        },
        viewport,
        ..Default::default()
    };
    // Keep the historical `app_name` (`"Sekai - World Generator"`) so eframe 0.31 continues reading
    // existing `%APPDATA%\Sekai - World Generator\data\app.ron` user preferences on upgrade.
    let run_result = eframe::run_native(
        "Sekai - World Generator",
        native_options,
        Box::new(|cc| Ok(Box::new(sekai::TemplateApp::new(cc)))),
    );
    if let Err(err) = &run_result {
        let message = format!(
            "Sekai failed to start the graphics renderer.\n\
             Sekai 无法启动图形渲染器。\n\n\
             Details / 错误详情:\n{err}\n\n\
             Troubleshooting / 排查建议:\n\
             1. Update your GPU driver (DirectX 12, Vulkan, or OpenGL 3.3+).\n\
             2. Try launching with environment variable WGPU_BACKEND=dx12, vulkan, or gl.\n\
             3. Report issues at https://github.com/skopunarverk/sekai/issues"
        );
        log::error!("{message}");
        sekai::show_fatal_error_dialog("Sekai - Startup Error / 启动失败", &message);
    }
    run_result
}

#[cfg(all(target_arch = "wasm32", target_feature = "atomics"))]
fn init_wasm_rayon_pool() {
    let cores = web_sys::window()
        .map(|window| window.navigator().hardware_concurrency() as usize)
        .unwrap_or(4);
    // Reserve headroom for the UI/WebGPU main thread and coordinator worker,
    // and cap worker count to keep WebAssembly shared-memory usage bounded.
    let num_threads = cores.saturating_sub(2).clamp(2, 8);
    sekai::start_wasm_rayon_pool(num_threads);
}

// When compiling to web using trunk:
#[cfg(target_arch = "wasm32")]
fn main() {
    use eframe::wasm_bindgen::JsCast as _;

    // Redirect `log` message to `console.log` and friends:
    eframe::WebLogger::init(log::LevelFilter::Info).ok();

    // Spawn the shared Rayon Web Worker pool before awaiting WebGPU setup so
    // workers warm up concurrently while the GPU adapter initializes.
    #[cfg(target_feature = "atomics")]
    init_wasm_rayon_pool();

    let mut web_options = eframe::WebOptions::default();
    // SphericalFieldRenderer binds read-only storage buffers, which WebGL2 lacks.
    // Request WebGPU explicitly so unsupported browsers surface a clear message
    // rather than failing later inside renderer initialization.
    web_options.wgpu_options.wgpu_setup =
        eframe::egui_wgpu::WgpuSetup::CreateNew(eframe::egui_wgpu::WgpuSetupCreateNew {
            instance_descriptor: eframe::wgpu::InstanceDescriptor {
                backends: eframe::wgpu::Backends::BROWSER_WEBGPU,
                ..Default::default()
            },
            device_descriptor: std::sync::Arc::new(wgpu_device_descriptor),
            ..Default::default()
        });

    wasm_bindgen_futures::spawn_local(async {
        let document = web_sys::window()
            .expect("No window")
            .document()
            .expect("No document");

        let canvas = document
            .get_element_by_id("the_canvas_id")
            .expect("Failed to find the_canvas_id")
            .dyn_into::<web_sys::HtmlCanvasElement>()
            .expect("the_canvas_id was not a HtmlCanvasElement");

        let start_result = eframe::WebRunner::new()
            .start(
                canvas,
                web_options,
                Box::new(|cc| Ok(Box::new(sekai::TemplateApp::new(cc)))),
            )
            .await;

        // Remove the loading text and spinner:
        if let Some(loading_text) = document.get_element_by_id("loading_text") {
            match start_result {
                Ok(_) => {
                    loading_text.remove();
                }
                Err(e) => {
                    log::error!("Failed to start Sekai WebRunner: {e:?}");
                    loading_text.set_inner_html(
                        "<div class=\"web-notice\">\
                            <h2>无法初始化 WebGPU 渲染上下文</h2>\
                            <p>Sekai 网页版需要支持 WebGPU 的浏览器（如 Chrome / Edge 113+），并通过 HTTPS 或 localhost 访问。</p>\
                            <p class=\"sub\">Unable to initialize WebGPU. Please open Sekai in a WebGPU-enabled browser over HTTPS or localhost, and check the browser console for details.</p>\
                        </div>",
                    );
                }
            }
        }
    });
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::{
        native_viewport_app_id, native_viewport_decorated, native_viewport_inner_size,
        ACCEPTANCE_NATIVE_VIEWPORT_INNER_SIZE, DEFAULT_NATIVE_VIEWPORT_INNER_SIZE,
    };

    #[test]
    fn acceptance_viewport_is_only_enabled_with_the_frame_sampler() {
        assert_eq!(
            native_viewport_inner_size(Some("1"), Some("1280x720")),
            ACCEPTANCE_NATIVE_VIEWPORT_INNER_SIZE
        );
        assert_eq!(
            native_viewport_inner_size(None, Some("1280x720")),
            DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
        );
        assert_eq!(
            native_viewport_inner_size(Some("0"), Some("1280x720")),
            DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
        );
        assert!(!native_viewport_decorated(Some("1"), Some("1280x720")));
        assert!(native_viewport_decorated(None, Some("1280x720")));
        assert_eq!(
            native_viewport_app_id(Some("1"), Some("1280x720")),
            Some("sekai-frame-stats-acceptance")
        );
        assert_eq!(native_viewport_app_id(None, Some("1280x720")), None);
    }

    #[test]
    fn default_and_malformed_acceptance_viewports_preserve_the_product_default() {
        assert_eq!(
            native_viewport_inner_size(None, None),
            DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
        );
        assert_eq!(
            native_viewport_inner_size(Some("1"), None),
            DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
        );
        assert_eq!(
            native_viewport_inner_size(Some("1"), Some("1280X720")),
            DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
        );
        assert_eq!(
            native_viewport_inner_size(Some("1"), Some("1920x1080")),
            DEFAULT_NATIVE_VIEWPORT_INNER_SIZE
        );
    }
}
