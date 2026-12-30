//! The panel. Everything is rectangles, circles, lines and text, laid out top to bottom.
use crate::live::{Levels, Live, Status};
use crate::logo;
use crate::model::{BANDS, MAX_BAND_DB, Model, NORMAL_BOOST_DB};
use crate::theme::{self, Theme, bold, medium, semibold};
use eframe::egui::scroll_area::ScrollBarVisibility;
use eframe::egui::text::{LayoutJob, TextWrapping};
use eframe::egui::{
    self, Align2, Color32, CornerRadius, CursorIcon, EventFilter, FontId, Id, Key, Pos2, Rect,
    Response, Role, ScrollArea, Sense, Shape, Stroke, StrokeKind, Ui, UiBuilder, Vec2, WidgetInfo,
    accesskit, pos2, vec2,
};

pub const WIDTH: f32 = 320.0;
const PAD: f32 = 16.0;
const RIGHT: f32 = WIDTH - PAD;
/// Height to use when the screen is not known.
pub const UNLIMITED: f32 = 4000.0;
/// The furthest one press beside a slider's thumb moves it, so a stray click is never very loud.
const PRESS_STEP_DB: f32 = 3.0;
/// How close to the thumb, in points, a press counts as holding it.
const GRAB: f32 = 9.0;
const METER_FLOOR_DB: f32 = -36.0;
const LABELS: [&str; BANDS] = [
    "31", "63", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];
const SPOKEN: [&str; BANDS] = [
    "31 hertz",
    "63 hertz",
    "125 hertz",
    "250 hertz",
    "500 hertz",
    "1 kilohertz",
    "2 kilohertz",
    "4 kilohertz",
    "8 kilohertz",
    "16 kilohertz",
];

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub enum Page {
    #[default]
    Main,
    Settings,
}

/// What the panel cannot do by changing its settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Ask {
    Quit,
    /// Close the audio session and start a new one.
    Retry,
    PrivacySettings,
    CopyDetails,
    /// Only with made-up sound: switch the output, or the sound on and off.
    DemoOutput,
    DemoSound,
}

#[derive(Default)]
pub struct Panel {
    pub model: Model,
    pub live: Live,
    pub demo: bool,
    pub page: Page,
    pub equalizer_open: bool,
    pub presets_open: bool,
    pub advanced_open: bool,
    pub asks: Vec<Ask>,
    pub held_back: Strain,
    pub limiting: Latch,
    pub notices: Notices,
    pub content_height: f32,
}

/// Messages that push the controls down. They change only while no mouse button is down, so
/// nothing moves under a control that is being held.
#[derive(Default)]
pub struct Notices {
    card: Card,
    loudest: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Card {
    #[default]
    None,
    OutputChanged,
    Waiting,
    Blocked,
    Refused,
    Failed,
}

/// Where a slider was pressed, its value there, and the value the drag last set.
#[derive(Clone, Copy)]
struct Grab {
    from: Pos2,
    start: f32,
    last: f32,
}

/// Whether the limiter keeps working hard. Follows the average over a few seconds, with separate
/// on and off points, so single peaks do not make the panel jump.
#[derive(Default)]
pub struct Strain {
    average_db: Option<f32>,
    time: f64,
    on: bool,
}

impl Strain {
    fn update(&mut self, levels: Option<Levels>, time: f64) -> bool {
        let now = levels.map_or(0.0, |l| -l.reduction_db);
        let elapsed = (time - self.time) as f32;
        let average = self.average_db.unwrap_or(now);
        let average = average + (now - average) * (1.0 - (-elapsed / 2.0).exp());
        self.on = average >= if self.on { 1.5 } else { 3.0 };
        (self.average_db, self.time) = (Some(average), time);
        self.on
    }
}

/// Stays on for a moment after its cause ends, so the panel does not jump with the music.
#[derive(Default)]
pub struct Latch {
    until: f64,
}

impl Latch {
    fn update(&mut self, active: bool, time: f64, hold: f64) -> bool {
        if active {
            self.until = time + hold;
        }
        time < self.until
    }
}

/// Draws at panel coordinates and reports what was clicked.
struct Canvas<'a> {
    ui: &'a mut Ui,
    theme: &'static Theme,
    origin: Pos2,
    y: f32,
}

