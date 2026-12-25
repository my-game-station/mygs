#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_scene_and_overlay_without_a_gpu() {
        let module = naga::front::wgsl::parse_str(include_str!("scene.wgsl")).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::empty(),
        )
        .validate(&module)
        .unwrap();
    }

    #[test]
    fn marker_uses_network_bit_order() {
        let words = marker_words(0x89abcdef, 0x123456789abcdef0);
        assert_eq!(words, [0x89abcdef, 0x12345678, 0x9abcdef0]);
    }

    #[test]
    fn counter_strip_is_a_gray_code_of_the_low_16_bits() {
        for frame in 0..=0x2_0000u32 {
            let bits = counter_bits(frame);
            assert!(bits <= 0xffff);
            assert_eq!(counter_frame(bits), frame & 0xffff);
            // A camera exposure across two frames then reads one of them, never a third value.
            assert_eq!((bits ^ counter_bits(frame.wrapping_add(1))).count_ones(), 1);
        }
        assert_eq!(counter_bits(u32::MAX) ^ counter_bits(0), 1 << 15);
        assert_eq!(
            [0, 1, 2, 3, 4, 0xffff].map(counter_bits),
            [0, 1, 3, 2, 6, 0x8000]
        );
    }

    #[test]
    fn only_pad_buttons_count_as_pad_presses() {
        assert!(is_pad_button(0x130)); // BTN_SOUTH
        assert!(is_pad_button(0x13e)); // BTN_THUMBR
        assert!(is_pad_button(0x120)); // BTN_TRIGGER
        assert!(is_pad_button(0x220)); // BTN_DPAD_UP
        assert!(is_pad_button(0x2c0)); // BTN_TRIGGER_HAPPY1
        assert!(!is_pad_button(0x110)); // BTN_LEFT, a mouse
        assert!(!is_pad_button(0x14a)); // BTN_TOUCH
        assert!(!is_pad_button(30)); // KEY_A
    }

    #[test]
    fn invalid_control_leaves_previous_value_in_place() {
        let mut settings = Settings::default();
        settings.set("fps", "120").unwrap();
        assert!(settings.set("fps", "0").is_err());
        assert_eq!(settings.fps, 120.0);
        settings.set("fps", "59.94").unwrap();
        assert_eq!(settings.fps, 59.94);
        assert!(settings.set("fps", "NaN").is_err());
        assert!(settings.set("fps", "240.5").is_err());
        assert_eq!(settings.fps, 59.94);
        assert!(settings.set("motion", "3").is_err());
        assert_eq!(settings.motion, 1);
    }

    #[test]
    fn first_fullscreen_size_command_compares_against_the_swapchain() {
        let (sender, socket) = UnixDatagram::pair().unwrap();
        socket.set_nonblocking(true).unwrap();
        let mut settings = Settings {
            fullscreen: true,
            ..Settings::default()
        };
        let launch_size = PhysicalSize::new(3840, 2160);
        let smaller_size = PhysicalSize::new(1280, 720);

        assert_eq!(
            Control::poll(&socket, &mut settings, launch_size).unwrap(),
            ControlAction::Continue
        );
        sender.send(b"size=1280x720\n").unwrap();
        assert_eq!(
            Control::poll(&socket, &mut settings, launch_size).unwrap(),
            ControlAction::Resize(smaller_size)
        );
        sender.send(b"size=1280x720\n").unwrap();
        assert_eq!(
            Control::poll(&socket, &mut settings, smaller_size).unwrap(),
            ControlAction::Continue
        );
        sender.send(b"size=1920x1080\n").unwrap();
        assert_eq!(
            Control::poll(&socket, &mut settings, smaller_size).unwrap(),
            ControlAction::Resize(PhysicalSize::new(1920, 1080))
        );
    }
}

use std::{
    error::Error,
    fs::{File, OpenOptions},
    io,
    os::fd::AsRawFd,
    os::unix::fs::{FileTypeExt, OpenOptionsExt},
    os::unix::net::UnixDatagram,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use wgpu::util::DeviceExt;
use winit::{
    application::ApplicationHandler,
    dpi::PhysicalSize,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy},
    platform::x11::EventLoopBuilderExtX11,
    window::{Fullscreen, Window, WindowId},
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

struct Settings {
    load: u32,
    motion: u32,
    detail: u32,
    fps: f64,
    size: PhysicalSize<u32>,
    seconds: u64,
    fullscreen: bool,
    latency: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            load: 500,
            motion: 1,
            detail: 12,
            fps: 60.0,
            size: PhysicalSize::new(1280, 720),
            seconds: 0,
            fullscreen: false,
            latency: false,
        }
    }
}

