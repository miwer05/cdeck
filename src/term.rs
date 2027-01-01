//! Eingebettetes Terminal: Alacrittys Kern, gezeichnet und bedient mit egui.
use crate::lang::{tf};
use alacritty_terminal::event::{Event as TermEvent, EventListener, WindowSize};
use alacritty_terminal::event_loop::{EventLoop, EventLoopSender, Msg};
use alacritty_terminal::grid::{Dimensions, Scroll};
use alacritty_terminal::index::{Column, Line, Point, Side};
use alacritty_terminal::selection::{Selection, SelectionType};
use alacritty_terminal::sync::FairMutex;
use alacritty_terminal::term::cell::Flags;
use alacritty_terminal::term::{Config, Term, TermMode, viewport_to_point};
use alacritty_terminal::tty::{self, Options, Shell};
use alacritty_terminal::vte::ansi::{Color, CursorShape, NamedColor, Rgb};
use eframe::egui::{
    self, Align2, Color32, Event, EventFilter, FontFamily, FontId, Key, Modifiers, MouseWheelUnit, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2, ViewportCommand,
};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, OnceLock};

pub const BG: Color32 = Color32::from_rgb(18, 18, 18);
const FG: Color32 = Color32::from_rgb(216, 216, 216);
pub const BOLD: &str = "mono-bold";
const PALETTE: [u32; 16] = [
    0x1e1e1e, 0xd76973, 0xa3be8c, 0xebb478, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xd8d8d8, 0x6b6b6b, 0xe88791, 0xb9d3a3, 0xf5cc98, 0x9dbbd9, 0xcba6c5,
    0xa3d6e4, 0xffffff,
];

/// Nimmt Ereignisse des Terminals an. Antworten gehen direkt ans Programm,
/// damit es auch bei verdecktem Fenster nicht darauf wartet.
#[derive(Clone)]
struct Proxy {
    ctx: egui::Context,
    ui: Sender<TermEvent>,
    pty: Arc<OnceLock<EventLoopSender>>,
}

impl Proxy {
    fn reply(&self, s: String) {
        if let Some(p) = self.pty.get() {
            let _ = p.send(Msg::Input(s.into_bytes().into()));
        }
    }
}

impl EventListener for Proxy {
    fn send_event(&self, e: TermEvent) {
        match e {
            TermEvent::PtyWrite(s) => self.reply(s),
            TermEvent::ColorRequest(i, f) => {
                let c = resolve(i);
                self.reply(f(Rgb { r: c.r(), g: c.g(), b: c.b() }));
            }
            TermEvent::Wakeup => self.ctx.request_repaint(),
            e => {
                let _ = self.ui.send(e);
                self.ctx.request_repaint();
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
struct Size {
    cols: usize,
    rows: usize,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.rows
    }
    fn screen_lines(&self) -> usize {
        self.rows
    }
    fn columns(&self) -> usize {
        self.cols
    }
}

pub struct Pane {
    pub id: u64,
    pub label: String,
    /// Claude-Sitzung, die hier läuft oder zuletzt lief.
    pub session: Option<String>,
    pub editor: bool,
    /// Anmeldung oder Installation für die GitHub-Seite.
    pub github: bool,
    /// PID der fish bzw. des Editors.
    pub pid: u32,
    pub ended: bool,
    pub grab_focus: bool,
    term: Arc<FairMutex<Term<Proxy>>>,
    tx: EventLoopSender,
    events: Receiver<TermEvent>,
    size: Size,
    wheel: f32,
    /// Gedrückte Maustaste und letzte Zelle, solange das Programm die Maus nutzt.
    button: Option<u8>,
    cell: (usize, usize),
    focused: bool,
}

impl Drop for Pane {
    fn drop(&mut self) {
        // Beendet den Lese-Thread; der schließt das Terminal und schickt SIGHUP.
        let _ = self.tx.send(Msg::Shutdown);
    }
}

/// Zeichenkette als ein fish-Argument.
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\\', "\\\\").replace('\'', "\\'"))
}

