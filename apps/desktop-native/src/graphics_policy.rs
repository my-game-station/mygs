//! Keep iced's Linux window compositor on hardware when a render device exists.
use std::sync::{
    Once, OnceLock,
    atomic::{AtomicBool, Ordering},
};

static REQUIRE_HARDWARE: AtomicBool = AtomicBool::new(false);
static BACKEND: OnceLock<iced::wgpu::Backends> = OnceLock::new();

pub(crate) fn configure() {
    let hardware = std::fs::read_dir("/sys/class/drm")
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|entry| {
            entry.file_name().to_string_lossy().starts_with("renderD")
                && entry.path().join("device/driver").exists()
        })
        || std::path::Path::new("/dev/nvidiactl").exists();
    REQUIRE_HARDWARE.store(hardware, Ordering::Relaxed);
    configure_backend(hardware);
    install_adapter_log();
    if !hardware {
        mygs_library::log::line("native", "renderer adapter=CPU backend=tiny-skia");
    }
}

fn configure_backend(hardware: bool) {
    let mut blocked = std::env::var("VK_LOADER_DRIVERS_DISABLE").unwrap_or_default();
    if !blocked.is_empty() {
        blocked.push(',');
    }
    blocked.push_str("*lvp*,*lavapipe*");
    // This runs at the start of the app process, before iced, wgpu, or the
    // bridge start threads. These settings are private to this process tree.
    unsafe {
        std::env::set_var("ICED_BACKEND", if hardware { "wgpu" } else { "tiny-skia" });
        std::env::set_var("WGPU_POWER_PREF", "high");
        std::env::set_var("WGPU_BACKEND", "vulkan,gl");
        std::env::set_var("VK_LOADER_DRIVERS_DISABLE", blocked);
    }
}

pub(crate) fn install_adapter_log() {
    let _ = log::set_logger(&ADAPTER_LOG);
    log::set_max_level(log::LevelFilter::Info);
}

static ADAPTER_LOG: AdapterLog = AdapterLog;
struct AdapterLog;
impl log::Log for AdapterLog {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.target() == "iced_wgpu::window::compositor" && metadata.level() == log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let value = record.args().to_string();
        let Some((name, backend, kind)) = adapter_fields(&value) else {
            return;
        };
        if REQUIRE_HARDWARE.load(Ordering::Relaxed) && software_adapter(name, kind) {
            mygs_library::log::line(
                "native",
                "renderer error: no hardware adapter can present this window",
            );
            std::process::exit(1);
        }
        let _ = BACKEND.set(match backend {
            "Vulkan" => iced::wgpu::Backends::VULKAN,
            "Gl" => iced::wgpu::Backends::GL,
            _ => iced::wgpu::Backends::PRIMARY,
        });
        static LOGGED: Once = Once::new();
        LOGGED.call_once(|| {
            mygs_library::log::line(
                "native",
                &format!("renderer adapter={name} backend={backend} type={kind}"),
            )
        });
    }

    fn flush(&self) {}
}

fn adapter_fields(value: &str) -> Option<(&str, &str, &str)> {
    let value = value.strip_prefix("Selected: AdapterInfo {")?;
    let field = |prefix: &str| {
        value
            .lines()
            .find_map(|line| line.trim().strip_prefix(prefix))
            .map(|value| value.trim_end_matches(','))
    };
    Some((
        field("name: ")?,
        field("backend: ")?,
        field("device_type: ")?,
    ))
}

fn software_adapter(name: &str, kind: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    kind == "Cpu"
        || [
            "llvmpipe",
            "lavapipe",
            "softpipe",
            "swiftshader",
            "software rasterizer",
        ]
        .iter()
        .any(|driver| lower.contains(driver))
}

#[test]
fn log_extracts_only_the_selected_adapter() {
    let line = "Selected: AdapterInfo {\n    name: \"NVIDIA GeForce RTX 3090\",\n    device_type: DiscreteGpu,\n    backend: Vulkan,\n}";
    assert_eq!(
        adapter_fields(line),
        Some(("\"NVIDIA GeForce RTX 3090\"", "Vulkan", "DiscreteGpu"))
    );
    assert!(adapter_fields(&line.replace("Selected:", "Available adapters:")).is_none());
    assert!(software_adapter("llvmpipe (LLVM 23)", "Other"));
    assert!(software_adapter("Unknown", "Cpu"));
    assert!(!software_adapter("NVIDIA GeForce RTX 3090", "DiscreteGpu"));
}

// The capture renderer uses the window's device and queue. iced's Engine
// constructor takes an Adapter as well, to test the backend's atlas support.
pub(crate) fn hardware_adapter() -> Option<iced::wgpu::Adapter> {
    use iced::wgpu;
    static ADAPTER: std::sync::OnceLock<Option<wgpu::Adapter>> = std::sync::OnceLock::new();
    ADAPTER
        .get_or_init(|| {
            let backends = BACKEND
                .get()
                .copied()
                .or_else(wgpu::Backends::from_env)
                .unwrap_or(wgpu::Backends::PRIMARY);
            let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
                backends,
                flags: wgpu::InstanceFlags::empty(),
                ..Default::default()
            });
            instance
                .enumerate_adapters(backends)
                .into_iter()
                .filter_map(|adapter| {
                    let info = adapter.get_info();
                    let priority = match info.device_type {
                        wgpu::DeviceType::DiscreteGpu => 0,
                        wgpu::DeviceType::IntegratedGpu => 1,
                        wgpu::DeviceType::VirtualGpu => 2,
                        wgpu::DeviceType::Other if !software_adapter(&info.name, "Other") => 3,
                        _ => return None,
                    };
                    Some(((priority, info.backend != wgpu::Backend::Vulkan), adapter))
                })
                .min_by_key(|(priority, _)| *priority)
                .map(|(_, adapter)| adapter)
        })
        .clone()
}

/// Verify the actual surface-compatible compositor on an isolated display.
#[cfg(feature = "frame-benchmark")]
pub(crate) fn probe_renderer(policy: bool) -> iced::Result {
    if policy {
        configure();
    } else {
        install_adapter_log();
    }
    fn view(_: &()) -> iced::Element<'_, iced::window::Id> {
        iced::widget::Space::new().into()
    }
    iced::application(
        || (),
        |_: &mut (), id: iced::window::Id| iced::window::close::<iced::window::Id>(id),
        view,
    )
    .window(iced::window::Settings {
        visible: false,
        ..Default::default()
    })
    .subscription(|_| iced::window::open_events())
    .run()
}