impl Settings {
    fn set(&mut self, key: &str, value: &str) -> Result<()> {
        if key == "size" {
            let (width, height) = value.split_once('x').ok_or("size requires WIDTHxHEIGHT")?;
            self.size =
                PhysicalSize::new(bounded(width, 320..=7680)?, bounded(height, 180..=4320)?);
            return Ok(());
        }
        if key == "fps" {
            // Fractional, so the rate can match a display refresh such as 59.94 or 143.856.
            let fps: f64 = value.parse()?;
            if !(1.0..=240.0).contains(&fps) {
                return Err(format!("{value} is outside 1..=240").into());
            }
            self.fps = fps;
            return Ok(());
        }
        let (field, range) = match key {
            "load" => (&mut self.load, 1..=100_000),
            "motion" => (&mut self.motion, 0..=2),
            "detail" => (&mut self.detail, 1..=128),
            _ => return Err(format!("unknown setting {key}").into()),
        };
        *field = bounded(value, range)?;
        Ok(())
    }

    fn parse() -> Result<Option<Self>> {
        let mut settings = Self::default();
        let mut args = std::env::args().skip(1);
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--help" | "-h" => {
                    println!(
                        "mygs-testgame [--load N] [--motion 0|1|2] [--detail N] [--fps N] [--size WIDTHxHEIGHT] [--seconds N] [--fullscreen] [--latency]"
                    );
                    return Ok(None);
                }
                "--fullscreen" => settings.fullscreen = true,
                "--latency" => settings.latency = true,
                "--seconds" => {
                    settings.seconds = args.next().ok_or("seconds requires N")?.parse()?
                }
                "--load" | "--motion" | "--detail" | "--fps" | "--size" => {
                    settings.set(&arg[2..], &args.next().ok_or("missing option value")?)?;
                }
                _ => return Err(format!("unknown argument {arg}").into()),
            }
        }
        Ok(Some(settings))
    }
}

fn bounded(value: &str, range: std::ops::RangeInclusive<u32>) -> Result<u32> {
    let number = value.parse()?;
    if range.contains(&number) {
        Ok(number)
    } else {
        Err(format!("{value} is outside {range:?}").into())
    }
}

struct Control {
    socket: UnixDatagram,
    path: PathBuf,
    _lock: File,
}

#[derive(Debug, PartialEq, Eq)]
enum ControlAction {
    Continue,
    Quit,
    Resize(PhysicalSize<u32>),
}

impl Control {
    fn open() -> Result<Self> {
        let path = PathBuf::from(
            std::env::var_os("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is required")?,
        )
        .join("mygs-testgame.ctl");
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path.with_extension("lock"))?;
        // The kernel releases the lock even if MyGS stops the game with a signal.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        match std::fs::symlink_metadata(&path) {
            Ok(info) if info.file_type().is_socket() => {
                let probe = UnixDatagram::unbound()?;
                if !matches!(probe.connect(&path), Err(e) if e.kind() == io::ErrorKind::ConnectionRefused)
                {
                    return Err("control socket is already in use".into());
                }
                std::fs::remove_file(&path)?;
            }
            Ok(_) => return Err("control path is occupied by a non-socket".into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
        let control = Self {
            socket: UnixDatagram::bind(&path)?,
            path,
            _lock: lock,
        };
        std::fs::set_permissions(
            &control.path,
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )?;
        control.socket.set_nonblocking(true)?;
        Ok(control)
    }

