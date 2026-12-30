//! The menu bar icon, and starting the panel. This process also runs the audio session.
use crate::demo;
use crate::host::{Host, Notice};
use crate::logo;
use crate::panel::WIDTH;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::{Duration, Instant};
use tray_icon::menu::{Menu, MenuEvent, MenuItem};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use winit::application::ApplicationHandler;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, EventLoop, EventLoopProxy};
use winit::window::WindowId;

enum Event {
    Icon(TrayIconEvent),
    Menu(MenuEvent),
    Notice(Notice),
    Open,
    PanelClosed,
}

/// Messages waiting for a panel. Far more than a working one ever leaves.
const BACKLOG: usize = 256;
/// The session may be stuck in a permission prompt; the system cleans up after the process.
const SHUTDOWN: Duration = Duration::from_millis(1500);

struct Tray {
    proxy: EventLoopProxy<Event>,
    icon: Option<TrayIcon>,
    switch: MenuItem,
    host: Host,
    closed: Receiver<()>,
    /// With `--demo`, the pretend Mac.
    demo: Option<demo::Shared>,
    panel_open: bool,
    closed_at: Option<Instant>,
}

/// `start` gets the function that reaches this process's menu bar icon.
pub fn run(
    demo: Option<demo::Shared>,
    start: impl FnOnce(Box<dyn Fn(Notice) + Send>) -> (Host, Receiver<()>),
) {
    let mut builder = EventLoop::<Event>::with_user_event();
    #[cfg(target_os = "macos")]
    {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
    }
    let event_loop = builder.build().expect("event loop");
    let (icons, menus) = (event_loop.create_proxy(), event_loop.create_proxy());
    TrayIconEvent::set_event_handler(Some(move |e| drop(icons.send_event(Event::Icon(e)))));
    MenuEvent::set_event_handler(Some(std::sync::Arc::new(move |e| {
        drop(menus.send_event(Event::Menu(e)))
    })));
    let proxy = event_loop.create_proxy();
    let notices = event_loop.create_proxy();
    let (host, closed) = start(Box::new(move |n| {
        drop(notices.send_event(Event::Notice(n)))
    }));
    let mut tray = Tray {
        proxy,
        icon: None,
        switch: MenuItem::with_id("switch", "Turn Off", true, None),
        host,
        closed,
        demo,
        panel_open: false,
        closed_at: None,
    };
    event_loop.run_app(&mut tray).expect("event loop");
}

/// In points, from the top left of the main screen.
#[derive(Clone, Copy)]
struct Area {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

const MARGIN: f64 = 8.0;

/// Left, top and greatest height of a panel under `icon` that stays on `screen`.
fn place(icon: Area, screen: Area) -> [f64; 3] {
    let width = f64::from(WIDTH);
    let left = ((icon.left + icon.right - width) / 2.0)
        .min(screen.right - width - MARGIN)
        .max(screen.left + MARGIN);
    let top = icon.bottom.max(screen.top) + 4.0;
    [left, top, (screen.bottom - top - MARGIN).max(200.0)]
}

/// The icon, and the usable part of the screen it is on.
#[cfg(target_os = "macos")]
fn spot(_: &ActiveEventLoop, icon: Option<&TrayIcon>) -> Option<(Area, Area)> {
    let mtm = objc2::MainThreadMarker::new()?;
    let window = icon?.ns_status_item()?.button(mtm)?.window()?;
    // macOS measures upwards from the bottom of the main screen, which is always the first.
    let height = objc2_app_kit::NSScreen::screens(mtm)
        .firstObject()?
        .frame()
        .size
        .height;
    let area = |r: objc2_foundation::NSRect| Area {
        left: r.origin.x,
        top: height - r.origin.y - r.size.height,
        right: r.origin.x + r.size.width,
        bottom: height - r.origin.y,
    };
    Some((area(window.frame()), area(window.screen()?.visibleFrame())))
}

#[cfg(not(target_os = "macos"))]
fn spot(event_loop: &ActiveEventLoop, icon: Option<&TrayIcon>) -> Option<(Area, Area)> {
    let r = icon?.rect()?;
    let area = |x: f64, y: f64, w: u32, h: u32, scale: f64| Area {
        left: x / scale,
        top: y / scale,
        right: (x + f64::from(w)) / scale,
        bottom: (y + f64::from(h)) / scale,
    };
    event_loop.available_monitors().find_map(|m| {
        let (p, s, scale) = (m.position(), m.size(), m.scale_factor());
        let screen = area(p.x.into(), p.y.into(), s.width, s.height, scale);
        let icon = area(
            r.position.x,
            r.position.y,
            r.size.width,
            r.size.height,
            scale,
        );
        let inside = (screen.left..screen.right).contains(&icon.left)
            && (screen.top..screen.bottom).contains(&icon.top);
        inside.then_some((icon, screen))
    })
}

impl Tray {
    fn open_panel(&mut self, spot: Option<(Area, Area)>) {
        // Clicking the icon takes the focus from an open panel, which closes it. Without this
        // pause the same click would open it again.
        let just_closed = self
            .closed_at
            .is_some_and(|t| t.elapsed() < Duration::from_millis(400));
        if self.panel_open || just_closed {
            return;
        }
        let mut command = Command::new(std::env::current_exe().expect("own path"));
        command
            .arg("panel")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        if let Some((icon, screen)) = spot {
            command.args(place(icon, screen).map(|v| v.round().to_string()));
        }
        if self.demo.is_some() {
            command.arg("--demo");
        }
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(e) => return eprintln!("could not open the panel: {e}"),
        };
        self.panel_open = true;
        let mut input = child.stdin.take().expect("piped");
        let output = child.stdout.take().expect("piped");
        let (sender, lines) = sync_channel::<String>(BACKLOG);
        std::thread::spawn(move || {
            for line in lines {
                if writeln!(input, "{line}").is_err() {
                    break;
                }
            }
        });
        self.host.connect(sender);
        let (proxy, host, demo) = (self.proxy.clone(), self.host.clone(), self.demo.clone());
        std::thread::spawn(move || {
            for line in BufReader::new(output).lines().map_while(Result::ok) {
                match &demo {
                    Some(world) if line.starts_with("demo ") => change(world, &line),
                    _ => host.hear(&line),
                }
            }
            host.disconnect();
            let _ = child.wait();
            let _ = proxy.send_event(Event::PanelClosed);
        });
    }
}