impl Canvas<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.origin + vec2(x, y)
    }

    fn rect(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.at(x, y), vec2(w, h))
    }

    fn fill(&self, r: Rect, radius: u8, color: Color32) {
        self.ui
            .painter()
            .rect_filled(r, CornerRadius::same(radius), color);
    }

    fn outline(&self, r: Rect, radius: u8, color: Color32) {
        let stroke = Stroke::new(1.0, color);
        self.ui
            .painter()
            .rect_stroke(r, CornerRadius::same(radius), stroke, StrokeKind::Inside);
    }

    fn text(
        &self,
        x: f32,
        y: f32,
        align: Align2,
        text: &str,
        font: FontId,
        color: Color32,
    ) -> Rect {
        self.ui
            .painter()
            .text(self.at(x, y), align, text, font, color)
    }

    fn left(&self, x: f32, y: f32, text: &str, font: FontId, color: Color32) -> Rect {
        self.text(x, y, Align2::LEFT_CENTER, text, font, color)
    }

    fn right(&self, y: f32, text: &str, font: FontId, color: Color32) -> Rect {
        self.text(RIGHT, y, Align2::RIGHT_CENTER, text, font, color)
    }

    /// One line that ends in an ellipsis when it does not fit.
    fn line(&self, x: f32, y: f32, width: f32, text: &str, font: FontId, color: Color32) -> Rect {
        let mut job = LayoutJob::simple(text.into(), font, color, width);
        job.wrap = TextWrapping::truncate_at_width(width);
        let galley = self.ui.painter().layout_job(job);
        let at = self.at(x, y - galley.size().y / 2.0);
        let r = Rect::from_min_size(at, galley.size());
        self.ui.painter().galley(at, galley, color);
        r
    }

    /// Gives painted text to screen readers. `live` text is also read out when it changes.
    fn say(&self, r: Rect, id: &str, text: &str, live: bool) {
        let id = Id::unique(id);
        let response = self.ui.interact(r, id, Sense::hover());
        response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text));
        if live {
            self.ui.ctx().accesskit_node_builder(id, |node| {
                node.set_live(accesskit::Live::Polite);
            });
        }
    }

    /// Tells screen readers whether the section behind a control is open.
    fn expanded(&self, response: &Response, open: bool) {
        self.ui
            .ctx()
            .accesskit_node_builder(response.id, |node| node.set_expanded(open));
    }

    /// Wrapped text; returns its height.
    fn paragraph(
        &self,
        x: f32,
        y: f32,
        width: f32,
        text: &str,
        font: FontId,
        color: Color32,
    ) -> f32 {
        let galley = self.ui.painter().layout(text.into(), font, color, width);
        let height = galley.size().y;
        self.ui.painter().galley(self.at(x, y), galley, color);
        height
    }

    fn rule(&self, y: f32) {
        let stroke = Stroke::new(1.0, self.theme.line);
        let points = [self.at(1.0, y), self.at(WIDTH - 1.0, y)];
        self.ui.painter().line_segment(points, stroke);
    }

    /// `down`: open, otherwise pointing right.
    fn arrow(&self, x: f32, y: f32, down: bool, color: Color32) {
        let c = self.at(x, y);
        let points = if down {
            vec![
                c + vec2(-4.0, -2.0),
                c + vec2(4.0, -2.0),
                c + vec2(0.0, 3.0),
            ]
        } else {
            vec![
                c + vec2(-2.0, -4.0),
                c + vec2(3.0, 0.0),
                c + vec2(-2.0, 4.0),
            ]
        };
        self.ui
            .painter()
            .add(Shape::convex_polygon(points, color, Stroke::NONE));
    }

    fn focus_ring(&self, response: &Response, r: Rect, radius: u8) {
        if response.gained_focus() && !self.ui.input(|i| i.pointer.any_down()) {
            self.ui.scroll_to_rect(r.expand(8.0), None);
        }
        if response.has_focus() {
            let stroke = Stroke::new(2.0, self.theme.ink);
            let r = r.expand(3.0);
            self.ui.painter().rect_stroke(
                r,
                CornerRadius::same(radius + 3),
                stroke,
                StrokeKind::Inside,
            );
        }
    }

    fn click(&self, r: Rect, id: &str, role: Role, label: &str) -> Response {
        let response = self
            .ui
            .interact(r, Id::unique(id), Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        response.widget_info(|| WidgetInfo::labeled(role, true, label));
        response
    }

    fn button(&self, x: f32, y: f32, label: &str, strong: bool) -> (Response, f32) {
        let t = self.theme;
        let color = if strong { t.surface } else { t.ink };
        let galley = self
            .ui
            .painter()
            .layout_no_wrap(label.into(), semibold(12.0), color);
        let width = galley.size().x + 20.0;
        let r = self.rect(x, y, width, 28.0);
        let response = self.click(r, label, Role::Button, label);
        if strong {
            self.fill(r, 6, t.ink);
        } else {
            if response.hovered() {
                self.fill(r, 6, t.well);
            }
            self.outline(r, 6, t.ink3);
        }
        let at = r.center() - galley.size() / 2.0;
        self.ui.painter().galley(at, galley, color);
        self.focus_ring(&response, r, 6);
        (response, width)
    }

    fn link(&self, x: f32, y: f32, align: Align2, label: &str) -> bool {
        let r = self
            .text(x, y, align, label, medium(12.0), self.theme.ink2)
            .expand(5.0);
        let response = self.click(r, label, Role::Button, label);
        self.focus_ring(&response, r.shrink(3.0), 4);
        response.clicked()
    }

    fn switch(&self, y: f32, id: &str, label: &str, on: bool, accent: bool) -> bool {
        let t = self.theme;
        let r = self.rect(RIGHT - 34.0, y, 34.0, 20.0);
        let response = self.click(r.expand(4.0), id, Role::Switch, label);
        response.widget_info(|| WidgetInfo::selected(Role::Switch, true, on, label));
        let (track, knob) = match (on, accent) {
            (true, true) => (t.accent, t.on_accent),
            (true, false) => (t.ink, t.surface),
            _ => (t.ink3, Color32::WHITE),
        };
        self.fill(r, 10, track);
        let x = if on {
            r.right() - 10.0
        } else {
            r.left() + 10.0
        };
        self.ui
            .painter()
            .circle_filled(pos2(x, r.center().y), 7.0, knob);
        self.focus_ring(&response, r, 10);
        response.clicked()
    }

    /// Dragging, keyboard and screen reader input shared by the boost and band sliders.
    /// `thumb` is where the current value is drawn, `per_db` how far one decibel moves it.
    /// Dragging moves the value by as much as the pointer moves, wherever the press was.
    #[expect(clippy::too_many_arguments)]
    fn slide(
        &self,
        area: Rect,
        id: Id,
        label: &str,
        value: &mut f32,
        range: std::ops::RangeInclusive<f32>,
        thumb: Pos2,
        per_db: Vec2,
    ) -> Response {
        let (min, max) = (*range.start(), *range.end());
        let ctx = self.ui.ctx().clone();
        let mut response = self.ui.interact(area, id, Sense::click_and_drag());
        let old = *value;
        let mut new = old;
        if response.is_pointer_button_down_on()
            && let Some(pointer) = response.interact_pointer_pos()
        {
            response.request_focus();
            let distance = |from: Pos2| (pointer - from).dot(per_db) / per_db.length_sq();
            let grab = ctx.data(|d| d.get_temp::<Grab>(id));
            let grab = match grab {
                Some(g) if g.last == old => {
                    if pointer != g.from {
                        new = ((g.start + distance(g.from)) * 2.0).round() / 2.0;
                    }
                    g
                }
                // Something else changed the value: carry on from there.
                Some(_) => Grab {
                    from: pointer,
                    start: old,
                    last: old,
                },
                None => {
                    let away = distance(thumb);
                    if away.abs() * per_db.length() > GRAB {
                        let step = away.clamp(-PRESS_STEP_DB, PRESS_STEP_DB);
                        new = (((old + step) * 2.0).round() / 2.0).clamp(min, max);
                    }
                    Grab {
                        from: pointer,
                        start: new,
                        last: new,
                    }
                }
            };
            let last = new.clamp(min, max);
            ctx.data_mut(|d| d.insert_temp(id, Grab { last, ..grab }));
        } else {
            ctx.data_mut(|d| d.remove::<Grab>(id));
        }
        if response.has_focus() {
            let filter = EventFilter {
                horizontal_arrows: true,
                vertical_arrows: true,
                ..Default::default()
            };
            ctx.memory_mut(|m| m.set_focus_lock_filter(id, filter));
            new += self.ui.input(|i| {
                let keys = |k| i.num_presses(k) as f32;
                0.5 * (keys(Key::ArrowUp) + keys(Key::ArrowRight)
                    - keys(Key::ArrowDown)
                    - keys(Key::ArrowLeft))
                    + 3.0 * (keys(Key::PageUp) - keys(Key::PageDown))
            });
            if self.ui.input(|i| i.key_pressed(Key::Home)) {
                new = 0.0;
            }
        }
        self.ui.input(|i| {
            let count = |a| i.num_accesskit_action_requests(id, a) as f32;
            new +=
                0.5 * (count(accesskit::Action::Increment) - count(accesskit::Action::Decrement));
            for request in i.accesskit_action_requests(id, accesskit::Action::SetValue) {
                if let Some(accesskit::ActionData::NumericValue(v)) = request.data {
                    new = v as f32;
                }
            }
        });
        *value = if new.is_finite() {
            new.clamp(min, max)
        } else {
            old
        };
        if *value != old {
            response.mark_changed();
        }
        let shown = f64::from(*value);
        response.widget_info(|| WidgetInfo::slider(true, shown, label));
        ctx.accesskit_node_builder(id, |node| {
            node.set_min_numeric_value(min.into());
            node.set_max_numeric_value(max.into());
            node.set_numeric_value_step(0.5);
            node.set_value(format!("{shown:+.1} decibels"));
            node.add_action(accesskit::Action::SetValue);
            node.add_action(accesskit::Action::Increment);
            node.add_action(accesskit::Action::Decrement);
        });
        response
    }

    fn message(&mut self, title: &str, body: &str) {
        let t = self.theme;
        let width = WIDTH - 2.0 * PAD - 24.0;
        let measure = |text: &str, font| {
            self.ui
                .painter()
                .layout(text.into(), font, t.ink, width)
                .size()
                .y
        };
        let height = 20.0 + measure(title, semibold(12.0)) + 3.0 + measure(body, medium(11.5));
        let top = self.y;
        let r = self.rect(PAD, top, WIDTH - 2.0 * PAD, height);
        self.fill(r, 6, t.well);
        self.say(r, "message", &format!("{title}. {body}"), true);
        let title_height =
            self.paragraph(PAD + 12.0, top + 10.0, width, title, semibold(12.0), t.ink);
        self.paragraph(
            PAD + 12.0,
            top + 13.0 + title_height,
            width,
            body,
            medium(11.5),
            t.ink2,
        );
        self.y += height;
    }
}

