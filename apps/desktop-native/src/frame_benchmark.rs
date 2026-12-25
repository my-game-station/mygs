//! Windowless release benchmark. Time the app and iced through command
//! submission to a texture of the window's size. Wait for the GPU outside the timing
//! so each new frame starts with an empty queue.
use crate::app::{App, Message, Section};
use crate::input::InputMode;
use crate::{
    tokens,
    views::{downloads, game, library, settings},
};
use iced::advanced::renderer::Headless;
use iced::advanced::{Layout, Renderer as _, Shell, layout, widget::Tree};
use iced::{Color, Event, Point, Rectangle, Renderer, Size, mouse, wgpu};
use serde_json::json;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

#[path = "frame_benchmark/artwork.rs"]
mod artwork;

/// `FRAME_SIZE=3840x2160` draws another one.
static SIZE: LazyLock<Size> = LazyLock::new(|| {
    let size = std::env::var("FRAME_SIZE").unwrap_or_else(|_| "1280x820".into());
    let (w, h) = size
        .split_once('x')
        .expect("FRAME_SIZE is <width>x<height>");
    Size::new(w.parse().unwrap(), h.parse().unwrap())
});
const SCENARIOS: &[&str] = &[
    "grid-scroll",
    "grid-focus",
    "settings-open",
    "settings-back",
    "settings-category",
    "list-focus",
    "cover-flight",
    "cover-return",
    "page-switch",
    "game-panel",
    "game-panel-close",
    "variants",
    "dialog",
    "dialog-close",
    "notifications",
    "notifications-close",
    "queue-reorder",
    "queue-pad",
    "control",
    "banner",
    "loading",
    "launch",
    "idle-glow",
];

fn pad(key: &'static str) -> Message {
    Message::Pad(key, "xbox")
}

fn setting(key: &str) -> Message {
    Message::Settings(settings::Msg::Press(key.into()))
}

fn press_game(key: &str) -> Message {
    Message::Game(game::Msg::Press(key.into()))
}

fn prepare(app: &mut App, name: &str) {
    if name == "variants" {
        let original = app.library.games[0].key();
        let mut copy = app.library.games[0].clone();
        copy.host_id = "bench-peer".into();
        app.library.games.push(copy);
        drop(app.update(Message::Library(library::Msg::Open(original))));
    }
    if matches!(
        name,
        "cover-return" | "game-panel" | "game-panel-close" | "launch"
    ) {
        drop(app.update(pad("confirm")));
    }
    if name == "game-panel-close" {
        drop(app.update(pad("menu")));
    }
    if name.starts_with("settings-") || matches!(name, "list-focus" | "control") {
        drop(app.update(Message::Open(Section::Settings)));
        if name != "settings-open" {
            drop(app.update(setting("settings:cat:Appearance")));
        }
    }
    if name == "dialog-close" {
        drop(app.update(pad("app-menu")));
    }
    if name == "notifications-close" {
        drop(app.update(pad("notifications")));
    }
    if matches!(name, "queue-reorder" | "queue-pad") {
        drop(app.update(Message::Open(Section::Downloads)));
        let rows = ["a", "b", "c"].into_iter().enumerate().map(|(i,id)| {
            json!({"id":id,"title":id,"order":i,"kind":"download","phase":{"state":"queued"}})
        }).collect::<Vec<_>>();
        drop(app.update(Message::Downloads(downloads::Msg::Reply(
            crate::state::downloads::Then::Listed("local".into()),
            Ok(json!({"jobs":rows})),
        ))));
        if name == "queue-reorder" {
            drop(app.update(Message::Downloads(downloads::Msg::Drag("a".into()))));
        } else {
            app.focus.focus("job:local:a:pause");
        }
    }
}

fn action(app: &mut App, name: &str, at: Instant) -> Option<Message> {
    Some(match name {
        "grid-focus" => pad("right"),
        "settings-open" => setting("settings:cat:Appearance"),
        "settings-category" => setting("settings:cat:Picture"),
        "list-focus" => pad("down"),
        "settings-back"
        | "cover-return"
        | "game-panel-close"
        | "notifications-close"
        | "dialog-close" => pad("back"),
        "cover-flight" => pad("confirm"),
        "game-panel" => pad("menu"),
        "variants" => press_game("game:variants"),
        "page-switch" => pad("next-section"),
        "dialog" => pad("app-menu"),
        "notifications" => pad("notifications"),
        "queue-reorder" => Message::Downloads(downloads::Msg::Over("c".into())),
        "queue-pad" => pad("next-settings"),
        "control" => setting("settings:row:appearance.sounds"),
        "banner" => {
            app.motion_input = Some(at);
            app.notify("Fixture", crate::state::banners::Severity::Info, None);
            Message::Tick(at)
        }
        "loading" => {
            app.motion_input = Some(at);
            app.refreshing = true;
            Message::Tick(at)
        }
        "launch" => {
            let key = app.route.selected.as_deref()?;
            app.game.launch = Some(crate::state::launch::start_launch(key, None));
            app.motion_input = Some(at);
            Message::Tick(at)
        }
        _ => return None,
    })
}