impl Pane {
    pub fn new(ctx: &egui::Context, id: u64, label: String, program: &str, args: Vec<String>, cwd: &Path) -> Result<Self, String> {
        let size = Size { cols: 100, rows: 18 };
        let win = WindowSize { num_lines: size.rows as u16, num_cols: size.cols as u16, cell_width: 8, cell_height: 16 };
        let opts = Options {
            shell: Some(Shell::new(program.into(), args)),
            working_directory: Some(cwd.into()),
            ..Default::default()
        };
        let err = |e: std::io::Error| tf!("Cannot start {program}: {e}", "{program} lässt sich nicht starten: {e}");
        let pty = tty::new(&opts, win, id).map_err(err)?;
        let pid = pty.child().id();
        let (ui, events) = channel();
        let proxy = Proxy { ctx: ctx.clone(), ui, pty: Arc::default() };
        let term = Arc::new(FairMutex::new(Term::new(Config::default(), &size, proxy.clone())));
        let run = EventLoop::new(term.clone(), proxy.clone(), pty, false, false).map_err(err)?;
        let tx = run.channel();
        let _ = proxy.pty.set(tx.clone());
        run.spawn();
        Ok(Pane {
            id,
            label,
            session: None,
            editor: false,
            github: false,
            pid,
            ended: false,
            grab_focus: true,
            term,
            tx,
            events,
            size,
            wheel: 0.0,
            button: None,
            cell: (0, 0),
            focused: false,
        })
    }

    /// Hilfsprogramm statt einer Claude-Sitzung?
    pub fn aux(&self) -> bool {
        self.editor || self.github
    }

    fn write(&self, b: impl Into<Vec<u8>>) {
        let _ = self.tx.send(Msg::Input(b.into().into()));
    }