fn decibels(v: f32) -> String {
    let v = if v.abs() < 0.05 { 0.0 } else { v };
    let sign = if v > 0.0 {
        "+"
    } else if v < 0.0 {
        "\u{2212}"
    } else {
        ""
    };
    format!("{sign}{:.1} dB", v.abs())
}

pub fn percent(boost_db: f32) -> String {
    format!("{:.0}%", boost_db / NORMAL_BOOST_DB * 100.0)
}

impl Panel {
    /// Draws the panel and returns its height. Beyond `max_height` the content scrolls.
    pub fn show(&mut self, ui: &mut Ui, max_height: f32) -> f32 {
        let theme = if ui.visuals().dark_mode {
            &theme::DARK
        } else {
            &theme::LIGHT
        };
        let origin = ui.max_rect().min;
        let background = ui.painter().add(Shape::Noop);
        let time = ui.input(|i| i.time);
        let scrolls = self.content_height > max_height;
        // Scrolled content stops short of the edges, which keeps the border and round corners.
        let edge = if scrolls { 8.0 } else { 0.0 };
        let area = Rect::from_min_max(
            origin + vec2(0.0, edge),
            origin + vec2(WIDTH, max_height - edge),
        );
        let bar = if scrolls {
            ScrollBarVisibility::AlwaysVisible
        } else {
            ScrollBarVisibility::AlwaysHidden
        };
        let content = ui.scope_builder(UiBuilder::new().max_rect(area), |ui| {
            ui.spacing_mut().scroll.dormant_handle_opacity = 0.6;
            ScrollArea::vertical()
                .id_salt(self.page == Page::Main)
                .content_margin(0.0)
                .scroll_bar_visibility(bar)
                .show(ui, |ui| {
                    let top = ui.max_rect().min;
                    let origin = top - vec2(0.0, edge);
                    let mut c = Canvas {
                        ui,
                        theme,
                        origin,
                        y: PAD,
                    };
                    match self.page {
                        _ if !self.model.welcomed => self.welcome_page(&mut c),
                        Page::Main => self.main_page(&mut c, time),
                        Page::Settings => self.settings_page(&mut c),
                    }
                    let height = c.y;
                    ui.expand_to_include_rect(Rect::from_min_size(top, vec2(WIDTH, height - edge)));
                    height
                })
                .inner
        });
        self.content_height = content.inner;
        let height = self.content_height.min(max_height);
        let r = Rect::from_min_size(origin, vec2(WIDTH, height));
        let shape = egui::epaint::RectShape::new(
            r,
            CornerRadius::same(10),
            theme.surface,
            Stroke::new(1.0, theme.line),
            StrokeKind::Inside,
        );
        ui.painter().set(background, shape);
        height
    }

    fn main_page(&mut self, c: &mut Canvas, time: f64) {
        let t = c.theme;
        let levels = self.live.levels;
        let on = self.model.on;
        let boosted = on && self.model.boost_db > 0.0;
        let held = self.held_back.update(levels, time) && boosted;
        let working = on && levels.is_some_and(|l| l.reduction_db <= -1.0);
        let working = self.limiting.update(working, time, 1.0) && on;
        let status = match self.live.status {
            _ if !on => "Off. Your sound is unchanged.".into(),
            Status::Off | Status::Starting => "Starting".into(),
            Status::Waiting => "Waiting for sound".into(),
            Status::Blocked => "Can't hear your Mac".into(),
            Status::Refused => "Not working on this output".into(),
            Status::Failed => "Stopped. Your sound is unchanged.".into(),
            Status::On if self.model.comparing => "Comparing without the equalizer".into(),
            Status::On => format!("On, {}", self.live.output),
        };
        logo::draw(
            c.ui.painter(),
            c.at(PAD - logo::SIDE, 13.0),
            self.active(),
            t.ink,
        );
        c.left(PAD + 21.0, 22.5, "ngboom", theme::name(17.5), t.ink);
        let r = c.line(PAD, 42.0, 236.0, &status, medium(11.0), t.ink2);
        c.say(r, "status", &status, true);
        if c.switch(22.0, "power", "Ngboom", on, self.active()) {
            self.model.on = !on;
        }
        c.y = 64.0;

        if !c.ui.input(|i| i.pointer.any_down()) {
            let card = match self.live.status {
                Status::Blocked if on => Card::Blocked,
                Status::Refused if on => Card::Refused,
                Status::Failed if on => Card::Failed,
                _ if self.model.boost_before_change.is_some() => Card::OutputChanged,
                Status::Waiting if on => Card::Waiting,
                _ => Card::None,
            };
            self.notices = Notices {
                card,
                loudest: held,
            };
        }
        self.card(c);
        self.boost(c, self.notices.loudest);
        self.meter(c, levels, working);
        self.preset(c);
        if self.presets_open {
            self.preset_list(c);
        }
        c.rule(c.y);
        self.equalizer(c);
        c.rule(c.y);
        if c.link(PAD, c.y + 20.0, Align2::LEFT_CENTER, "Settings") {
            self.page = Page::Settings;
        }
        if c.link(RIGHT, c.y + 20.0, Align2::RIGHT_CENTER, "Quit Ngboom") {
            self.asks.push(Ask::Quit);
        }
        c.y += 40.0;
    }

    /// On, and nothing keeps it from changing the sound.
    fn active(&self) -> bool {
        let problem = matches!(
            self.live.status,
            Status::Blocked | Status::Refused | Status::Failed
        );
        self.model.on && !problem
    }