fn fixture() -> App {
    let mut app = App::default();
    crate::shell::ground::prepare();
    app.window_size = *SIZE;
    drop(app.update(Message::Bootstrapped(Ok(json!({
        "settings": {"view": "grid", "reducedMotion": false}, "localAvailable": true
    })))));
    let games: Vec<_> = (0..30)
        .map(|i| {
            json!({"id":format!("{i:064x}"), "source":"local",
            "title":format!("Fixture game {i:02}"), "installed":true})
        })
        .collect();
    drop(app.update(Message::Library(library::Msg::Read(
        "local".into(),
        Ok(json!({"online":true,"games":games})),
    ))));
    let picture = json!({"dataUrl":"data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNQcJ7wHwADbQHziLXSBAAAAABJRU5ErkJggg=="});
    if let Some(game) = app.library.games.first() {
        drop(app.update(Message::Library(library::Msg::Cover(
            game.key(),
            Ok(picture),
        ))));
    }
    drop(app.update(Message::Input(InputMode::Controller)));
    library::restore_focus(&mut app);
    app
}

struct Stage {
    renderer: Renderer,
    tree: Tree,
    target: Option<(wgpu::Device, wgpu::TextureView)>,
}

impl Stage {
    fn frame(
        &mut self,
        app: &mut App,
        now: Instant,
        action: Option<Message>,
        wheel: f32,
    ) -> iced::window::RedrawRequest {
        if let Some(action) = action {
            drop(app.update_at(action, Some(now)));
        }
        if app.game.sliding || app.game.variants_motion.moving {
            drop(app.update_at(Message::Game(game::Msg::Frame(now)), None));
        }
        if app.downloads.reorder_motion.moving() {
            drop(app.update_at(Message::Downloads(downloads::Msg::MotionFrame(now)), None));
        }
        let rect = Rectangle::with_size(*SIZE);
        let limits = layout::Limits::new(Size::ZERO, *SIZE);
        let cursor = if wheel != 0. {
            mouse::Cursor::Available(Point::new(800., 580.))
        } else {
            mouse::Cursor::Unavailable
        };
        let mut messages = Vec::new();
        let redraw = {
            let mut view = app.view();
            self.tree.diff(&view);
            let widget = view.as_widget_mut();
            let mut node = widget.layout(&mut self.tree, &self.renderer, &limits);
            if wheel != 0. {
                let mut shell = Shell::new(&mut messages);
                widget.update(
                    &mut self.tree,
                    &Event::Mouse(mouse::Event::WheelScrolled {
                        delta: mouse::ScrollDelta::Pixels { x: 0., y: wheel },
                    }),
                    Layout::new(&node),
                    cursor,
                    &self.renderer,
                    &mut iced::advanced::clipboard::Null,
                    &mut shell,
                    &rect,
                );
            }
            let mut shell = Shell::new(&mut messages);
            widget.update(
                &mut self.tree,
                &Event::Window(iced::window::Event::RedrawRequested(now)),
                Layout::new(&node),
                cursor,
                &self.renderer,
                &mut iced::advanced::clipboard::Null,
                &mut shell,
                &rect,
            );
            shell.revalidate_layout(|| {
                node = widget.layout(&mut self.tree, &self.renderer, &limits);
            });
            self.renderer.reset(rect);
            widget.draw(
                &self.tree,
                &mut self.renderer,
                &app.theme(),
                &Default::default(),
                Layout::new(&node),
                cursor,
                &rect,
            );
            shell.redraw_request()
        };
        for message in messages {
            drop(app.update(message));
        }
        if let (Renderer::Primary(renderer), Some((_, target))) = (&mut self.renderer, &self.target)
        {
            renderer.present(
                Some(Color::BLACK),
                target.texture().format(),
                target,
                &iced::advanced::graphics::Viewport::with_physical_size(
                    Size::new(SIZE.width as u32, SIZE.height as u32),
                    1.,
                ),
            );
        }
        redraw
    }

    fn wait(&self) {
        if let Some((device, _)) = &self.target {
            device
                .poll(wgpu::PollType::wait_indefinitely())
                .expect("complete frame");
        }
    }
}

