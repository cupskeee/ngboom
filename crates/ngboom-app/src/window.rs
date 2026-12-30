//! The panel's process: a window that shows what the menu bar process says and sends back what
//! the user changes.
use crate::model::Model;
use crate::panel::{Ask, Panel, UNLIMITED, WIDTH};
use crate::theme;
use eframe::egui::{
    self, Color32, Context, Key, ThemePreference, Ui, ViewportBuilder, ViewportCommand, vec2,
};
use std::io::{Write, stdin, stdout};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, TryRecvError, channel};

const PRIVACY_SETTINGS: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

/// The panel's end of the pipes.
struct Link {
    lines: Receiver<String>,
    revision: String,
    /// The settings as the other side last sent or received them.
    known: String,
}

impl Link {
    /// Applies everything that has arrived. False once the other side is gone.
    fn receive(&mut self, panel: &mut Panel) -> bool {
        loop {
            match self.lines.try_recv() {
                Ok(line) => self.read(panel, &line),
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => return false,
            }
        }
    }

    fn read(&mut self, panel: &mut Panel, line: &str) {
        match line.strip_prefix("state ").and_then(|l| l.split_once(' ')) {
            Some((revision, model)) => {
                self.revision = revision.into();
                panel.model = Model::parse_line(model);
                self.known = panel.model.to_line();
            }
            None => panel.live.read(line),
        }
    }

    /// The message for the user's changes since the last call, if there are any.
    fn change(&mut self, panel: &Panel) -> Option<String> {
        let line = panel.model.to_line();
        if line == self.known {
            return None;
        }
        self.known.clone_from(&line);
        Some(format!("set {} {line}", self.revision))
    }
}

struct App {
    panel: Panel,
    /// `None` for a fixed state.
    link: Option<Link>,
    height: f32,
    /// Room below the menu bar; a taller panel scrolls.
    max_height: f32,
    seen_focus: bool,
    #[cfg(feature = "shots")]
    shot: Option<(std::path::PathBuf, u32)>,
}

fn send(line: &str) -> bool {
    writeln!(stdout(), "{line}").is_ok()
}

fn copy(text: &str) {
    let child = Command::new("/usr/bin/pbcopy")
        .stdin(Stdio::piped())
        .spawn();
    if let Ok(mut child) = child {
        if let Some(mut input) = child.stdin.take() {
            let _ = input.write_all(text.as_bytes());
        }
        let _ = child.wait();
    }
}