    /// A message with its buttons, above the controls.
    fn card(&mut self, c: &mut Canvas) {
        let output = &self.live.output;
        let (title, body, strong, other) = match self.notices.card {
            Card::None => return,
            Card::OutputChanged => (
                format!("Now playing on {output}"),
                "Boost was turned off so it isn't suddenly loud.",
                Some("Turn boost back on"),
                Some("OK"),
            ),
            Card::Waiting => (
                "Play something".into(),
                "Ngboom starts with the first sound it hears.",
                None,
                None,
            ),
            Card::Blocked => (
                "Sound is playing, but Ngboom hears nothing".into(),
                "macOS may be blocking it. In System Settings, open Privacy & Security, then \
                 Screen & System Audio Recording, and turn on Ngboom. Your sound still plays, \
                 unchanged.",
                Some("Open Privacy Settings"),
                Some("Try Again"),
            ),
            Card::Refused => (
                format!("Ngboom can't use {output}"),
                "Your sound plays unchanged. Ngboom starts by itself when you switch to another \
                 output.",
                None,
                Some("Copy Details"),
            ),
            Card::Failed => (
                "Ngboom hit a problem and stepped aside".into(),
                "Your sound plays unchanged.",
                Some("Start Again"),
                Some("Copy Details"),
            ),
        };
        c.message(&title, body);
        if strong.is_none() && other.is_none() {
            c.y += 12.0;
            return;
        }
        c.y += 8.0;
        let (mut x, mut clicked) = (PAD, None);
        for (label, strong) in [(strong, true), (other, false)] {
            let Some(label) = label else { continue };
            let (response, width) = c.button(x, c.y, label, strong);
            x += width + 8.0;
            if response.clicked() {
                clicked = Some(label);
            }
        }
        c.y += 40.0;
        match clicked {
            Some("Turn boost back on") => self.model.undo_boost_change(),
            Some("OK") => self.model.boost_before_change = None,
            Some("Open Privacy Settings") => self.asks.push(Ask::PrivacySettings),
            Some("Copy Details") => self.asks.push(Ask::CopyDetails),
            Some(_) => self.asks.push(Ask::Retry),
            None => {}
        }
    }

    /// Shown until the user continues. Nothing is captured before that.
    fn welcome_page(&mut self, c: &mut Canvas) {
        let t = c.theme;
        logo::draw(c.ui.painter(), c.at(PAD - logo::SIDE, 13.0), true, t.ink);
        c.left(PAD + 21.0, 22.5, "ngboom", theme::name(17.5), t.ink);
        c.y = 52.0;
        let width = WIDTH - 2.0 * PAD;
        let title = "Before Ngboom starts";
        let height = c.paragraph(PAD, c.y, width, title, semibold(13.0), t.ink);
        c.say(c.rect(PAD, c.y, width, height), title, title, false);
        c.y += height + 8.0;
        for text in [
            "Ngboom changes the sound your Mac plays. To do that, macOS has to let it listen to \
             that sound. Nothing is recorded, saved or sent.",
            "macOS will ask next. Choose Allow.",
            "Boost starts at 0% and the equalizer is flat, so nothing gets louder until you \
             change it.",
        ] {
            let height = c.paragraph(PAD, c.y, width, text, medium(12.0), t.ink2);
            c.say(c.rect(PAD, c.y, width, height), text, text, false);
            c.y += height + 8.0;
        }
        c.y += 4.0;
        let (go, width) = c.button(PAD, c.y, "Continue", true);
        if go.clicked() {
            (self.model.welcomed, self.model.on) = (true, true);
        }
        if c.button(PAD + width + 8.0, c.y, "Quit", false).0.clicked() {
            self.asks.push(Ask::Quit);
        }
        c.y += 28.0 + PAD;
    }

    fn boost(&mut self, c: &mut Canvas, held_back: bool) {
        let t = c.theme;
        let (top, max) = (c.y, self.model.max_boost_db());
        let track = c.rect(PAD, top + 28.0, WIDTH - 2.0 * PAD, 4.0);
        let area = c.rect(PAD - 7.0, top + 18.0, WIDTH - 2.0 * PAD + 14.0, 24.0);
        let mut boost = self.model.boost_db;
        let response = c.slide(
            area,
            Id::unique("boost"),
            "Boost",
            &mut boost,
            0.0..=max,
            pos2(
                track.left() + track.width() * self.model.boost_db / max,
                track.center().y,
            ),
            vec2(track.width() / max, 0.0),
        );
        if response.changed() {
            self.model.boost_db = boost;
            self.model.boost_before_change = None;
        }
        let exact = response.is_pointer_button_down_on() || response.has_focus();
        let value = if exact {
            format!("{}  {}", decibels(boost), percent(boost))
        } else {
            percent(boost)
        };
        c.left(PAD, top + 8.0, "Boost", medium(12.0), t.ink);
        c.right(top + 8.0, &value, medium(12.0), t.ink);

        let color = if self.active() { t.accent } else { t.ink3 };
        let x = track.left() + track.width() * boost / max;
        c.fill(track, 2, t.grid);
        c.fill(
            Rect::from_min_max(track.min, pos2(x, track.bottom())),
            2,
            color,
        );
        let thumb = pos2(x, track.center().y);
        c.ui.painter()
            .circle(thumb, 6.0, t.surface, Stroke::new(2.0, color));
        c.focus_ring(
            &response,
            Rect::from_center_size(thumb, vec2(14.0, 14.0)),
            7,
        );
        c.y = top + 48.0;

        if held_back {
            let title = "This is about as loud as it gets.";
            let body = "More boost won't add much and may sound worse.";
            let r = c.rect(PAD, c.y, WIDTH - 2.0 * PAD, 28.0);
            c.say(r, "loudest", &format!("{title} {body}"), true);
            c.left(PAD, c.y + 5.0, title, semibold(11.5), t.ink);
            c.left(PAD, c.y + 20.0, body, medium(11.5), t.ink2);
            c.y += 36.0;
        }
    }