    /// Ereignisse abholen, auch wenn das Terminal gerade nicht zu sehen ist.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(e) = self.events.try_recv() {
            match e {
                TermEvent::ClipboardStore(_, s) => ctx.copy_text(s),
                TermEvent::Exit | TermEvent::ChildExit(_) => self.ended = true,
                _ => {}
            }
        }
    }

    fn paste(&self, s: &str, mode: TermMode) {
        if mode.contains(TermMode::BRACKETED_PASTE) {
            // Ohne ESC kann der Text das Einfügen nicht vorzeitig beenden.
            self.write(format!("\x1b[200~{}\x1b[201~", s.replace('\x1b', "")));
        } else {
            self.write(s.replace("\r\n", "\r").replace('\n', "\r"));
        }
    }

    pub fn show(&mut self, ui: &mut Ui, font_size: f32) {
        let (_, rect) = ui.allocate_space(ui.available_size());
        // Feste ID: Der Tastaturfokus bleibt, wenn das Terminal in einen anderen Bereich wandert.
        let resp = ui.interact(rect, egui::Id::unique(("terminal", self.id)), Sense::click_and_drag());
        let font = FontId::monospace(font_size);
        let bold = FontId::new(font_size, FontFamily::Name(BOLD.into()));
        // Über viele Zeichen gemessen, damit lange Zeilen nicht verrutschen.
        let m = ui.painter().layout_no_wrap("M".repeat(100), font.clone(), FG);
        let cell = Vec2::new(m.size().x / 100.0, m.size().y.ceil());
        let size = Size { cols: ((rect.width() / cell.x) as usize).max(2), rows: ((rect.height() / cell.y) as usize).max(1) };
        if size != self.size {
            self.size = size;
            self.term.lock().resize(size);
            let _ = self.tx.send(Msg::Resize(WindowSize {
                num_lines: size.rows as u16,
                num_cols: size.cols as u16,
                cell_width: cell.x as u16,
                cell_height: cell.y as u16,
            }));
        }

        if std::mem::take(&mut self.grab_focus) || resp.clicked() || resp.drag_started() {
            resp.request_focus();
        }
        let focus = resp.has_focus();
        if focus {
            let all = EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
            ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, all));
        }
        let mode = *self.term.lock().mode();
        if focus != self.focused {
            self.focused = focus;
            if mode.contains(TermMode::FOCUS_IN_OUT) {
                self.write(if focus { "\x1b[I" } else { "\x1b[O" });
            }
        }
        self.mouse(ui, &resp, rect, cell, mode);
        if focus {
            self.keyboard(ui, mode);
        }
        self.draw(ui, rect, cell, &font, &bold, focus);
    }

    fn keyboard(&mut self, ui: &Ui, mode: TermMode) {
        let (events, held) = ui.input(|i| (i.events.clone(), i.modifiers));
        let mut typed = false;
        for e in events {
            let out: Vec<u8> = match e {
                Event::Text(t) => {
                    let mut v = if held.alt { vec![0x1b] } else { vec![] };
                    v.extend(t.bytes());
                    v
                }
                Event::Ime(egui::ImeEvent::Commit(t)) => t.into_bytes(),
                // egui meldet Strg+C, Strg+X und Strg+V nur in dieser Form.
                Event::Copy => vec![3],
                Event::Cut => vec![24],
                // Claude Code holt sich das Bild bei Strg+V selbst.
                Event::PasteImage(_) => vec![22],
                Event::Paste(s) => {
                    self.paste(&s, mode);
                    typed = true;
                    continue;
                }
                Event::Key { key, pressed: true, modifiers, .. } => {
                    if modifiers.ctrl && modifiers.shift && key == Key::C {
                        if let Some(s) = self.term.lock().selection_to_string() {
                            ui.copy_text(s);
                        }
                        continue;
                    }
                    if modifiers.ctrl && modifiers.shift && key == Key::V {
                        ui.send_viewport_cmd(ViewportCommand::RequestPaste);
                        continue;
                    }
                    if modifiers.shift && matches!(key, Key::PageUp | Key::PageDown) {
                        self.term.lock().scroll_display(if key == Key::PageUp { Scroll::PageUp } else { Scroll::PageDown });
                        continue;
                    }
                    match key_bytes(key, modifiers, mode.contains(TermMode::APP_CURSOR)) {
                        Some(b) => b,
                        None => continue,
                    }
                }
                _ => continue,
            };
            typed = true;
            self.write(out);
        }
        if typed {
            let mut t = self.term.lock();
            t.selection = None;
            t.scroll_display(Scroll::Bottom);
        }
    }

    fn mouse(&mut self, ui: &Ui, resp: &egui::Response, rect: Rect, cell: Vec2, mode: TermMode) {
        let at = |p: Pos2| {
            let d = p - rect.min;
            let x = (d.x / cell.x).max(0.0);
            let col = (x as usize).min(self.size.cols - 1);
            let row = ((d.y / cell.y).max(0.0) as usize).min(self.size.rows - 1);
            (col, row, if x.fract() < 0.5 { Side::Left } else { Side::Right })
        };
        let (events, shift, pointer) = ui.input(|i| (i.events.clone(), i.modifiers.shift, i.pointer.latest_pos()));
        let report = mode.intersects(TermMode::MOUSE_MODE) && mode.contains(TermMode::SGR_MOUSE) && !shift;
        let hover = resp.contains_pointer();
        let sgr = |b: u8, c: (usize, usize), down: bool| format!("\x1b[<{b};{};{}{}", c.0 + 1, c.1 + 1, if down { 'M' } else { 'm' });

        for e in &events {
            match e {
                Event::MouseWheel { unit, delta, modifiers, .. } if hover && !modifiers.ctrl => {
                    self.wheel += match unit {
                        MouseWheelUnit::Line => delta.y * 3.0,
                        MouseWheelUnit::Point => delta.y / cell.y,
                        MouseWheelUnit::Page => delta.y * self.size.rows as f32,
                    };
                    let n = self.wheel.trunc() as i32;
                    self.wheel -= n as f32;
                    if n == 0 {
                        continue;
                    }
                    if report {
                        let (c, r, _) = at(pointer.unwrap_or(rect.min));
                        // Programme rollen je Meldung selbst mehrere Zeilen.
                        self.write(sgr(if n > 0 { 64 } else { 65 }, (c, r), true).repeat((n.unsigned_abs() as usize).div_ceil(3)));
                    } else if mode.contains(TermMode::ALT_SCREEN | TermMode::ALTERNATE_SCROLL) {
                        self.write(if n > 0 { "\x1bOA" } else { "\x1bOB" }.repeat(n.unsigned_abs() as usize));
                    } else {
                        self.term.lock().scroll_display(Scroll::Delta(n));
                    }
                }
                Event::PointerButton { pos, button, pressed, .. } if report || self.button.is_some() => {
                    let b = match button {
                        PointerButton::Primary => 0,
                        PointerButton::Middle => 1,
                        PointerButton::Secondary => 2,
                        _ => continue,
                    };
                    let (c, r, _) = at(*pos);
                    if *pressed && hover {
                        self.button = Some(b);
                        self.cell = (c, r);
                        self.write(sgr(b, (c, r), true));
                    } else if !*pressed && self.button.take().is_some() {
                        self.write(sgr(b, (c, r), false));
                    }
                }
                Event::PointerMoved(p) if report && (hover || self.button.is_some()) => {
                    let (c, r, _) = at(*p);
                    let wanted = mode.contains(TermMode::MOUSE_MOTION) || (mode.contains(TermMode::MOUSE_DRAG) && self.button.is_some());
                    if wanted && (c, r) != self.cell {
                        self.cell = (c, r);
                        self.write(sgr(32 + self.button.unwrap_or(3), (c, r), true));
                    }
                }
                Event::MiddleClickPaste { pos, text } if !report && hover && rect.contains(*pos) => self.paste(text, mode),
                _ => {}
            }
        }
        if report {
            return;
        }

        // Text markieren; beim Loslassen landet er in der Zwischenablage.
        let Some(p) = pointer else { return };
        let (c, r, side) = at(p);
        let mut t = self.term.lock();
        let point = |t: &Term<Proxy>, c, r| viewport_to_point(t.grid().display_offset(), Point::new(r, Column(c)));
        if resp.drag_started_by(PointerButton::Primary) {
            let (c, r, side) = at(ui.input(|i| i.pointer.press_origin()).unwrap_or(p));
            let start = point(&t, c, r);
            t.selection = Some(Selection::new(SelectionType::Simple, start, side));
        }
        if resp.dragged_by(PointerButton::Primary) {
            // Über den Rand hinaus gezogen: Verlauf mitrollen.
            if p.y < rect.top() {
                t.scroll_display(Scroll::Delta(1));
            } else if p.y > rect.bottom() {
                t.scroll_display(Scroll::Delta(-1));
            }
            let end = point(&t, c, r);
            if let Some(s) = &mut t.selection {
                s.update(end, side);
            }
        } else if resp.double_clicked() || resp.triple_clicked() {
            let ty = if resp.triple_clicked() { SelectionType::Lines } else { SelectionType::Semantic };
            let start = point(&t, c, r);
            t.selection = Some(Selection::new(ty, start, side));
        } else if resp.clicked() {
            t.selection = None;
        }
        if (resp.drag_stopped() || resp.double_clicked() || resp.triple_clicked())
            && let Some(s) = t.selection_to_string().filter(|s| !s.is_empty())
        {
            ui.copy_text(s);
        }
    }

    fn draw(&self, ui: &Ui, rect: Rect, cell: Vec2, font: &FontId, bold: &FontId, focus: bool) {
        let p = ui.painter().with_clip_rect(rect);
        p.rect_filled(rect, 0.0, BG);
        let t = self.term.lock();
        let c = t.renderable_content();
        let offset = c.display_offset as i32;
        let pos = |line: Line, col: usize| rect.min + Vec2::new(col as f32 * cell.x, (line.0 + offset) as f32 * cell.y);
        let color = |col: Color| match col {
            Color::Spec(r) => Color32::from_rgb(r.r, r.g, r.b),
            Color::Indexed(i) => c.colors[i as usize].map_or_else(|| resolve(i as usize), |r| Color32::from_rgb(r.r, r.g, r.b)),
            Color::Named(n) => c.colors[n].map_or_else(|| resolve(n as usize), |r| Color32::from_rgb(r.r, r.g, r.b)),
        };
        let block = focus && c.cursor.shape != CursorShape::Hidden;

        // Gleichartige ASCII-Zeichen gemeinsam setzen, alles andere zellgenau,
        // da Ersatzschriften andere Breiten haben.
        struct Run {
            at: Pos2,
            text: String,
            fg: Color32,
            bold: bool,
            next: (i32, usize),
        }
        let mut run: Option<Run> = None;
        let flush = |r: Option<Run>| {
            if let Some(r) = r
                && !r.text.trim().is_empty()
            {
                p.text(r.at, Align2::LEFT_TOP, r.text, if r.bold { bold.clone() } else { font.clone() }, r.fg);
            }
        };
        for i in c.display_iter {
            let (pt, fl) = (i.point, i.cell.flags);
            if fl.intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER) {
                continue;
            }
            let (mut fg, mut bg) = (color(i.cell.fg), color(i.cell.bg));
            if fl.contains(Flags::DIM) {
                fg = fg.lerp_to_gamma(bg, 0.4);
            }
            if fl.contains(Flags::INVERSE) {
                std::mem::swap(&mut fg, &mut bg);
            }
            if c.selection.is_some_and(|s| s.contains(pt)) {
                bg = Color32::from_rgb(62, 80, 100);
            }
            if block && pt == c.cursor.point && c.cursor.shape == CursorShape::Block {
                (fg, bg) = (BG, FG);
            }
            let at = pos(pt.line, pt.column.0);
            let w = if fl.contains(Flags::WIDE_CHAR) { 2.0 } else { 1.0 } * cell.x;
            if bg != BG {
                // Etwas breiter, damit zwischen den Zellen keine Fugen entstehen.
                p.rect_filled(Rect::from_min_size(at, Vec2::new(w + 0.3, cell.y)), 0.0, bg);
            }
            if fl.intersects(Flags::ALL_UNDERLINES) {
                p.hline(at.x..=at.x + w, at.y + cell.y - 1.5, Stroke::new(1.0, fg));
            }
            if fl.contains(Flags::STRIKEOUT) {
                p.hline(at.x..=at.x + w, at.y + cell.y * 0.55, Stroke::new(1.0, fg));
            }
            let ch = if fl.contains(Flags::HIDDEN) || i.cell.c.is_control() { ' ' } else { i.cell.c };
            let b = fl.contains(Flags::BOLD);
            let here = (pt.line.0, pt.column.0);
            if ch.is_ascii() {
                match &mut run {
                    Some(r) if r.next == here && r.bold == b && (r.fg == fg || ch == ' ') => {
                        r.text.push(ch);
                        r.next.1 += 1;
                    }
                    _ => flush(run.replace(Run { at, text: ch.into(), fg, bold: b, next: (here.0, here.1 + 1) })),
                }
            } else {
                flush(run.take());
                let mut s = String::from(ch);
                s.extend(i.cell.zerowidth().into_iter().flatten());
                p.text(at, Align2::LEFT_TOP, s, if b { bold.clone() } else { font.clone() }, fg);
            }
        }
        flush(run);

        let at = pos(c.cursor.point.line, c.cursor.point.column.0);
        match c.cursor.shape {
            CursorShape::Hidden => {}
            _ if !focus => drop(p.rect_stroke(Rect::from_min_size(at, cell), 0.0, Stroke::new(1.0, FG), StrokeKind::Inside)),
            CursorShape::Beam => drop(p.rect_filled(Rect::from_min_size(at, Vec2::new(1.5, cell.y)), 0.0, FG)),
            CursorShape::Underline => drop(p.rect_filled(Rect::from_min_size(at + Vec2::new(0.0, cell.y - 2.0), Vec2::new(cell.x, 2.0)), 0.0, FG)),
            _ => {}
        }
        if offset > 0 {
            let text = tf!("↑ {offset} lines", "↑ {offset} Zeilen");
            p.text(rect.right_top() + Vec2::new(-8.0, 4.0), Align2::RIGHT_TOP, text, FontId::proportional(12.0), Color32::from_rgb(136, 192, 208));
        }
    }

    /// Sichtbarer Text, für Tests.
    #[cfg(test)]
    fn text(&self) -> String {
        let t = self.term.lock();
        t.bounds_to_string(Point::new(Line(0), Column(0)), Point::new(t.bottommost_line(), t.last_column()))
    }
}