fn change(world: &demo::Shared, line: &str) {
    let mut w = world.lock().expect("not poisoned");
    if line == "demo output" {
        w.output = match w.output {
            "Headphones" => "MacBook Pro Speakers",
            _ => "Headphones",
        };
    } else {
        w.playing = !w.playing;
    }
}

impl ApplicationHandler<Event> for Tray {
    fn new_events(&mut self, _: &ActiveEventLoop, cause: StartCause) {
        if cause == StartCause::Init {
            let menu = Menu::new();
            let item = |id: &str, text| MenuItem::with_id(id, text, true, None);
            let (open, quit) = (item("open", "Open Ngboom"), item("quit", "Quit Ngboom"));
            menu.append_items(&[&open, &self.switch, &quit])
                .expect("menu");
            let icon = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_menu_on_left_click(false)
                .with_icon_templated(glyph(false))
                .with_tooltip("Ngboom")
                .build();
            self.icon = Some(icon.expect("menu bar icon"));
            if !self.host.welcomed() {
                // The icon takes a moment to get its place, which the panel opens under.
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(700));
                    let _ = proxy.send_event(Event::Open);
                });
            }
        }
    }

    /// Also called when the user logs out. The session must be closed before the process ends.
    fn exiting(&mut self, _: &ActiveEventLoop) {
        self.host.stop();
        let _ = self.closed.recv_timeout(SHUTDOWN);
    }

    fn resumed(&mut self, _: &ActiveEventLoop) {}
    fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: Event) {
        let icon = self.icon.as_ref();
        match event {
            Event::Icon(TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            }) => self.open_panel(spot(event_loop, icon)),
            Event::Open => self.open_panel(spot(event_loop, icon)),
            Event::Menu(e) if e.id.0 == "open" => self.open_panel(spot(event_loop, icon)),
            Event::Menu(e) if e.id.0 == "switch" => self.host.toggle(),
            Event::Menu(e) if e.id.0 == "quit" => event_loop.exit(),
            Event::Notice(Notice::Quit) => event_loop.exit(),
            Event::Notice(Notice::Look { on, active }) => {
                self.switch
                    .set_text(if on { "Turn Off" } else { "Turn On" });
                if let Some(icon) = icon {
                    let _ = icon.set_icon_templated(Some(glyph(active)));
                }
            }
            Event::PanelClosed => {
                self.panel_open = false;
                self.closed_at = Some(Instant::now());
            }
            _ => {}
        }
    }
}

/// The menu bar icon, 18 pt at 2x.
fn glyph(on: bool) -> Icon {
    const SIZE: usize = 36;
    const SAMPLES: usize = 4;
    let scale = logo::SIZE / SIZE as f32;
    let inside = |x: f32, y: f32| logo::covers(x * scale, y * scale, on);
    let mut rgba = Vec::with_capacity(SIZE * SIZE * 4);
    for y in 0..SIZE {
        for x in 0..SIZE {
            let sample = |i: usize| (i as f32 + 0.5) / SAMPLES as f32;
            let hits = (0..SAMPLES * SAMPLES)
                .filter(|i| {
                    inside(
                        x as f32 + sample(i % SAMPLES),
                        y as f32 + sample(i / SAMPLES),
                    )
                })
                .count();
            rgba.extend([0, 0, 0, (hits * 255 / (SAMPLES * SAMPLES)) as u8]);
        }
    }
    Icon::from_rgba(rgba, SIZE as u32, SIZE as u32).expect("valid icon")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_panel_stays_on_the_icons_screen() {
        let area = |left, top, right, bottom| Area {
            left,
            top,
            right,
            bottom,
        };
        let screen = area(0.0, 33.0, 1728.0, 1040.0);
        let middle = place(area(900.0, 0.0, 930.0, 33.0), screen);
        assert_eq!(middle, [755.0, 37.0, 995.0]);
        let right = place(area(1690.0, 0.0, 1720.0, 33.0), screen);
        assert_eq!(right[0], 1400.0);
        // A second screen to the left of the main one.
        let second = area(-1920.0, 25.0, 0.0, 1080.0);
        assert_eq!(place(area(-1910.0, 0.0, -1880.0, 25.0), second)[0], -1912.0);
        assert_eq!(place(area(-40.0, 0.0, -10.0, 25.0), second)[0], -328.0);
    }
}