    fn meter(&mut self, c: &mut Canvas, levels: Option<Levels>, working: bool) {
        let t = c.theme;
        let top = c.y;
        let bar = c.rect(PAD, top + 18.0, WIDTH - 2.0 * PAD, 8.0);
        let x = |db: f32| bar.left() + bar.width() * (1.0 - db / METER_FLOOR_DB).clamp(0.0, 1.0);
        let hover = c.ui.interact(
            bar.expand2(vec2(0.0, 12.0)),
            Id::unique("level"),
            Sense::hover(),
        );
        let reduction = levels.map_or(0.0, |l| l.reduction_db);
        let limiting = self.model.on && reduction <= -0.5;

        c.left(PAD, top + 6.0, "Level", medium(11.0), t.ink2);
        let spoken = match levels {
            None if !self.active() => "Level: off",
            None => "Level: no sound yet",
            Some(_) if working => "Level: preventing distortion",
            Some(_) => "Level: playing",
        };
        // Not read out on its own: it changes with the music.
        c.say(
            c.rect(PAD, top, WIDTH - 2.0 * PAD, 12.0),
            "level text",
            spoken,
            false,
        );
        match levels {
            None if !self.active() => Rect::NOTHING,
            None => c.right(top + 6.0, "No sound yet", medium(11.0), t.ink2),
            Some(l) if hover.hovered() && limiting => {
                let text = format!(
                    "Peak {}, limiter {}",
                    decibels(l.peak_db),
                    decibels(reduction)
                );
                c.right(top + 6.0, &text, medium(11.0), t.ink2)
            }
            Some(l) if hover.hovered() => c.right(
                top + 6.0,
                &format!("Peak {}", decibels(l.peak_db)),
                medium(11.0),
                t.ink2,
            ),
            Some(_) if working => {
                c.right(top + 6.0, "Preventing distortion", semibold(11.0), t.accent)
            }
            _ => Rect::NOTHING,
        };

        c.fill(bar, 2, t.grid);
        if let Some(l) = levels {
            let end = x(l.peak_db);
            let cut = if limiting {
                x(l.peak_db + reduction)
            } else {
                end
            };
            let color = if self.model.on { t.ink } else { t.ink3 };
            c.fill(
                Rect::from_min_max(bar.min, pos2(cut, bar.bottom())),
                2,
                color,
            );
            if limiting && end - cut > 2.0 {
                let r = Rect::from_x_y_ranges(cut + 1.5..=end - 1.5, bar.y_range().expand(2.0));
                c.fill(r, 0, t.accent);
            }
        }
        let tick = Rect::from_x_y_ranges(
            x(self.model.ceiling_db)..=x(self.model.ceiling_db) + 2.0,
            bar.y_range().expand(3.0),
        );
        c.fill(tick, 0, if self.model.on { t.ink } else { t.ink3 });
        c.y = top + 44.0;
    }

    fn preset(&mut self, c: &mut Canvas) {
        let t = c.theme;
        let r = c.rect(PAD, c.y, WIDTH - 2.0 * PAD, 30.0);
        let suffix = if self.model.edited() { " (edited)" } else { "" };
        let name = format!("{}{suffix}", self.model.preset.name);
        let response = c.click(r, "preset", Role::ComboBox, &format!("Preset, {name}"));
        c.expanded(&response, self.presets_open);
        if response.hovered() {
            c.fill(r, 6, t.well);
        }
        c.outline(r, 6, t.ink3);
        c.left(PAD + 10.0, c.y + 15.0, &name, semibold(12.0), t.ink);
        c.arrow(RIGHT - 14.0, c.y + 15.0, true, t.ink2);
        c.focus_ring(&response, r, 6);
        if response.clicked() {
            self.presets_open = !self.presets_open;
        }
        c.y += 30.0 + if self.presets_open { 6.0 } else { PAD };
    }