impl App {
    fn answer(&self, ask: Ask, ctx: &Context) -> bool {
        match ask {
            Ask::Quit => send("quit"),
            Ask::Retry => send("retry"),
            Ask::DemoOutput => send("demo output"),
            Ask::DemoSound => send("demo sound"),
            Ask::PrivacySettings => {
                let _ = Command::new("/usr/bin/open").arg(PRIVACY_SETTINGS).status();
                ctx.send_viewport_cmd(ViewportCommand::Close);
                true
            }
            Ask::CopyDetails => {
                let live = &self.panel.live;
                let version = env!("CARGO_PKG_VERSION");
                copy(&format!(
                    "Ngboom {version}\nOutput: {}\nProblem: {}",
                    live.output, live.detail
                ));
                true
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        Color32::TRANSPARENT.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let mut connected = true;
        if let Some(link) = &mut self.link {
            connected = link.receive(&mut self.panel);
        }
        let height = self.panel.show(ui, self.max_height).ceil();
        if height != self.height {
            self.height = height;
            ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(WIDTH, height)));
        }
        if let Some(line) = self.link.as_mut().and_then(|l| l.change(&self.panel)) {
            connected &= send(&line);
        }
        for ask in std::mem::take(&mut self.panel.asks) {
            connected &= self.answer(ask, &ctx);
        }
        let focused = ctx.input(|i| i.viewport().focused) == Some(true);
        self.seen_focus |= focused;
        let left = self.seen_focus && !focused && self.link.is_some();
        if left || !connected || ctx.input(|i| i.key_pressed(Key::Escape)) {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        #[cfg(feature = "shots")]
        if let Some((path, frame)) = &mut self.shot {
            *frame += 1;
            if *frame == 12 {
                let path = path.clone();
                ctx.request_screenshot(move |image| {
                    shots::save(&path, &image);
                    std::process::exit(0);
                });
            }
            ctx.request_repaint();
        }
    }
}

/// `X Y HEIGHT`: where the panel goes, and how tall it may get.
pub fn run(args: &[String]) -> Result<(), String> {
    let place: Vec<f32> = args.iter().map_while(|a| a.parse().ok()).collect();
    let mut panel = Panel {
        demo: args.iter().any(|a| a == "--demo"),
        ..Panel::default()
    };
    let (sender, lines) = channel();
    let mut link = Some(Link {
        lines,
        revision: String::new(),
        known: String::new(),
    });
    #[cfg(feature = "shots")]
    let shot = shots::requested(args, &mut panel);
    #[cfg(feature = "shots")]
    if shot.is_some() {
        link = None;
    }
    if let Some(link) = &mut link {
        // The other side starts with the settings and the status, so the first picture is right.
        for line in stdin().lines().take(3) {
            link.read(&mut panel, &line.map_err(|e| e.to_string())?);
        }
        if link.revision.is_empty() {
            return Err("the panel is opened by the menu bar icon".into());
        }
    }
    let active = link.is_some();

    let mut viewport = ViewportBuilder::default()
        .with_title("Ngboom")
        .with_inner_size([WIDTH, 290.0])
        .with_decorations(false)
        .with_transparent(true)
        .with_resizable(false)
        .with_always_on_top()
        .with_active(active);
    if let [x, y, ..] = place[..] {
        viewport = viewport.with_position([x, y]);
    }
    let options = eframe::NativeOptions {
        viewport,
        renderer: eframe::Renderer::Glow,
        event_loop_builder: Some(Box::new(move |builder| {
            use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
            builder.with_activation_policy(ActivationPolicy::Accessory);
            builder.with_activate_ignoring_other_apps(active);
        })),
        ..Default::default()
    };
    let app = App {
        panel,
        link,
        height: 0.0,
        max_height: place.get(2).copied().unwrap_or(UNLIMITED),
        seen_focus: false,
        #[cfg(feature = "shots")]
        shot,
    };
    #[cfg(feature = "shots")]
    let theme = shots::theme(args);
    #[cfg(not(feature = "shots"))]
    let theme = ThemePreference::System;
    eframe::run_native(
        "ngboom",
        options,
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(theme::fonts());
            cc.egui_ctx.set_theme(theme);
            if active {
                let ctx = cc.egui_ctx.clone();
                std::thread::spawn(move || {
                    for line in stdin().lines().map_while(Result::ok) {
                        if sender.send(line).is_err() {
                            break;
                        }
                        ctx.request_repaint();
                    }
                    drop(sender);
                    ctx.request_repaint();
                });
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|e| e.to_string())
}

/// `--show STATE [--theme light|dark] --shot FILE.png` draws one state without a session and
/// without taking the focus.
#[cfg(feature = "shots")]
mod shots {
    use super::*;
    use crate::live::Status;
    use std::path::{Path, PathBuf};

    fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
        let at = args.iter().position(|a| a == name)?;
        args.get(at + 1).map(String::as_str)
    }

    pub fn theme(args: &[String]) -> ThemePreference {
        match option(args, "--theme") {
            Some("light") => ThemePreference::Light,
            Some("dark") => ThemePreference::Dark,
            _ => ThemePreference::System,
        }
    }

    pub fn requested(args: &[String], panel: &mut Panel) -> Option<(PathBuf, u32)> {
        let path = option(args, "--shot")?;
        let m = &mut panel.model;
        (m.welcomed, m.boost_db) = (true, 6.0);
        m.choose(ngboom_core::presets::find("bass").expect("built in"));
        panel.live.status = Status::On;
        panel.live.output = "MacBook Pro Speakers".into();
        match option(args, "--show").unwrap_or_default() {
            "welcome" => m.welcomed = false,
            "off" => m.on = false,
            "waiting" => panel.live.status = Status::Waiting,
            "blocked" => panel.live.status = Status::Blocked,
            "refused" => panel.live.status = Status::Refused,
            "failed" => panel.live.status = Status::Failed,
            "loud" => m.boost_db = 12.0,
            "presets" => panel.presets_open = true,
            "equalizer" => panel.equalizer_open = true,
            "output" => {
                m.boost_db = 9.0;
                m.output_changed();
                panel.live.output = "Headphones".into();
            }
            "settings" => {
                panel.page = crate::panel::Page::Settings;
                panel.advanced_open = true;
            }
            _ => {}
        }
        if panel.live.status == Status::On {
            panel.live.levels = Some(crate::demo::levels(1.0, &panel.model.settings()));
        }
        Some((path.into(), 0))
    }

    pub fn save(path: &Path, image: &egui::ColorImage) {
        let file = std::fs::File::create(path).expect("create the picture");
        let [width, height] = image.resolution().map(|n| n as u32);
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Rgba);
        let pixels = image.pixels().iter();
        let bytes: Vec<u8> = pixels.flat_map(|p| p.to_srgba_unmultiplied()).collect();
        let mut writer = encoder.write_header().expect("write the picture");
        writer.write_image_data(&bytes).expect("write the picture");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_changes_are_sent() {
        let (sender, lines) = channel();
        let mut link = Link {
            lines,
            revision: String::new(),
            known: String::new(),
        };
        let mut panel = Panel::default();
        let model = Model {
            boost_db: 3.0,
            ..Model::default()
        };
        sender.send(format!("state 7 {}", model.to_line())).unwrap();
        sender.send("status on\tHeadphones\t".into()).unwrap();
        assert!(link.receive(&mut panel));
        assert_eq!(panel.model.boost_db, 3.0);
        assert_eq!(panel.live.output, "Headphones");
        assert_eq!(link.change(&panel), None);

        panel.model.boost_db = 4.0;
        let line = link.change(&panel).unwrap();
        assert_eq!(line, format!("set 7 {}", panel.model.to_line()));
        assert_eq!(link.change(&panel), None);
        drop(sender);
        assert!(!link.receive(&mut panel), "closes with the menu bar icon");
    }
}