    fn poll(
        socket: &UnixDatagram,
        settings: &mut Settings,
        render_size: PhysicalSize<u32>,
    ) -> io::Result<ControlAction> {
        if settings.fullscreen {
            // Fullscreen starts at the display size, independently of the launch size setting.
            settings.size = render_size;
        }
        let old_size = settings.size;
        let mut buffer = [0u8; 1025];
        for _ in 0..32 {
            let size = match socket.recv(&mut buffer) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                result => result?,
            };
            if size == buffer.len() {
                continue;
            }
            if let Ok(lines) = std::str::from_utf8(&buffer[..size]) {
                for line in lines.lines().map(str::trim).filter(|line| !line.is_empty()) {
                    if line == "quit" {
                        return Ok(ControlAction::Quit);
                    }
                    let result = line
                        .split_once('=')
                        .ok_or_else(|| "expected key=value".into())
                        .and_then(|(key, value)| settings.set(key.trim(), value.trim()));
                    if let Err(error) = result {
                        eprintln!("mygs-testgame control: {error}");
                    }
                }
            }
        }
        Ok(if settings.size == old_size {
            ControlAction::Continue
        } else {
            ControlAction::Resize(settings.size)
        })
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
struct Frame {
    scene: [f32; 4],
    words: [u32; 4],
    marker: [u32; 4],
}

/// Strip value for a frame: the low 16 bits as a Gray code, so consecutive frames differ in one cell.
fn counter_bits(frame: u32) -> u32 {
    let low = frame & 0xffff;
    low ^ (low >> 1)
}

/// Inverse of `counter_bits`: the low 16 bits of the frame number read from the strip.
#[cfg(test)]
fn counter_frame(bits: u32) -> u32 {
    (0..16).fold(0, |frame, shift| frame ^ (bits >> shift))
}

fn marker_words(frame: u32, micros: u64) -> [u32; 3] {
    [frame, (micros >> 32) as u32, micros as u32]
}

fn monotonic_micros() -> io::Result<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // CLOCK_MONOTONIC is also the clock used by the Linux Vulkan capture layer.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut time) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(time.tv_sec as u64 * 1_000_000 + time.tv_nsec as u64 / 1000)
}

struct Renderer {
    window: Arc<Window>,
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    depth: wgpu::TextureView,
    background: wgpu::RenderPipeline,
    scene: wgpu::RenderPipeline,
    overlay: wgpu::RenderPipeline,
    uniform: wgpu::Buffer,
    bind: wgpu::BindGroup,
}

const DEPTH: wgpu::TextureFormat = wgpu::TextureFormat::Depth24Plus;

impl Renderer {
    async fn new(window: Arc<Window>) -> Result<Self> {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..Default::default()
        });
        let surface = instance.create_surface(window.clone())?;
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: wgpu::PowerPreference::HighPerformance,
                compatible_surface: Some(&surface),
                force_fallback_adapter: false,
            })
            .await
            .ok_or("no Vulkan adapter for the window")?;
        let (device, queue) = adapter
            .request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("MyGS Test Scene"),
                    required_features: wgpu::Features::empty(),
                    required_limits: wgpu::Limits::default(),
                },
                None,
            )
            .await?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .ok_or("Vulkan surface has no supported format")?;
        config.present_mode = wgpu::PresentMode::AutoNoVsync;
        surface.configure(&device, &config);
        let depth = Self::depth(&device, &config);
        let shader = device.create_shader_module(wgpu::include_wgsl!("scene.wgsl"));
        let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("frame"),
            contents: bytemuck::bytes_of(&Frame {
                scene: [0.; 4],
                words: [0; 4],
                marker: [0; 4],
            }),
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: None,
            layout: &layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[&layout],
            push_constant_ranges: &[],
        });
        let pipeline = |vertex, fragment, scene: bool| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(vertex),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState {
                    module: &shader,
                    entry_point: vertex,
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: fragment,
                    compilation_options: Default::default(),
                    targets: &[Some(config.format.into())],
                }),
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: scene.then_some(wgpu::DepthStencilState {
                    format: DEPTH,
                    depth_write_enabled: true,
                    depth_compare: wgpu::CompareFunction::Less,
                    stencil: Default::default(),
                    bias: Default::default(),
                }),
                multisample: Default::default(),
                multiview: None,
            })
        };
        let background = pipeline("overlay_vertex", "background_fragment", false);
        let scene = pipeline("scene_vertex", "scene_fragment", true);
        let overlay = pipeline("overlay_vertex", "overlay_fragment", false);
        Ok(Self {
            window,
            surface,
            device,
            queue,
            config,
            depth,
            background,
            scene,
            overlay,
            uniform,
            bind,
        })
    }

    fn depth(device: &wgpu::Device, config: &wgpu::SurfaceConfiguration) -> wgpu::TextureView {
        device
            .create_texture(&wgpu::TextureDescriptor {
                label: Some("scene depth"),
                size: wgpu::Extent3d {
                    width: config.width,
                    height: config.height,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: DEPTH,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
                view_formats: &[],
            })
            .create_view(&Default::default())
    }

    fn resize(&mut self, size: PhysicalSize<u32>) {
        if size.width != 0 && size.height != 0 {
            self.config.width = size.width;
            self.config.height = size.height;
            self.surface.configure(&self.device, &self.config);
            self.depth = Self::depth(&self.device, &self.config);
        }
    }

    fn present(
        &self,
        output: wgpu::SurfaceTexture,
        settings: &Settings,
        time: f32,
        number: u32,
        flash: bool,
    ) -> Result<u64> {
        let view = output.texture.create_view(&Default::default());
        let mut encoder = self.device.create_command_encoder(&Default::default());
        for (pipeline, depth, clear, vertices, instances) in [
            (
                &self.background,
                None,
                wgpu::LoadOp::Clear(wgpu::Color {
                    r: 0.014,
                    g: 0.022,
                    b: 0.039,
                    a: 1.0,
                }),
                3,
                1,
            ),
            (
                &self.scene,
                Some(&self.depth),
                wgpu::LoadOp::Load,
                36,
                settings.load,
            ),
            (&self.overlay, None, wgpu::LoadOp::Load, 3, 1),
        ] {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: None,
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: clear,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: depth.map(|view| {
                    wgpu::RenderPassDepthStencilAttachment {
                        view,
                        depth_ops: Some(wgpu::Operations {
                            load: wgpu::LoadOp::Clear(1.0),
                            store: wgpu::StoreOp::Discard,
                        }),
                        stencil_ops: None,
                    }
                }),
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            pass.set_bind_group(0, &self.bind, &[]);
            pass.draw(0..vertices, 0..instances);
        }
        let commands = encoder.finish();
        // The marker has to be committed before submitting the draw and calling present.
        let micros = monotonic_micros()?;
        let [frame, high, low] = marker_words(number, micros);
        let cell = (8 * self.config.height).div_ceil(1080).max(4);
        // A block of 0 hides the latency marker; 27 pixels at 1080p.
        let block = if settings.latency {
            (self.config.height / 40).max(4)
        } else {
            0
        };
        self.queue.write_buffer(
            &self.uniform,
            0,
            bytemuck::bytes_of(&Frame {
                scene: [
                    time,
                    self.config.width as f32 / self.config.height as f32,
                    settings.detail as f32,
                    settings.load as f32,
                ],
                words: [frame, high, low, cell],
                marker: [counter_bits(number), flash.into(), block, self.config.width],
            }),
        );
        self.queue.submit([commands]);
        output.present();
        Ok(micros)
    }
}