    fn preset_list(&mut self, c: &mut Canvas) {
        let t = c.theme;
        let edited = self.model.edited();
        let custom = self.model.custom().map(|custom| (None, custom.preset));
        let presets = ngboom_core::presets::PRESETS.iter().map(|p| (Some(p), p));
        for (preset, base) in custom.into_iter().chain(presets) {
            let r = c.rect(PAD, c.y, WIDTH - 2.0 * PAD, 24.0);
            let from = format!("from {}", base.name);
            let (id, name, spoken, chosen) = match preset {
                Some(p) => {
                    let chosen = !edited && p.id == self.model.preset.id;
                    (p.id, p.name, p.name.to_owned(), chosen)
                }
                None => ("custom", "Custom", format!("Custom, {from}"), edited),
            };
            let response = c.click(r, id, Role::ListBoxOption, &spoken);
            response
                .widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, chosen, &spoken));
            if response.hovered() || response.has_focus() {
                c.fill(r, 5, t.well);
            }
            if chosen {
                c.ui.painter()
                    .circle_filled(c.at(PAD + 11.0, c.y + 12.0), 3.0, t.ink);
            }
            let font = if chosen { semibold(12.0) } else { medium(12.0) };
            c.left(PAD + 24.0, c.y + 12.0, name, font, t.ink);
            if preset.is_none() {
                let at = WIDTH - PAD - 10.0;
                let align = Align2::RIGHT_CENTER;
                c.text(at, c.y + 12.0, align, &from, medium(11.0), t.ink2);
            }
            c.focus_ring(&response, r.shrink(3.0), 3);
            if response.clicked() {
                match preset {
                    Some(preset) => self.model.choose(preset),
                    None => self.model.choose_custom(),
                }
                self.presets_open = false;
            }
            c.y += 24.0;
        }
        c.y += 10.0;
    }

    fn equalizer(&mut self, c: &mut Canvas) {
        let t = c.theme;
        // The preset list takes the equalizer's place while it is open, to keep the panel short.
        let open = self.equalizer_open && !self.presets_open;
        let row = c.rect(1.0, c.y + 1.0, WIDTH - 2.0, 42.0);
        let response = c.click(row, "equalizer", Role::DisclosureTriangle, "Equalizer");
        c.expanded(&response, open);
        if response.hovered() {
            c.fill(row, 0, t.well);
        }
        c.arrow(PAD + 4.0, c.y + 22.0, open, t.ink);
        c.left(PAD + 16.0, c.y + 22.0, "Equalizer", medium(12.0), t.ink);
        c.focus_ring(&response, row.shrink(5.0), 4);
        if response.clicked() {
            self.equalizer_open = !open;
            self.presets_open = false;
        }
        let active = self.active() && !self.model.comparing;
        let color = if active { t.accent } else { t.ink3 };
        if !open {
            let (left, middle) = (RIGHT - 74.0, c.y + 23.0);
            let x = |band: f32| left + 74.0 * band / 9.0;
            let points = |g: &[f32; BANDS]| curve(g, |b, v| c.at(x(b), middle - v * 1.1));
            c.ui.painter().line_segment(
                [c.at(left, middle), c.at(RIGHT, middle)],
                Stroke::new(1.0, t.grid),
            );
            c.ui.painter()
                .line(points(&self.model.gains), Stroke::new(2.0, color));
            c.y += 44.0;
            return;
        }
        c.y += 44.0;

        let top = c.y;
        c.fill(c.rect(1.0, top, WIDTH - 2.0, 172.0), 0, t.well);
        let zero = top + 88.0;
        let (first, step) = (46.0, 28.0);
        let x = |band: f32| first + step * band;
        let y = |db: f32| zero - db * 4.75;
        for (name, band) in [("Bass", 1.0), ("Mids", 5.0), ("Treble", 8.0)] {
            c.text(
                x(band),
                top + 14.0,
                Align2::CENTER_CENTER,
                name,
                semibold(10.5),
                t.ink2,
            );
        }
        for db in [12.0f32, 6.0, 0.0, -6.0, -12.0] {
            let line = if db == 0.0 { t.ink3 } else { t.grid };
            let ends = [c.at(first - 12.0, y(db)), c.at(WIDTH - 10.0, y(db))];
            c.ui.painter().line_segment(ends, Stroke::new(1.0, line));
            let label = decibels(db).replace(".0 dB", "");
            c.text(
                first - 17.0,
                y(db),
                Align2::RIGHT_CENTER,
                &label,
                medium(10.0),
                t.ink2,
            );
        }

        let mut responses = Vec::with_capacity(BANDS);
        for band in 0..BANDS {
            let area = c.rect(x(band as f32) - step / 2.0, top + 24.0, step, 126.0);
            let id = Id::unique(("band", band));
            let gain = &mut self.model.gains[band];
            let thumb = c.at(x(band as f32), y(*gain));
            responses.push(c.slide(
                area,
                id,
                SPOKEN[band],
                gain,
                -MAX_BAND_DB..=MAX_BAND_DB,
                thumb,
                vec2(0.0, -4.75),
            ));
            c.text(
                x(band as f32),
                top + 160.0,
                Align2::CENTER_CENTER,
                LABELS[band],
                medium(10.0),
                t.ink2,
            );
        }

        let place = |b: f32, v: f32| c.at(x(b), y(v));
        let line = curve(&self.model.gains, place);
        if active {
            c.ui.painter().add(area_to(
                &line,
                c.at(0.0, zero).y,
                color.gamma_multiply(0.16),
            ));
        }
        if self.model.edited() {
            let preset = curve(&self.model.preset.gains_db, place);
            c.ui.painter().extend(Shape::dashed_line(
                &preset,
                Stroke::new(1.5, t.ink3),
                3.0,
                3.0,
            ));
        }
        if active {
            c.ui.painter().line(line, Stroke::new(2.5, color));
        } else {
            c.ui.painter()
                .extend(Shape::dashed_line(&line, Stroke::new(2.0, color), 5.0, 3.0));
        }
        for (band, response) in responses.iter().enumerate() {
            let gain = self.model.gains[band];
            let centre = place(band as f32, gain);
            let held = response.is_pointer_button_down_on();
            let radius = if held || response.hovered() || response.has_focus() {
                5.5
            } else {
                4.0
            };
            c.ui.painter()
                .circle(centre, radius, t.well, Stroke::new(2.0, color));
            c.focus_ring(
                response,
                Rect::from_center_size(centre, vec2(11.0, 11.0)),
                6,
            );
            if held || response.has_focus() {
                let above = if gain > 7.0 { 20.0 } else { -20.0 };
                let middle = pos2(
                    centre.x.clamp(c.at(30.0, 0.0).x, c.at(WIDTH - 30.0, 0.0).x),
                    centre.y + above,
                );
                c.fill(Rect::from_center_size(middle, vec2(52.0, 18.0)), 4, t.ink);
                c.ui.painter().text(
                    middle,
                    Align2::CENTER_CENTER,
                    decibels(gain),
                    semibold(10.5),
                    t.surface,
                );
            }
        }
        c.y = top + 184.0;

        if self.model.edited() {
            let (undo, _) = c.button(PAD, c.y, "Undo my changes", false);
            if undo.clicked() {
                self.model.choose(self.model.preset);
            }
        }
        let label = "Hold to compare";
        let width =
            c.ui.painter()
                .layout_no_wrap(label.into(), semibold(12.0), t.ink)
                .size()
                .x
                + 20.0;
        let (hold, _) = c.button(RIGHT - width, c.y, label, self.model.comparing);
        let key = hold.has_focus() && c.ui.input(|i| i.key_down(Key::Space));
        let comparing = self.model.on && (hold.is_pointer_button_down_on() || key);
        if comparing != self.model.comparing {
            self.model.comparing = comparing;
            c.ui.ctx().request_repaint();
        }
        c.y += 40.0;
    }

    fn settings_page(&mut self, c: &mut Canvas) {
        let t = c.theme;
        if c.link(PAD, 24.0, Align2::LEFT_CENTER, "Back") {
            self.page = Page::Main;
        }
        c.text(
            WIDTH / 2.0,
            24.0,
            Align2::CENTER_CENTER,
            "Settings",
            bold(14.0),
            t.ink,
        );
        c.y = 52.0;

        c.left(PAD, c.y + 10.0, "Allow extra boost", medium(12.0), t.ink);
        if c.switch(
            c.y,
            "extra",
            "Allow extra boost",
            self.model.extra_boost,
            false,
        ) {
            self.model.set_extra_boost(!self.model.extra_boost);
        }
        let note = "Goes up to 200%. Most music only gets rougher, not louder.";
        c.y +=
            28.0 + c.paragraph(
                PAD,
                c.y + 24.0,
                WIDTH - 2.0 * PAD,
                note,
                medium(11.0),
                t.ink2,
            ) + 8.0;
        c.rule(c.y);

        let row = c.rect(1.0, c.y + 1.0, WIDTH - 2.0, 38.0);
        let advanced = c.click(row, "advanced", Role::DisclosureTriangle, "Advanced");
        c.expanded(&advanced, self.advanced_open);
        c.arrow(PAD + 4.0, c.y + 20.0, self.advanced_open, t.ink);
        c.left(PAD + 16.0, c.y + 20.0, "Advanced", medium(12.0), t.ink);
        c.focus_ring(&advanced, row.shrink(5.0), 4);
        if advanced.clicked() {
            self.advanced_open = !self.advanced_open;
        }
        c.y += 40.0;
        if self.advanced_open {
            c.left(PAD, c.y + 10.0, "Loudest peak", medium(12.0), t.ink);
            c.right(
                c.y + 10.0,
                &decibels(self.model.ceiling_db),
                medium(12.0),
                t.ink,
            );
            let track = c.rect(PAD, c.y + 32.0, WIDTH - 2.0 * PAD, 4.0);
            let area = track.expand2(vec2(7.0, 10.0));
            let mut v = self.model.ceiling_db;
            let response = c.slide(
                area,
                Id::unique("ceiling"),
                "Loudest peak",
                &mut v,
                -12.0..=0.0,
                pos2(
                    track.left() + track.width() * (self.model.ceiling_db + 12.0) / 12.0,
                    track.center().y,
                ),
                vec2(track.width() / 12.0, 0.0),
            );
            self.model.ceiling_db = v;
            let thumb = pos2(
                track.left() + track.width() * (v + 12.0) / 12.0,
                track.center().y,
            );
            c.fill(track, 2, t.grid);
            c.ui.painter()
                .circle(thumb, 6.0, t.surface, Stroke::new(2.0, t.ink));
            c.focus_ring(
                &response,
                Rect::from_center_size(thumb, vec2(14.0, 14.0)),
                7,
            );
            let note = "Where the limiter stops the sound. Keep it at \u{2212}1 dB unless you know you need another value.";
            c.y +=
                48.0 + c.paragraph(
                    PAD,
                    c.y + 48.0,
                    WIDTH - 2.0 * PAD,
                    note,
                    medium(11.0),
                    t.ink2,
                ) + 12.0;
        }
        if self.demo {
            c.rule(c.y);
            c.left(PAD, c.y + 20.0, "Try it out", semibold(12.0), t.ink);
            let note = "The sound is made up. Yours is not changed.";
            let width = WIDTH - 2.0 * PAD;
            c.y += 34.0 + c.paragraph(PAD, c.y + 32.0, width, note, medium(11.0), t.ink2) + 8.0;
            let (output, width) = c.button(PAD, c.y, "Switch output", false);
            let (sound, _) = c.button(PAD + width + 8.0, c.y, "Sound on or off", false);
            for (response, ask) in [(output, Ask::DemoOutput), (sound, Ask::DemoSound)] {
                if response.clicked() {
                    self.asks.push(ask);
                    self.page = Page::Main;
                }
            }
            c.y += 44.0;
        }
    }
}