/// Farbe zu einer Nummer der 256er-Palette oder der benannten Farben darüber.
fn resolve(i: usize) -> Color32 {
    let hex = |n: u32| Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8);
    match i {
        0..16 => hex(PALETTE[i]),
        16..232 => {
            let (i, v) = (i - 16, |n: usize| if n == 0 { 0 } else { (55 + n * 40) as u8 });
            Color32::from_rgb(v(i / 36), v(i / 6 % 6), v(i % 6))
        }
        232..256 => Color32::from_gray((8 + (i - 232) * 10) as u8),
        _ if i == NamedColor::Background as usize => BG,
        _ if i == NamedColor::BrightForeground as usize => Color32::WHITE,
        _ if (NamedColor::DimBlack as usize..=NamedColor::DimWhite as usize).contains(&i) => {
            hex(PALETTE[i - NamedColor::DimBlack as usize]).lerp_to_gamma(BG, 0.4)
        }
        _ if i == NamedColor::DimForeground as usize => FG.lerp_to_gamma(BG, 0.4),
        _ => FG,
    }
}

/// Bytefolge für Sondertasten und Strg-Kombinationen; normaler Text kommt als Text-Ereignis.
fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let n = 1 + m.shift as u8 + 2 * m.alt as u8 + 4 * m.ctrl as u8;
    let letter = |c: char, ss3: bool| match (n, ss3) {
        (1, true) => format!("\x1bO{c}"),
        (1, false) => format!("\x1b[{c}"),
        _ => format!("\x1b[1;{n}{c}"),
    };
    let tilde = |k: u8| if n == 1 { format!("\x1b[{k}~") } else { format!("\x1b[{k};{n}~") };
    let s = match key {
        Key::ArrowUp => letter('A', app_cursor),
        Key::ArrowDown => letter('B', app_cursor),
        Key::ArrowRight => letter('C', app_cursor),
        Key::ArrowLeft => letter('D', app_cursor),
        Key::Home => letter('H', app_cursor),
        Key::End => letter('F', app_cursor),
        Key::Insert => tilde(2),
        Key::Delete => tilde(3),
        Key::PageUp => tilde(5),
        Key::PageDown => tilde(6),
        Key::F1 => letter('P', true),
        Key::F2 => letter('Q', true),
        Key::F3 => letter('R', true),
        Key::F4 => letter('S', true),
        Key::F5 => tilde(15),
        Key::F6 => tilde(17),
        Key::F7 => tilde(18),
        Key::F8 => tilde(19),
        Key::F9 => tilde(20),
        Key::F10 => tilde(21),
        Key::F11 => tilde(23),
        Key::F12 => tilde(24),
        // Umschalt+Enter und Alt+Enter: neue Zeile in Claude Code und fish.
        Key::Enter if m.shift || m.alt => "\x1b\r".into(),
        Key::Enter => "\r".into(),
        Key::Tab if m.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::Backspace if m.ctrl => "\x08".into(),
        Key::Backspace if m.alt => "\x1b\x7f".into(),
        Key::Backspace => "\x7f".into(),
        _ if m.ctrl => {
            let c = match key {
                Key::Space => 0,
                Key::OpenBracket => 0x1b,
                Key::Backslash => 0x1c,
                Key::CloseBracket => 0x1d,
                Key::Slash => 0x1f,
                k => match k.name().as_bytes() {
                    [c @ b'A'..=b'Z'] => c & 0x1f,
                    _ => return None,
                },
            };
            return Some(if m.alt { vec![0x1b, c] } else { vec![c] });
        }
        _ => return None,
    };
    Some(s.into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait(p: &Pane, want: &str) -> String {
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(10) {
            if p.text().contains(want) {
                break;
            }
            std::thread::sleep(Duration::from_millis(30));
        }
        p.text()
    }

    #[test]
    fn tasten() {
        let k = |k, m| String::from_utf8(key_bytes(k, m, false).unwrap()).unwrap();
        assert_eq!(k(Key::ArrowUp, Modifiers::NONE), "\x1b[A");
        assert_eq!(k(Key::ArrowLeft, Modifiers::CTRL), "\x1b[1;5D");
        assert_eq!(k(Key::D, Modifiers::CTRL), "\x04");
        assert_eq!(k(Key::Tab, Modifiers::SHIFT), "\x1b[Z");
        assert_eq!(key_bytes(Key::A, Modifiers::NONE, false), None);
    }

    /// Anführungszeichen, Backslash und `$` kommen unverändert durch fish,
    /// und nach dem Programm bleibt eine bedienbare fish zurück.
    #[test]
    fn fish_bleibt_nach_dem_programm_offen() {
        let text = r"it's \n $HOME (x); *";
        let cmd = format!("printf '<%s>\\n' {}", quote(text));
        let p = Pane::new(&egui::Context::default(), 1, String::new(), "fish", vec!["--no-config".into(), "-C".into(), cmd], Path::new("/tmp")).unwrap();
        let out = wait(&p, &format!("<{text}>"));
        assert!(out.contains(&format!("<{text}>")), "{out}");
        p.write("echo noch-$(math 20 + 22)\r");
        let out = wait(&p, "noch-42");
        assert!(out.contains("noch-42"), "{out}");
    }

    /// Ein Bild zeichnen und dabei Eingaben verarbeiten, wie im echten Fenster.
    fn frame(ctx: &egui::Context, p: &mut Pane, events: Vec<Event>, modifiers: Modifiers) -> Vec<String> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 400.0))),
            events: std::iter::once(Event::ModifiersChanged(modifiers)).chain(events).collect(),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| p.show(ui, 13.0));
        out.textures_delta.clear();
        let copied = |c| if let egui::OutputCommand::CopyText(s) = c { Some(s) } else { None };
        out.platform_output.commands.into_iter().filter_map(copied).collect()
    }

    #[test]
    fn strg_einfuegen_und_markieren() {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        let mono = fonts.families[&FontFamily::Monospace].clone();
        fonts.families.insert(FontFamily::Name(BOLD.into()), mono);
        ctx.set_fonts(fonts);
        let script = "stty raw -echo; printf '\\033[?2004hbereit'; exec cat -v".to_string();
        let mut p = Pane::new(&ctx, 2, String::new(), "sh", vec!["-c".into(), script], Path::new("/tmp")).unwrap();
        let key = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        wait(&p, "bereit");
        frame(&ctx, &mut p, vec![], Modifiers::NONE);
        frame(&ctx, &mut p, vec![], Modifiers::NONE);

        frame(&ctx, &mut p, vec![Event::Copy, Event::Cut], Modifiers::CTRL);
        frame(&ctx, &mut p, vec![key(Key::B, Modifiers::CTRL)], Modifiers::CTRL);
        frame(&ctx, &mut p, vec![key(Key::Tab, Modifiers::SHIFT)], Modifiers::SHIFT);
        frame(&ctx, &mut p, vec![Event::Text("x".into())], Modifiers::ALT);
        frame(&ctx, &mut p, vec![key(Key::Escape, Modifiers::NONE), Event::Text("Ä".into())], Modifiers::NONE);
        frame(&ctx, &mut p, vec![Event::Paste("ein\x1b fuegen".into())], Modifiers::NONE);
        let want = "^C^X^B^[[Z^[x^[M-CM-^D^[[200~ein fuegen^[[201~";
        let out = wait(&p, want);
        assert!(out.contains(want), "{out}");

        // „bereit“ mit der Maus markieren: landet in der Zwischenablage.
        let button = |x, pressed| Event::PointerButton { pos: Pos2::new(x, 8.0), button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        frame(&ctx, &mut p, vec![Event::PointerMoved(Pos2::new(1.0, 8.0))], Modifiers::NONE);
        frame(&ctx, &mut p, vec![button(1.0, true)], Modifiers::NONE);
        for x in [15.0, 30.0, 45.0] {
            frame(&ctx, &mut p, vec![Event::PointerMoved(Pos2::new(x, 8.0))], Modifiers::NONE);
        }
        let copied = frame(&ctx, &mut p, vec![button(45.0, false)], Modifiers::NONE);
        assert_eq!(copied, ["bereit"]);
    }
}