struct App {
    settings: Settings,
    control: Control,
    renderer: Option<Renderer>,
    error: Option<Box<dyn Error>>,
    start: Instant,
    next: Instant,
    previous: Instant,
    last_present: Option<Instant>,
    sample: Instant,
    intervals: Vec<Duration>,
    presents: u64,
    dropped: u64,
    frame: u32,
    scene_time: f32,
    /// Inputs received since the last present; the next present is the first frame they affect.
    pending: Vec<InputMark>,
}

struct InputMark {
    source: &'static str,
    code: String,
    received_us: u64,
    /// Kernel evdev time on CLOCK_MONOTONIC, for gamepad buttons only.
    event_us: Option<u64>,
}

impl InputMark {
    fn now(source: &'static str, code: String, event_us: Option<u64>) -> Option<Self> {
        match monotonic_micros() {
            Ok(received_us) => Some(Self {
                source,
                code,
                received_us,
                event_us,
            }),
            Err(error) => {
                eprintln!("mygs-testgame input clock: {error}");
                None
            }
        }
    }
}

/// Gamepad and joystick button codes from linux/input-event-codes.h; mice and keyboards
/// arrive through the window instead.
fn is_pad_button(code: u16) -> bool {
    matches!(code, 0x120..=0x13f | 0x220..=0x223 | 0x2c0..=0x2e7)
}

struct PadPress {
    code: u16,
    event_us: u64,
}