/// A smooth line through the bands that never overshoots them.
fn curve(gains: &[f32; BANDS], place: impl Fn(f32, f32) -> Pos2) -> Vec<Pos2> {
    const STEPS: usize = 8;
    let mut points = Vec::with_capacity((BANDS - 1) * STEPS + 1);
    for band in 0..BANDS - 1 {
        for i in 0..STEPS {
            let f = i as f32 / STEPS as f32;
            let eased = f * f * (3.0 - 2.0 * f);
            let gain = gains[band] + (gains[band + 1] - gains[band]) * eased;
            points.push(place(band as f32 + f, gain));
        }
    }
    points.push(place((BANDS - 1) as f32, gains[BANDS - 1]));
    points
}

/// The area between a line and a horizontal, as one mesh: egui only fills convex shapes itself.
fn area_to(line: &[Pos2], y: f32, color: Color32) -> Shape {
    let mut mesh = egui::Mesh::default();
    for p in line {
        mesh.colored_vertex(*p, color);
        mesh.colored_vertex(pos2(p.x, y), color);
    }
    for i in 0..line.len().saturating_sub(1) as u32 {
        mesh.add_triangle(2 * i, 2 * i + 1, 2 * i + 2);
        mesh.add_triangle(2 * i + 1, 2 * i + 2, 2 * i + 3);
    }
    Shape::mesh(mesh)
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui::{Context, Event, Modifiers, PointerButton, RawInput};

    /// Past the welcome, with sound, a boost and a preset.
    fn panel() -> Panel {
        let mut panel = Panel::default();
        (panel.model.welcomed, panel.model.boost_db) = (true, 6.0);
        panel
            .model
            .choose(ngboom_core::presets::find("bass").unwrap());
        panel.live.status = Status::On;
        panel.live.output = "MacBook Pro Speakers".into();
        panel
    }

    struct Bench {
        ctx: Context,
        panel: Panel,
        height: f32,
        time: f64,
        max_height: f32,
    }

    impl Bench {
        fn new(panel: Panel) -> Self {
            let ctx = Context::default();
            ctx.set_fonts(theme::fonts());
            let mut bench = Self {
                ctx,
                panel,
                height: 0.0,
                time: 0.0,
                max_height: UNLIMITED,
            };
            bench.frame(vec![]);
            bench.frame(vec![]);
            bench
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.run(events);
        }

        fn run(&mut self, events: Vec<Event>) -> egui::FullOutput {
            self.time += 0.05;
            let heard = self.panel.live.status == Status::On;
            let levels = crate::demo::levels(self.time, &self.panel.model.settings());
            self.panel.live.levels = heard.then_some(levels);
            let input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(WIDTH, 900.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let (panel, height, max) = (&mut self.panel, &mut self.height, self.max_height);
            let mut output = self.ctx.run_ui(input, |ui| *height = panel.show(ui, max));
            output.textures_delta.clear();
            output
        }

        fn pointer(&mut self, pos: Pos2, pressed: bool) {
            let button = Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![Event::PointerMoved(pos), button]);
        }

        fn rect(&self, id: impl std::hash::Hash + std::fmt::Debug) -> Rect {
            self.ctx
                .read_response(Id::unique(id))
                .expect("on screen")
                .rect
        }

        fn click(&mut self, id: impl std::hash::Hash + std::fmt::Debug) {
            let at = self
                .ctx
                .read_response(Id::unique(id))
                .expect("on screen")
                .rect
                .center();
            self.pointer(at, true);
            self.pointer(at, false);
            self.frame(vec![]);
        }

        fn key(&mut self, key: Key) {
            let event = |pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            };
            self.frame(vec![event(true)]);
            self.frame(vec![event(false)]);
        }
    }

    #[test]
    fn dragging_and_keys_move_the_boost() {
        let mut b = Bench::new(panel());
        let area = b.ctx.read_response(Id::unique("boost")).unwrap().rect;
        b.pointer(pos2(WIDTH / 2.0 + 4.0, area.center().y), true);
        assert_eq!(b.panel.model.boost_db, 6.0, "holding the thumb");
        b.frame(vec![Event::PointerMoved(pos2(
            WIDTH / 2.0 + 4.0 + 72.0,
            area.center().y,
        ))]);
        assert_eq!(b.panel.model.boost_db, 9.0);
        b.pointer(pos2(900.0, area.center().y), false);
        b.frame(vec![]);
        b.key(Key::ArrowLeft);
        assert_eq!(b.panel.model.boost_db, 8.5);
        b.key(Key::PageUp);
        b.key(Key::PageUp);
        assert_eq!(b.panel.model.boost_db, 12.0);
        b.key(Key::Home);
        assert_eq!(b.panel.model.boost_db, 0.0);
    }

    #[test]
    fn a_band_moves_only_up_and_down_and_can_be_undone() {
        let mut b = Bench::new(Panel {
            equalizer_open: true,
            ..panel()
        });
        let at = b
            .ctx
            .read_response(Id::unique(("band", 7)))
            .unwrap()
            .rect
            .center();
        b.pointer(at, true);
        b.pointer(at + vec2(60.0, 1000.0), false);
        let mut wanted = b.panel.model.preset.gains_db;
        wanted[7] = b.panel.model.gains[7];
        assert_eq!(b.panel.model.gains, wanted);
        b.frame(vec![]);
        b.key(Key::ArrowDown);
        assert_eq!(b.panel.model.gains[7], wanted[7] - 0.5);
        assert!(b.panel.model.edited());
        b.click("Undo my changes");
        assert!(!b.panel.model.edited());
    }

    #[test]
    fn choosing_a_preset_closes_the_list() {
        let mut b = Bench::new(panel());
        let closed = b.height;
        b.click("preset");
        assert!(b.panel.presets_open && b.height > closed + 300.0);
        b.click("vocal");
        assert_eq!(b.panel.model.preset.id, "vocal");
        assert_eq!((b.panel.presets_open, b.height), (false, closed));
    }

    #[test]
    fn one_click_beside_the_thumb_moves_a_little() {
        let mut b = Bench::new(panel());
        b.panel.model.boost_db = 0.0;
        b.frame(vec![]);
        let at = pos2(RIGHT, b.rect("boost").center().y);
        b.pointer(at, true);
        for _ in 0..20 {
            b.frame(vec![]);
        }
        b.pointer(at, false);
        assert_eq!(b.panel.model.boost_db, 3.0);
        // A click closer than one step goes exactly there.
        b.pointer(pos2(PAD + 96.0, at.y), true);
        b.pointer(pos2(PAD + 96.0, at.y), false);
        assert_eq!(b.panel.model.boost_db, 4.0);
    }

    #[test]
    fn a_boost_reset_during_a_drag_stays() {
        let mut b = Bench::new(panel());
        b.panel.model.boost_db = 9.0;
        b.frame(vec![]);
        let at = pos2(PAD + 216.0, b.rect("boost").center().y);
        b.pointer(at, true);
        b.panel.model.output_changed();
        b.panel.live.output = "Headphones".into();
        b.frame(vec![Event::PointerMoved(at + vec2(1.0, 0.0))]);
        b.frame(vec![Event::PointerMoved(at + vec2(2.0, 0.0))]);
        assert_eq!(b.panel.model.boost_db, 0.0);
    }

    #[test]
    fn messages_wait_until_the_mouse_button_is_up() {
        let mut b = Bench::new(Panel {
            equalizer_open: true,
            ..panel()
        });
        b.panel.model.boost_db = 9.0;
        b.panel.model.gains[0] = 8.0;
        b.frame(vec![]);
        let height = b.height;
        let area = b.rect(("band", 0usize));
        let at = pos2(area.center().x, area.top() + 64.0 - 8.0 * 4.75);
        b.pointer(at, true);
        for i in 0..400 {
            if i == 200 {
                b.panel.live.status = Status::Waiting;
            }
            b.frame(vec![Event::PointerMoved(at)]);
            assert_eq!((b.height, b.panel.model.gains[0]), (height, 8.0));
            assert!(i != 199 || b.panel.held_back.on, "the message was due");
        }
        b.pointer(at, false);
        b.frame(vec![]);
        assert!(b.height > height);
    }

    #[test]
    fn a_short_screen_scrolls_and_follows_the_keyboard() {
        let mut b = Bench::new(Panel {
            equalizer_open: true,
            ..panel()
        });
        let full = b.height;
        b.click("preset");
        assert!(b.height < 700.0, "one section at a time: {}", b.height);
        b.click("equalizer");
        assert_eq!((b.height, b.panel.presets_open), (full, false));

        b.max_height = 300.0;
        b.frame(vec![]);
        assert_eq!(b.height, 300.0);
        assert!(b.rect("Quit Ngboom").top() > 300.0);
        for _ in 0..30 {
            b.key(Key::Tab);
            if b.ctx.memory(|m| m.has_focus(Id::unique("Quit Ngboom"))) {
                break;
            }
        }
        for _ in 0..20 {
            b.frame(vec![]);
        }
        assert!(b.rect("Quit Ngboom").bottom() <= 300.0);
    }

    #[test]
    fn an_edited_curve_can_be_chosen_again() {
        let mut b = Bench::new(panel());
        b.panel.model.gains[3] = -7.0;
        b.click("preset");
        b.click("vocal");
        assert!(!b.panel.model.edited());
        b.click("preset");
        b.click("custom");
        assert_eq!(b.panel.model.gains[3], -7.0);
        assert_eq!(b.panel.model.preset.id, "bass");
    }

    #[test]
    fn the_welcome_comes_first() {
        let mut b = Bench::new(Panel::default());
        assert!(b.ctx.read_response(Id::unique("boost")).is_none());
        b.click("Quit");
        assert_eq!(std::mem::take(&mut b.panel.asks), [Ask::Quit]);
        assert!(!b.panel.model.welcomed);
        b.click("Continue");
        assert!(b.panel.model.welcomed && b.panel.model.on);
        assert_eq!(b.panel.model.settings(), ngboom_core::Settings::default());
        b.rect("boost");
    }

    #[test]
    fn problems_come_with_a_way_out() {
        let mut b = Bench::new(panel());
        for (status, button, ask) in [
            (
                Status::Blocked,
                "Open Privacy Settings",
                Ask::PrivacySettings,
            ),
            (Status::Blocked, "Try Again", Ask::Retry),
            (Status::Refused, "Copy Details", Ask::CopyDetails),
            (Status::Failed, "Start Again", Ask::Retry),
            (Status::Failed, "Copy Details", Ask::CopyDetails),
        ] {
            b.panel.live.status = status;
            b.frame(vec![]);
            b.click(button);
            assert_eq!(std::mem::take(&mut b.panel.asks), [ask], "{status:?}");
        }
        assert!(b.panel.model.on && !b.panel.active(), "no orange");
        b.panel.model.on = false;
        b.frame(vec![]);
        b.frame(vec![]);
        assert!(b.ctx.read_response(Id::unique("message")).is_none());
    }

    #[test]
    fn long_output_names_stop_before_the_switch() {
        let mut b = Bench::new(panel());
        b.panel.live.output = "Conference Room Bose QuietComfort Ultra Headphones".into();
        b.frame(vec![]);
        assert!(b.rect("status").right() < b.rect("power").left());
    }

    #[test]
    fn screen_readers_get_the_messages() {
        let mut b = Bench::new(panel());
        b.panel.model.boost_db = 9.0;
        b.panel.model.output_changed();
        b.panel.live.output = "Headphones".into();
        b.ctx.enable_accesskit();
        b.frame(vec![]);
        let tree = b.run(vec![]).platform_output.accesskit_update.unwrap();
        let live = |text: &str| {
            tree.nodes.iter().any(|(_, n)| {
                n.live() == Some(accesskit::Live::Polite)
                    && n.value().is_some_and(|v| v.contains(text))
            })
        };
        assert!(live("On, Headphones") && live("Boost was turned off"));
        let closed = tree
            .nodes
            .iter()
            .filter(|(_, n)| n.is_expanded() == Some(false));
        assert_eq!(closed.count(), 2);
    }

    #[test]
    fn comparing_lasts_only_while_held() {
        let mut b = Bench::new(Panel {
            equalizer_open: true,
            ..panel()
        });
        let at = b
            .ctx
            .read_response(Id::unique("Hold to compare"))
            .unwrap()
            .rect
            .center();
        b.pointer(at, true);
        b.frame(vec![]);
        assert!(b.panel.model.comparing);
        b.pointer(at, false);
        b.frame(vec![]);
        assert!(!b.panel.model.comparing);
    }

    #[test]
    fn the_boost_message_does_not_flicker() {
        let mut b = Bench::new(panel());
        for half_db in 0..=24 {
            b.panel.model.boost_db = half_db as f32 / 2.0;
            let (mut changes, mut last) = (0, b.height);
            for _ in 0..600 {
                b.frame(vec![]);
                changes += u32::from(b.height != last);
                last = b.height;
            }
            assert!(changes <= 1, "{changes} jumps in 30 seconds at {half_db}");
        }
        assert!(b.panel.held_back.on);
    }

    #[test]
    fn boost_is_shown_as_a_share_of_the_normal_maximum() {
        assert_eq!(
            [percent(0.0), percent(6.0), percent(24.0)],
            ["0%", "50%", "200%"]
        );
        assert_eq!(
            [decibels(-0.01), decibels(-3.0)],
            ["0.0 dB", "\u{2212}3.0 dB"]
        );
    }
}