fn renderer(backend: &str) -> (Renderer, Option<(wgpu::Device, wgpu::TextureView)>) {
    if backend == "tiny-skia" {
        let renderer = iced::futures::executor::block_on(Renderer::new(
            tokens::FONT,
            iced::Pixels(tokens::TYPE_16),
            Some(backend),
        ))
        .expect("software renderer");
        return (renderer, None);
    }
    let backends = wgpu::Backends::PRIMARY;
    let instance = wgpu::Instance::new(&wgpu::InstanceDescriptor {
        backends,
        flags: wgpu::InstanceFlags::empty(),
        ..Default::default()
    });
    let adapter =
        iced::futures::executor::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
        }))
        .expect("headless hardware adapter");
    let info = adapter.get_info();
    assert_ne!(
        info.device_type,
        wgpu::DeviceType::Cpu,
        "benchmark needs a hardware adapter"
    );
    eprintln!(
        "Adapter: {} ({:?}, {:?})",
        info.name, info.backend, info.device_type
    );
    let (device, queue) =
        iced::futures::executor::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("MyGS benchmark device"),
            required_limits: wgpu::Limits {
                max_bind_groups: 2,
                ..wgpu::Limits::default()
            },
            ..Default::default()
        }))
        .expect("headless device");
    use iced::advanced::graphics;
    let format = if graphics::color::GAMMA_CORRECTION {
        wgpu::TextureFormat::Rgba8UnormSrgb
    } else {
        wgpu::TextureFormat::Rgba8Unorm
    };
    let engine = iced_wgpu::Engine::new(
        &adapter,
        device.clone(),
        queue,
        format,
        None,
        graphics::Shell::headless(),
    );
    let renderer = Renderer::Primary(iced_wgpu::Renderer::new(
        engine,
        tokens::FONT,
        iced::Pixels(tokens::TYPE_16),
    ));
    let target = device
        .create_texture(&wgpu::TextureDescriptor {
            label: Some("MyGS headless frame"),
            size: wgpu::Extent3d {
                width: SIZE.width as u32,
                height: SIZE.height as u32,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
        .create_view(&wgpu::TextureViewDescriptor::default());
    (renderer, Some((device, target)))
}

pub fn run() -> iced::Result {
    if cfg!(debug_assertions) {
        eprintln!("Build the frame benchmark in release mode.");
        std::process::exit(2);
    }
    for face in tokens::FONT_FILES {
        iced::advanced::graphics::text::font_system()
            .write()
            .unwrap()
            .load_font(std::borrow::Cow::Borrowed(face));
    }
    let backend = std::env::var("FRAME_RENDERER").unwrap_or_else(|_| "wgpu".into());
    let (renderer, target) = renderer(&backend);
    let mut stage = Stage {
        renderer,
        tree: Tree::empty(),
        target,
    };
    let cycles = std::env::var("FRAME_CYCLES")
        .ok()
        .map_or(10, |s| s.parse::<u32>().unwrap());
    assert!(cycles > 0, "at least one measured cycle is required");
    let guard = std::env::var_os("FRAME_GUARD").is_some();
    let selected = std::env::var("FRAME_SCENARIO").ok();
    let slow_frames = std::env::var_os("FRAME_SLOW_FRAMES").is_some();
    let mut failed = Vec::new();
    println!("scenario,hz,p50_ms,p95_ms,max_ms,frames");
    for hz in [60, 120] {
        let step = Duration::from_secs_f64(1. / f64::from(hz));
        for &name in SCENARIOS {
            if selected.as_deref().is_some_and(|selected| selected != name) {
                continue;
            }
            let mut samples = Vec::new();
            for cycle in 0..=cycles {
                let mut app = fixture();
                prepare(&mut app, name);
                let warm = Instant::now();
                let start = warm + Duration::from_secs(2);
                stage.tree = Tree::empty();
                stage.frame(&mut app, warm, None, 0.);
                stage.frame(&mut app, start - step, None, 0.);
                stage.wait();
                for index in 0..(hz / 3) {
                    let tick = start + step * index;
                    let action = (index == 0).then(|| action(&mut app, name, tick)).flatten();
                    let wheel = if name == "grid-scroll" {
                        -720. / hz as f32
                    } else {
                        0.
                    };
                    let before = Instant::now();
                    let redraw = stage.frame(&mut app, tick, action, wheel);
                    if cycle > 0 {
                        let ms = before.elapsed().as_secs_f64() * 1000.;
                        if slow_frames && ms > 8. {
                            eprintln!("{name} {hz} Hz cycle {cycle} frame {index} {ms:.3} ms");
                        }
                        samples.push(ms);
                    }
                    stage.wait();
                    if guard && name == "idle-glow" && index > 3 {
                        assert_eq!(
                            redraw,
                            iced::window::RedrawRequest::Wait,
                            "settled focus must not schedule redraws"
                        );
                    }
                    if index == 0 && name == "cover-flight" {
                        assert!(
                            app.route.selected.is_some(),
                            "cover flight must enter the game page"
                        );
                    }
                    if index == 0 && name == "page-switch" {
                        assert_ne!(
                            app.route.section,
                            Section::Library,
                            "page switch must change sections"
                        );
                    }
                }
            }
            samples.sort_unstable_by(f64::total_cmp);
            let percentile = |percent: usize| samples[(samples.len() * percent).div_ceil(100) - 1];
            println!(
                "{name},{hz},{:.3},{:.3},{:.3},{}",
                percentile(50),
                percentile(95),
                percentile(100),
                samples.len()
            );
            if guard
                && (percentile(95) > 0.8 * step.as_secs_f64() * 1000.
                    || percentile(100) > 1.25 * step.as_secs_f64() * 1000.)
            {
                failed.push((name, hz));
            }
        }
    }
    artwork::run(&mut stage, cycles, selected.as_deref(), guard, &mut failed);
    assert!(failed.is_empty(), "frame budget exceeded: {failed:?}");
    Ok(())
}