/// Reads button presses from every readable evdev node, rescanning each second for
/// pads that appear later (a streaming receiver's virtual pad, for example).
fn watch_pads(proxy: EventLoopProxy<PadPress>) {
    const EVIOCSCLOCKID: libc::c_ulong = 0x4004_45a0; // _IOW('E', 0xa0, int)
    let mut open: Vec<(std::ffi::OsString, File)> = Vec::new();
    let mut scanned: Option<Instant> = None;
    loop {
        if scanned.is_none_or(|at| at.elapsed() >= Duration::from_secs(1)) {
            scanned = Some(Instant::now());
            for entry in std::fs::read_dir("/dev/input")
                .into_iter()
                .flatten()
                .flatten()
            {
                let name = entry.file_name();
                if !name.to_string_lossy().starts_with("event")
                    || open.iter().any(|(known, _)| *known == name)
                {
                    continue;
                }
                let Ok(file) = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NONBLOCK)
                    .open(entry.path())
                else {
                    continue;
                };
                let clock: libc::c_int = libc::CLOCK_MONOTONIC;
                // Without it evdev stamps events with CLOCK_REALTIME.
                if unsafe { libc::ioctl(file.as_raw_fd(), EVIOCSCLOCKID as _, &clock) } != 0 {
                    continue;
                }
                open.push((name, file));
            }
        }
        let mut fds: Vec<libc::pollfd> = open
            .iter()
            .map(|(_, file)| libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            })
            .collect();
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, 1000) } <= 0 {
            continue;
        }
        let mut gone = Vec::new();
        for (index, ready) in fds.iter().enumerate() {
            if ready.revents == 0 {
                continue;
            }
            let mut events = [unsafe { std::mem::zeroed::<libc::input_event>() }; 32];
            loop {
                let size = unsafe {
                    libc::read(
                        ready.fd,
                        events.as_mut_ptr().cast(),
                        std::mem::size_of_val(&events),
                    )
                };
                if size <= 0 {
                    if size == 0 || io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock {
                        gone.push(index);
                    }
                    break;
                }
                let count = size as usize / std::mem::size_of::<libc::input_event>();
                for event in &events[..count] {
                    if event.type_ == 1 // EV_KEY
                        && event.value == 1
                        && is_pad_button(event.code)
                    {
                        let event_us =
                            event.time.tv_sec as u64 * 1_000_000 + event.time.tv_usec as u64;
                        if proxy
                            .send_event(PadPress {
                                code: event.code,
                                event_us,
                            })
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            }
        }
        for index in gone.into_iter().rev() {
            open.swap_remove(index);
        }
    }
}

impl App {
    fn draw(&mut self, event_loop: &ActiveEventLoop) -> Result<()> {
        let old_fps = self.settings.fps;
        let renderer = self.renderer.as_mut().unwrap();
        let render_size = PhysicalSize::new(renderer.config.width, renderer.config.height);
        match Control::poll(&self.control.socket, &mut self.settings, render_size)? {
            ControlAction::Continue => {}
            ControlAction::Quit => {
                event_loop.exit();
                return Ok(());
            }
            ControlAction::Resize(size) if self.settings.fullscreen => {
                // A game picking its own back buffer size: the swapchain changes, the window stays.
                renderer.resize(size);
            }
            ControlAction::Resize(size) => {
                if let Some(size) = renderer.window.request_inner_size(size) {
                    renderer.resize(size);
                }
            }
        }
        let now = Instant::now();
        let elapsed = now.duration_since(self.previous);
        self.previous = now;
        self.scene_time += elapsed.as_secs_f32() * [0.0, 1.0, 3.0][self.settings.motion as usize];
        let period = Duration::from_secs_f64(1.0 / self.settings.fps);
        if old_fps == self.settings.fps {
            let missed = (now.duration_since(self.next).as_nanos() / period.as_nanos()) as u64;
            self.dropped += missed;
            self.next += period.mul_f64((missed + 1) as f64);
        } else {
            self.next = now + period;
        }
        if renderer.window.inner_size().width != 0 && renderer.window.inner_size().height != 0 {
            match renderer.surface.get_current_texture() {
                Ok(output) => {
                    renderer.window.pre_present_notify();
                    let flash = !self.pending.is_empty();
                    let present_us = renderer.present(
                        output,
                        &self.settings,
                        self.scene_time,
                        self.frame,
                        flash,
                    )?;
                    if self.settings.latency {
                        for input in self.pending.drain(..) {
                            let event = input
                                .event_us
                                .map_or(String::new(), |us| format!(" event_us={us}"));
                            println!(
                                "input source={} code={} received_us={}{event} frame={}",
                                input.source, input.code, input.received_us, self.frame
                            );
                        }
                        println!(
                            "frame={} present_us={present_us} flash={}",
                            self.frame,
                            u8::from(flash)
                        );
                    }
                    self.frame = self.frame.wrapping_add(1);
                    self.presents += 1;
                    let presented = Instant::now();
                    if let Some(previous) = self.last_present.replace(presented) {
                        self.intervals.push(presented.duration_since(previous));
                    }
                }
                Err(wgpu::SurfaceError::Lost | wgpu::SurfaceError::Outdated) => {
                    self.dropped += 1;
                    renderer.resize(renderer.window.inner_size());
                }
                Err(wgpu::SurfaceError::Timeout) => self.dropped += 1,
                Err(error) => return Err(error.into()),
            }
        }
        let window = now.duration_since(self.sample);
        if window >= Duration::from_secs(1) {
            self.intervals.sort_unstable();
            let count = self.intervals.len();
            let percentile = |p: usize| {
                self.intervals
                    .get((count * p).div_ceil(100).saturating_sub(1))
                    .map_or(0., |duration| duration.as_secs_f64() * 1000.)
            };
            println!(
                "surface={}x{} fps={:.2} frame_ms_p50={:.3} frame_ms_p99={:.3} dropped_presents={}",
                self.renderer.as_ref().map_or(0, |r| r.config.width),
                self.renderer.as_ref().map_or(0, |r| r.config.height),
                self.presents as f64 / window.as_secs_f64(),
                percentile(50),
                percentile(99),
                self.dropped
            );
            self.sample = now;
            self.intervals.clear();
            self.presents = 0;
            self.dropped = 0;
        }
        Ok(())
    }
}

impl ApplicationHandler<PadPress> for App {
    fn user_event(&mut self, _: &ActiveEventLoop, press: PadPress) {
        if let Some(mark) = InputMark::now("pad", press.code.to_string(), Some(press.event_us)) {
            self.pending.push(mark);
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.renderer.is_some() {
            return;
        }
        let attrs = Window::default_attributes()
            .with_title("MyGS Test Scene")
            .with_inner_size(self.settings.size)
            .with_fullscreen(
                self.settings
                    .fullscreen
                    .then_some(Fullscreen::Borderless(None)),
            );
        match event_loop
            .create_window(attrs)
            .map_err(Box::<dyn Error>::from)
            .and_then(|window| pollster::block_on(Renderer::new(Arc::new(window))))
        {
            Ok(renderer) => {
                self.renderer = Some(renderer);
                let now = Instant::now();
                self.start = now;
                self.next = now;
                self.previous = now;
                self.sample = now;
            }
            Err(error) => {
                self.error = Some(error);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::KeyboardInput { event, .. }
                if self.settings.latency && event.state.is_pressed() && !event.repeat =>
            {
                let code = format!("{:?}", event.physical_key);
                self.pending.extend(InputMark::now("key", code, None));
            }
            WindowEvent::MouseInput { state, button, .. }
                if self.settings.latency && state.is_pressed() =>
            {
                self.pending
                    .extend(InputMark::now("mouse", format!("{button:?}"), None));
            }
            WindowEvent::Resized(size) => {
                if let Some(renderer) = &mut self.renderer {
                    renderer.resize(size);
                }
            }
            WindowEvent::RedrawRequested if Instant::now() >= self.next => {
                if let Err(error) = self.draw(event_loop) {
                    self.error = Some(error);
                    event_loop.exit();
                }
            }
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let now = Instant::now();
        let deadline = (self.settings.seconds != 0)
            .then(|| {
                self.start
                    .checked_add(Duration::from_secs(self.settings.seconds))
            })
            .flatten();
        if deadline.is_some_and(|end| now >= end) {
            event_loop.exit();
        } else if let Some(renderer) = &self.renderer {
            if now >= self.next {
                renderer.window.request_redraw();
                event_loop
                    .set_control_flow(deadline.map_or(ControlFlow::Wait, ControlFlow::WaitUntil));
            } else {
                event_loop.set_control_flow(ControlFlow::WaitUntil(
                    deadline.map_or(self.next, |end| end.min(self.next)),
                ));
            }
        }
    }
}

fn main() -> Result<()> {
    let Some(settings) = Settings::parse()? else {
        return Ok(());
    };
    let now = Instant::now();
    let mut app = App {
        settings,
        control: Control::open()?,
        renderer: None,
        error: None,
        start: now,
        next: now,
        previous: now,
        last_present: None,
        sample: now,
        intervals: Vec::new(),
        presents: 0,
        dropped: 0,
        frame: 0,
        scene_time: 0.0,
        pending: Vec::new(),
    };
    let mut events = EventLoop::<PadPress>::with_user_event();
    // MyGS launches inside Gamescope's nested Xwayland on DISPLAY. Select it
    // even if the host's outer WAYLAND_DISPLAY is also in the environment.
    if std::env::var_os("DISPLAY").is_some_and(|display| !display.is_empty()) {
        events.with_x11();
    }
    let events = events.build()?;
    if app.settings.latency {
        let proxy = events.create_proxy();
        std::thread::spawn(move || watch_pads(proxy));
    }
    events.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}
