//! Fensteroberfläche: links die Sitzungen, in der Mitte das Gespräch mit Claude.
//! Ein fish-Terminal gibt es nur noch auf Wunsch.
use crate::lang::{t, tf, tr};
use crate::app::{Act, App, DOCS, GITHUB, Input, MCP, Modal, PILLS, PLUGINS, Run, SESSIONS, SETUP, TABS, USAGE};
use crate::chat::{Log, Talk, Transcript};
use crate::chatui;
use crate::claude::{self, SETTINGS};
use crate::data::{self, Session, human};
use crate::extui::Ext;
use crate::github::{self, Outcome, Project, Status, Upload};
use crate::term::{BOLD, Pane, quote};
use eframe::egui::{
    self, Align, Button, CentralPanel, Color32, ComboBox, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Frame, Grid, Id, Key, Label, Layout,
    Margin, Panel, RichText, ScrollArea, Sense, Stroke, TextEdit, TextStyle, Ui, Vec2, ViewportBuilder, ViewportCommand,
    text::{LayoutJob, TextFormat},
};
use ratatui::crossterm::event::KeyCode;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
const BG: Color32 = rgb(24, 24, 24);
const SIDE: Color32 = rgb(20, 20, 20);
pub const BOX: Color32 = rgb(32, 32, 32);
pub const BUBBLE: Color32 = rgb(40, 40, 40);
pub const TEXT: Color32 = rgb(216, 216, 216);
pub const ACCENT: Color32 = rgb(136, 192, 208);
const BUTTON: Color32 = rgb(129, 161, 193);
pub const DIM: Color32 = rgb(140, 140, 140);
pub const LINE: Color32 = rgb(52, 52, 52);
const SELECT: Color32 = rgb(48, 48, 48);
pub const GREEN: Color32 = rgb(163, 190, 140);
pub const ORANGE: Color32 = rgb(235, 180, 120);
pub const RED: Color32 = rgb(215, 105, 115);

/// So viele Einträge eines Gesprächs sind zunächst zu sehen.
const SHOWN: usize = 120;

#[derive(Clone, PartialEq)]
enum View {
    Draft,
    Session(String),
    /// Laufendes Gespräch mit Claude.
    Talk(u64),
    Pane(u64),
}

enum GhMsg {
    Status(Status),
    Project(u64, Result<Project, String>),
    Uploaded(Result<Outcome, String>),
    SignedOut(Result<(), String>),
}

/// Zustand der GitHub-Seite.
struct GitHub {
    last: PathBuf,
    /// `None`: wird gerade geprüft.
    status: Option<Status>,
    dir: String,
    name: String,
    description: String,
    message: String,
    public: bool,
    /// Warnungen gelesen und bestätigt.
    accept: bool,
    project: Option<Result<Project, String>>,
    /// Nummer der letzten Prüfung; ältere Antworten zählen nicht.
    check: u64,
    checking: bool,
    uploading: bool,
    note: String,
    error: String,
    url: String,
    tx: Sender<GhMsg>,
    rx: Receiver<GhMsg>,
}

impl GitHub {
    fn new() -> Self {
        let (tx, rx) = channel();
        GitHub {
            last: PathBuf::new(),
            status: None,
            dir: String::new(),
            name: String::new(),
            description: String::new(),
            message: String::new(),
            public: false,
            accept: false,
            project: None,
            check: 0,
            checking: false,
            uploading: false,
            note: String::new(),
            error: String::new(),
            url: String::new(),
            tx,
            rx,
        }
    }

    fn spawn(&self, ctx: &egui::Context, f: impl FnOnce() -> GhMsg + Send + 'static) {
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    fn account(&self) -> Option<github::Account> {
        if let Some(Status::SignedIn(a)) = &self.status { Some(a.clone()) } else { None }
    }

    fn refresh(&mut self, ctx: &egui::Context) {
        self.status = None;
        self.spawn(ctx, || GhMsg::Status(github::status()));
    }

    /// Ordner geändert: Die alte Prüfung gilt nicht mehr.
    fn forget(&mut self) {
        self.check += 1;
        self.project = None;
        self.checking = false;
        self.accept = false;
        for s in [&mut self.note, &mut self.error, &mut self.url] {
            s.clear();
        }
    }

    fn inspect(&mut self, ctx: &egui::Context) {
        self.forget();
        self.checking = true;
        let (n, dir, acc) = (self.check, data::untilde(&self.dir), self.account());
        self.spawn(ctx, move || GhMsg::Project(n, github::inspect(&dir, acc.as_ref())));
    }

    fn open(&mut self, ctx: &egui::Context, dir: &Path) {
        if self.uploading {
            return;
        }
        self.dir = data::tilde(dir);
        // Erneutes Prüfen desselben Ordners behält die Eingaben.
        if self.last != dir {
            self.last = dir.into();
            self.name = github::suggest(dir);
            self.description.clear();
            self.message.clear();
            self.public = false;
        }
        self.inspect(ctx);
    }

    fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                GhMsg::Status(s) => {
                    let new = matches!(s, Status::SignedIn(_)) && self.status.as_ref() != Some(&s);
                    self.status = Some(s);
                    // Erst mit Konto ist bekannt, ob ein Projekt öffentlich ist.
                    if new && (self.checking || self.project.is_some()) && !self.uploading && self.url.is_empty() {
                        self.inspect(ctx);
                    }
                }
                GhMsg::Project(n, p) if n == self.check => {
                    self.checking = false;
                    self.project = Some(p);
                }
                GhMsg::Project(..) => {}
                GhMsg::Uploaded(r) => {
                    self.uploading = false;
                    self.accept = false;
                    match r {
                        Ok(Outcome::Done(url)) => {
                            self.forget();
                            self.url = url;
                        }
                        Ok(Outcome::Changed(p)) => {
                            self.project = Some(Ok(p));
                            self.note = t(
                                "The folder has changed since you checked it. Nothing was uploaded. Please look at the list again.",
                                "Der Ordner hat sich seit der Prüfung geändert. Nichts wurde hochgeladen. Bitte sieh dir die Liste noch einmal an.",
                            )
                            .into();
                        }
                        Err(e) => {
                            self.inspect(ctx);
                            self.error = e;
                        }
                    }
                }
                GhMsg::SignedOut(r) => {
                    if let Err(e) = r {
                        self.error = e;
                    }
                    self.refresh(ctx);
                }
            }
        }
    }
}

pub enum Part {
    Text(LayoutJob),
    Code(String),
}

pub struct Gui {
    app: App,
    view: View,
    panes: Vec<Pane>,
    talks: Vec<Talk>,
    next: u64,
    /// Terminal füllt die ganze Mitte; die Sitzungsliste bleibt.
    big: bool,
    dirs: Vec<String>,
    focus_draft: bool,
    /// Gespräch der gezeigten, hier nicht laufenden Sitzung.
    chat: Option<(Arc<Session>, Transcript)>,
    /// Gezeigte Einträge des Gesprächs.
    shown: usize,
    /// Angefangene Eingaben je Gespräch.
    inputs: HashMap<String, String>,
    focus_input: bool,
    /// Zuletzt gemeldete Befehle von Claude Code, auch für ruhende Sitzungen.
    commands: Vec<(String, String)>,
    /// Die nächste Sitzung im Terminal statt im Gespräch öffnen.
    in_terminal: bool,
    doc: Option<(PathBuf, Instant, Vec<Part>)>,
    last_live: Instant,
    close_ok: bool,
    gh: GitHub,
    gh_refresh: bool,
    ext: Ext,
}

pub fn run() -> Result<(), String> {
    // SAFETY: Hier läuft noch kein weiterer Thread.
    unsafe {
        // Aus Claude heraus gestartet, hielte sich Claude sonst für verschachtelt.
        std::env::remove_var("CLAUDECODE");
    }
    alacritty_terminal::tty::setup_env();
    std::thread::spawn(crate::extensions::tidy);
    let opts = eframe::NativeOptions {
        viewport: ViewportBuilder::default().with_title("cdeck").with_app_id("cdeck").with_inner_size([1240.0, 820.0]).with_min_inner_size([720.0, 460.0]),
        ..Default::default()
    };
    eframe::run_native(
        "cdeck",
        opts,
        Box::new(|cc| {
            style(&cc.egui_ctx);
            Ok(Box::new(Gui::new()))
        }),
    )
    .map_err(|e| tf!("Cannot open the window: {e}", "Fenster lässt sich nicht öffnen: {e}"))
}

/// Systemschrift über fontconfig; ohne Treffer bleiben die eingebauten.
fn system_font(pattern: &str) -> Option<FontData> {
    let out = Command::new("fc-match").args(["-f", "%{file}\n%{index}", pattern]).output().ok()?;
    let text = String::from_utf8(out.stdout).ok()?;
    let (file, index) = text.split_once('\n')?;
    let mut f = FontData::from_owned(std::fs::read(file).ok()?);
    // Die oberen Bits wählen bei fontconfig eine Variante variabler Schriften.
    f.index = index.trim().parse::<u32>().unwrap_or(0) & 0xffff;
    Some(f)
}

fn style(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let mono = fonts.families[&FontFamily::Monospace].clone();
    fonts.families.insert(FontFamily::Name(BOLD.into()), mono.clone());
    let prop = fonts.families[&FontFamily::Proportional].clone();
    fonts.families.insert(FontFamily::Name("bold".into()), prop);
    for (pattern, family) in [
        ("monospace", FontFamily::Monospace),
        ("monospace:bold", FontFamily::Name(BOLD.into())),
        ("sans-serif", FontFamily::Proportional),
        ("sans-serif:bold", FontFamily::Name("bold".into())),
    ] {
        if let Some(f) = system_font(pattern) {
            fonts.font_data.insert(pattern.into(), Arc::new(f));
            fonts.families.get_mut(&family).unwrap().insert(0, pattern.into());
        }
    }
    ctx.set_fonts(fonts);
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|s| {
        s.text_styles.insert(TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(TextStyle::Button, FontId::proportional(13.5));
        s.text_styles.insert(TextStyle::Small, FontId::proportional(12.0));
        s.text_styles.insert(TextStyle::Monospace, FontId::monospace(13.0));
        s.text_styles.insert(TextStyle::Heading, FontId::new(18.0, FontFamily::Name("bold".into())));
        s.spacing.button_padding = Vec2::new(10.0, 5.0);
        s.spacing.item_spacing = Vec2::new(8.0, 6.0);
        let v = &mut s.visuals;
        v.panel_fill = BG;
        v.window_fill = BOX;
        v.extreme_bg_color = rgb(28, 28, 28);
        v.window_stroke = Stroke::new(1.0, LINE);
        v.selection.bg_fill = rgb(62, 80, 100);
        v.hyperlink_color = ACCENT;
        for (w, fill, text) in [
            (&mut v.widgets.noninteractive, BG, TEXT),
            (&mut v.widgets.inactive, BUBBLE, TEXT),
            (&mut v.widgets.hovered, rgb(54, 54, 54), Color32::WHITE),
            (&mut v.widgets.active, rgb(64, 64, 64), Color32::WHITE),
            (&mut v.widgets.open, rgb(54, 54, 54), Color32::WHITE),
        ] {
            w.bg_fill = fill;
            w.weak_bg_fill = fill;
            w.fg_stroke = Stroke::new(1.0, text);
            w.bg_stroke = Stroke::new(1.0, LINE);
            w.corner_radius = CornerRadius::same(6);
        }
    });
}

pub fn dim(s: impl Into<String>) -> RichText {
    RichText::new(s).color(DIM).small()
}

pub fn primary(s: &str) -> Button<'static> {
    Button::new(RichText::new(s).color(Color32::BLACK)).fill(BUTTON)
}

fn title(ui: &mut Ui, t: &str, sub: &str) {
    ui.add(Label::new(RichText::new(t).heading().color(Color32::WHITE)).truncate());
    ui.add(Label::new(dim(sub)).truncate());
    ui.add_space(8.0);
}

/// Anklickbare Zeile mit Text links und kurzer Angabe rechts.
fn row(ui: &mut Ui, on: bool, dot: Option<(Color32, bool)>, text: &str, right: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 27.0), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, text));
    if !ui.is_rect_visible(r) {
        return resp;
    }
    let p = ui.painter();
    if on || resp.hovered() {
        p.rect_filled(r, 6.0, if on { SELECT } else { rgb(32, 32, 32) });
    }
    if let Some((c, full)) = dot {
        let at = r.left_center() + Vec2::new(11.0, 0.0);
        if full { p.circle_filled(at, 4.0, c) } else { p.circle_stroke(at, 3.5, Stroke::new(1.5, c)) };
    }
    let g = p.layout_no_wrap(right.into(), FontId::proportional(11.5), DIM);
    let rw = g.size().x;
    p.galley(r.right_center() - Vec2::new(rw + 8.0, g.size().y / 2.0), g, DIM);
    let mut job = LayoutJob::simple_singleline(text.into(), FontId::proportional(13.5), if on { Color32::WHITE } else { TEXT });
    job.wrap = egui::text::TextWrapping::truncate_at_width(r.width() - rw - 38.0);
    let g = p.layout_job(job);
    p.galley(r.left_center() + Vec2::new(22.0, -g.size().y / 2.0), g, TEXT);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Punkt in der Liste: orange = arbeitet, blau = Frage an dich, grün = bereit.
fn talk_dot(k: &Talk) -> (Color32, bool) {
    (if !k.asks.is_empty() { ACCENT } else if k.busy { ORANGE } else { GREEN }, true)
}

/// Einfaches Markdown: Überschriften, **fett**, `Code`, Codeblöcke und Tabellen.
pub fn markdown(text: &str) -> Vec<Part> {
    // `split`: nächste Codezeile beginnt einen neuen Kasten; `blank`: Leerzeilen vor weiterem Text.
    let (mut out, mut code, mut split, mut blank) = (vec![], false, false, 0);
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            code = !code;
            split = true;
            continue;
        }
        if code || l.trim_start().starts_with('|') {
            match out.last_mut() {
                Some(Part::Code(c)) if !split => *c += &format!("\n{l}"),
                _ => out.push(Part::Code(l.into())),
            }
            split = false;
            blank = 0;
            continue;
        }
        if l.trim().is_empty() {
            split = true;
            blank += 1;
            continue;
        }
        let head = l.trim_start_matches('#').starts_with(' ') && l.starts_with('#');
        let item = l.trim_start().strip_prefix("- ").or_else(|| l.trim_start().strip_prefix("* "));
        let bullet = item.map(|r| format!("{}•  {r}", " ".repeat(l.len() - l.trim_start().len())));
        let l = if head { l.trim_start_matches('#').trim_start() } else { bullet.as_deref().unwrap_or(l) };
        if !matches!(out.last(), Some(Part::Text(_))) {
            out.push(Part::Text(LayoutJob::default()));
        }
        let Some(Part::Text(job)) = out.last_mut() else { unreachable!() };
        let format = |strong: bool, mono: bool| TextFormat {
            font_id: match (mono, strong) {
                (true, _) => FontId::monospace(13.0),
                (_, true) => FontId::new(if head { 15.5 } else { 14.0 }, FontFamily::Name("bold".into())),
                _ => FontId::proportional(14.0),
            },
            color: if mono { ACCENT } else if strong { Color32::WHITE } else { TEXT },
            line_height: Some(20.0),
            ..Default::default()
        };
        if !job.text.is_empty() {
            job.append(&"\n".repeat(1 + blank), 0.0, format(false, false));
        }
        blank = 0;
        let (mut strong, mut mono, mut cur) = (head, false, String::new());
        let mut it = l.chars().peekable();
        while let Some(c) = it.next() {
            let bold = c == '*' && !mono && it.peek() == Some(&'*');
            if c == '`' || bold {
                job.append(&std::mem::take(&mut cur), 0.0, format(strong, mono));
                if bold {
                    it.next();
                    strong = !strong;
                } else {
                    mono = !mono;
                }
            } else {
                cur.push(c);
            }
        }
        job.append(&cur, 0.0, format(strong, mono));
    }
    for p in &mut out {
        if let Part::Code(c) = p
            && let Some(x) = table(c)
        {
            *c = x;
        }
    }
    out
}

/// Markdown-Tabelle mit ausgerichteten Spalten; `None`, wenn es keine ist.
fn table(s: &str) -> Option<String> {
    use unicode_width::UnicodeWidthStr;
    let rows: Vec<Vec<String>> = s.lines().map(|l| l.trim().trim_matches('|').split('|').map(|c| c.trim().replace("**", "").replace('`', "")).collect()).collect();
    let rule = |r: &Vec<String>| r.iter().all(|c| !c.is_empty() && c.chars().all(|c| c == '-' || c == ':'));
    if !s.lines().all(|l| l.trim_start().starts_with('|')) || !rows.get(1).is_some_and(rule) {
        return None;
    }
    let mut width = vec![0; rows.iter().map(Vec::len).max()?];
    for r in rows.iter().filter(|r| !rule(r)) {
        r.iter().enumerate().for_each(|(i, c)| width[i] = width[i].max(c.width()));
    }
    let line = |r: &Vec<String>| {
        if rule(r) {
            return width.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("──");
        }
        r.iter().enumerate().map(|(i, c)| format!("{c}{}", " ".repeat(width[i] - c.width()))).collect::<Vec<_>>().join("  ").trim_end().to_string()
    };
    Some(rows.iter().map(line).collect::<Vec<_>>().join("\n"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn tabelle() {
        assert_eq!(super::table("| a | `bb` |\n|---|:-:|\n| ccc | d |").unwrap(), "a    bb\n───────\nccc  d");
        assert!(super::table("| a | b |\nx").is_none() && super::table("|| oder ||").is_none());
    }
}

pub fn parts(ui: &mut Ui, parts: &[Part]) {
    for p in parts {
        match p {
            Part::Text(j) => drop(ui.add(Label::new(j.clone()).wrap())),
            Part::Code(c) => {
                Frame::new().fill(BOX).corner_radius(6).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(Label::new(RichText::new(c).monospace().color(TEXT)).wrap());
                });
            }
        }
    }
}

/// Läuft Prozess `pid` unterhalb von `root`?
fn below(mut pid: u32, root: u32) -> bool {
    for _ in 0..32 {
        if pid == root {
            return true;
        }
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return false };
        match stat.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().nth(1)).and_then(|p| p.parse().ok()) {
            Some(p) if p > 1 => pid = p,
            _ => return false,
        }
    }
    false
}

impl Gui {
    fn new() -> Self {
        Gui {
            app: App::new(),
            view: View::Draft,
            panes: vec![],
            talks: vec![],
            shown: SHOWN,
            inputs: HashMap::new(),
            focus_input: false,
            commands: vec![],
            in_terminal: false,
            next: 1,
            big: false,
            dirs: vec![],
            focus_draft: false,
            chat: None,
            doc: None,
            last_live: Instant::now(),
            close_ok: false,
            gh: GitHub::new(),
            gh_refresh: false,
            ext: Ext::new(),
        }
    }

    fn find(&self, id: &str) -> Option<Arc<Session>> {
        self.app.sessions.iter().find(|s| s.id == id).cloned()
    }

    fn pane(&self, id: u64) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }

    /// Läuft in diesem Terminal gerade Claude oder ein anderes Programm?
    fn running(&self, p: &Pane) -> bool {
        let busy = std::fs::read_to_string(format!("/proc/{0}/task/{0}/children", p.pid)).is_ok_and(|c| !c.trim().is_empty());
        busy || p.session.as_ref().and_then(|s| self.app.live.get(s)).is_some_and(|l| below(l.pid, p.pid))
    }

    /// Sitzung, die zur Ansicht gehört.
    fn current(&self) -> Option<Arc<Session>> {
        match &self.view {
            View::Draft => None,
            View::Session(id) => self.find(id),
            View::Talk(n) => self.find(self.talk(*n)?.session.as_ref()?),
            View::Pane(n) => self.find(self.pane(*n)?.session.as_ref()?),
        }
    }

    fn talk(&self, id: u64) -> Option<&Talk> {
        self.talks.iter().find(|k| k.id == id)
    }

    fn view_of(&self, id: &str) -> View {
        if let Some(k) = self.talks.iter().find(|k| k.session.as_deref() == Some(id)) {
            View::Talk(k.id)
        } else if let Some(p) = self.panes.iter().find(|p| p.session.as_deref() == Some(id)) {
            View::Pane(p.id)
        } else {
            View::Session(id.into())
        }
    }

    fn show(&mut self, v: View) {
        if self.view != v {
            self.view = v;
            self.shown = SHOWN;
        }
        self.focus_input = true;
        self.focus_pane();
    }

    fn show_session(&mut self, id: &str) {
        self.show(self.view_of(id));
    }

    fn focus_pane(&mut self) {
        if let View::Pane(n) = self.view
            && let Some(p) = self.panes.iter_mut().find(|p| p.id == n)
        {
            p.grab_focus = true;
        }
    }

    fn tab(&mut self, t: usize) {
        if self.app.tab != t {
            self.app.open_tab(t);
        }
    }

    /// Löst für die Sitzung dieselbe Aktion aus wie die Taste in der Terminal-Oberfläche.
    fn session_key(&mut self, s: &Session, k: char) {
        let Some(i) = self.app.visible().iter().position(|v| v.id == s.id) else {
            // Durch die Suche ausgeblendet: Suche aufheben, damit die Auswahl stimmt.
            self.app.search.clear();
            self.app.show_empty = true;
            if self.app.visible().iter().any(|v| v.id == s.id) {
                self.session_key(s, k);
            }
            return;
        };
        self.app.sel[SESSIONS] = i;
        self.app.draft = false;
        self.app.pills = [0; PILLS.len()];
        self.app.key(if k == '\n' { KeyCode::Enter } else { KeyCode::Char(k) }.into());
    }

    fn new_session(&mut self) {
        let dir = self.current().and_then(|s| s.cwd.clone()).filter(|d| d.is_dir()).unwrap_or_else(data::home);
        self.app.draft_dir = data::tilde(&dir);
        self.dirs = self.app.known_dirs();
        self.tab(SESSIONS);
        self.view = View::Draft;
        self.focus_draft = true;
    }

    fn start_draft(&mut self) {
        let cwd = data::untilde(&self.app.draft_dir);
        if !cwd.is_dir() {
            self.app.status = tf!("The folder {} does not exist.", "Der Ordner {} existiert nicht.", self.app.draft_dir);
            return;
        }
        if matches!(&self.app.compose, Input::Text { value, .. } if value.trim().is_empty()) {
            self.focus_draft = true;
            return;
        }
        self.app.status.clear();
        self.app.run = Some(Run::claude(self.app.extra_args(true), cwd));
        self.app.compose = Input::empty();
        self.app.pills = [0; PILLS.len()];
    }

    /// Startet Claude für ein Gespräch im Fenster.
    fn open_talk(&mut self, ctx: &egui::Context, run: Run) {
        let id = self.next;
        self.next += 1;
        // Der Text nach „--“ geht als erste Nachricht an Claude.
        let cut = run.args.iter().position(|a| a == "--").unwrap_or(run.args.len());
        let (args, text) = (&run.args[..cut], run.args.get(cut + 1));
        let from = if let [a, id, ..] = args && a == "--resume" { Some(id.clone()) } else { None };
        let fork = args.iter().any(|a| a == "--fork-session");
        let log = from.as_ref().and_then(|i| self.find(i)).map_or_else(Log::default, |s| Transcript::open(&s.path).log);
        let pills = std::array::from_fn(|i| {
            let p = &PILLS[i];
            let v = args.iter().position(|a| a == p.flag).and_then(|n| args.get(n + 1));
            v.and_then(|v| p.options.iter().position(|o| o == v)).unwrap_or(0)
        });
        match Talk::start(ctx, id, args, &run.cwd, log, from.filter(|_| !fork), pills) {
            Ok(mut k) => {
                if fork {
                    k.log.note(t("Copy. The original stays unchanged.", "Kopie. Das Original bleibt unverändert."), false);
                }
                if let Some(x) = text {
                    k.send(x);
                }
                self.panes.retain(|p| k.session.is_none() || p.session != k.session);
                self.talks.push(k);
                self.tab(SESSIONS);
                self.view = View::Talk(id);
                self.shown = SHOWN;
                self.focus_input = true;
            }
            Err(e) => self.app.modal = Some(Modal::Info { title: t("Error", "Fehler").into(), text: e }),
        }
    }

    fn poll_talks(&mut self, ctx: &egui::Context) {
        let mut ended = vec![];
        let focused = ctx.input(|i| i.focused);
        for k in &mut self.talks {
            k.poll();
            if !k.commands.is_empty() && self.commands != k.commands {
                self.commands = k.commands.clone();
            }
            if std::mem::take(&mut k.attention) && !focused {
                ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(egui::UserAttentionType::Informational));
            }
            if k.ended.is_some() {
                ended.push(k.id);
            }
        }
        for id in ended {
            let i = self.talks.iter().position(|k| k.id == id).unwrap();
            let mut k = self.talks.remove(i);
            let why = k.ended.take().unwrap_or_default();
            if !why.is_empty() {
                // Nichts Getipptes verlieren, wenn schon der Start scheitert.
                if let Some(x) = k.unsent() {
                    match &k.session {
                        Some(s) => drop(self.inputs.insert(s.clone(), x)),
                        None => {
                            self.app.draft_dir = data::tilde(&k.cwd);
                            self.app.compose = Input::Text { cursor: x.chars().count(), value: x };
                        }
                    }
                }
                self.app.modal = Some(Modal::Info { title: t("Claude has stopped", "Claude wurde beendet").into(), text: why });
            }
            if let (Some(x), Some(s)) = (self.inputs.remove(&format!("#{id}")), &k.session)
                && !x.is_empty()
            {
                self.inputs.insert(s.clone(), x);
            }
            let s = k.session.as_ref().and_then(|s| self.find(s));
            if self.view == View::Talk(id) {
                self.view = s.as_ref().map_or(View::Draft, |s| View::Session(s.id.clone()));
            }
            self.chat = None;
            // Der Prozess ist weg; erst danach darf die Sitzung woanders weitergehen.
            self.app.refresh();
            if let Some(s) = s.filter(|_| k.to_terminal) {
                self.in_terminal = true;
                self.session_key(&s, '\n');
            }
        }
    }

    /// Öffnet, was die Bedienung starten will: Claude im Gespräch, alles andere im Terminal.
    fn open_run(&mut self, ctx: &egui::Context, run: Run) {
        if run.program == claude::program() && !std::mem::take(&mut self.in_terminal) {
            return self.open_talk(ctx, run);
        }
        let id = self.next;
        self.next += 1;
        let editor = run.program != claude::program();
        let made = if editor {
            let label = run.args.last().map(|f| data::tilde(Path::new(f))).unwrap_or_default();
            Pane::new(ctx, id, label, &run.program, run.args, &run.cwd)
        } else {
            let cmd = std::iter::once(&run.program).chain(&run.args).map(|a| quote(a)).collect::<Vec<_>>().join(" ");
            let session = match &run.args[..] {
                [a, id, rest @ ..] if a == "--resume" && !rest.iter().any(|r| r == "--fork-session") => Some(id.clone()),
                _ => None,
            };
            // Die fish bleibt nach Claude offen.
            Pane::new(ctx, id, data::tilde(&run.cwd), "fish", vec!["-C".into(), cmd], &run.cwd).map(|mut p| {
                p.session = session;
                p
            })
        };
        match made {
            Ok(mut p) => {
                p.editor = editor;
                if editor {
                    self.panes.retain(|o| !o.editor);
                } else {
                    // Ein beendetes Terminal derselben Sitzung wird ersetzt.
                    self.panes.retain(|o| p.session.is_none() || o.session != p.session);
                    self.view = View::Pane(id);
                    self.tab(SESSIONS);
                }
                self.panes.push(p);
            }
            Err(text) => self.app.modal = Some(Modal::Info { title: t("Error", "Fehler").into(), text }),
        }
    }

    fn close_pane(&mut self, id: u64) {
        let Some(i) = self.panes.iter().position(|p| p.id == id) else { return };
        let p = self.panes.remove(i);
        if p.github {
            self.gh.status = None;
            self.gh_refresh = true;
        }
        if self.view == View::Pane(id) {
            self.view = match &p.session {
                Some(s) if self.find(s).is_some() => View::Session(s.clone()),
                _ => match self.app.visible().first() {
                    Some(s) => View::Session(s.id.clone()),
                    None => View::Draft,
                },
            };
            self.big = false;
        }
        self.app.refresh();
    }

    fn update(&mut self, ctx: &egui::Context) {
        let first = !self.app.loaded;
        self.app.tick();
        if first && self.app.loaded && self.view == View::Draft && self.panes.is_empty() && !self.focus_draft {
            match self.app.visible().first() {
                Some(s) => {
                    self.view = View::Session(s.id.clone());
                    self.focus_input = true;
                }
                None => self.new_session(),
            }
        }
        if self.last_live.elapsed() > Duration::from_millis(900) {
            self.last_live = Instant::now();
            // Neue, abgezweigte und mit /clear gewechselte Sitzungen ihrem Terminal zuordnen.
            for p in self.panes.iter_mut().filter(|p| !p.aux()) {
                if let Some(l) = self.app.live.values().find(|l| below(l.pid, p.pid)) {
                    p.session = Some(l.session_id.clone());
                }
            }
            // Eine andere Ansicht kann inzwischen zu einem Terminal gehören.
            if let View::Session(id) = &self.view
                && let Some(p) = self.panes.iter().find(|p| p.session.as_ref() == Some(id))
            {
                self.view = View::Pane(p.id);
            }
        }
        self.panes.iter_mut().for_each(|p| p.poll(ctx));
        self.poll_talks(ctx);
        for id in self.panes.iter().filter(|p| p.ended).map(|p| p.id).collect::<Vec<_>>() {
            self.close_pane(id);
        }
        if let Some(id) = self.app.close.take() {
            match self.talks.iter_mut().find(|k| k.id == id) {
                Some(k) => k.close(),
                None => self.close_pane(id),
            }
        }
        if let Some(run) = self.app.run.take() {
            self.open_run(ctx, run);
        }
        self.gh.poll(ctx);
        if let Some(id) = self.app.ext_remove.take() {
            self.ext.remove(ctx, id);
        }
        if let Some(d) = self.ext.poll() {
            self.new_session();
            self.app.draft_dir = data::tilde(&d);
            self.app.status = tf!("Project created: {}", "Projekt angelegt: {}", self.app.draft_dir);
        }
        if std::mem::take(&mut self.gh_refresh) {
            self.gh.refresh(ctx);
        }
        if std::mem::take(&mut self.app.logout)
            && let Some(a) = self.gh.account()
        {
            self.gh.status = None;
            self.gh.spawn(ctx, move || GhMsg::SignedOut(github::sign_out(&a)));
        }
        if ctx.input(|i| i.viewport().close_requested()) && !self.close_ok {
            let n = self.panes.iter().filter(|p| p.aux() || self.running(p)).count() + self.talks.iter().filter(|k| k.busy || k.tasks > 0).count();
            if n > 0 {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                self.app.modal = Some(Modal::Confirm {
                    text: tf!(
                        "Claude or another program is still working. Close anyway?\n\nConversations are saved and can be resumed. Anything Claude is doing right now stops.", "Claude oder ein anderes Programm arbeitet noch. Trotzdem schließen?\n\nGespräche bleiben gespeichert und lassen sich fortsetzen. Was Claude gerade tut, bricht ab.",
                    ),
                    yes: t("Close", "Schließen"),
                    act: Act::Quit,
                });
            }
        }
        if self.app.quit && !self.close_ok {
            self.close_ok = true;
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        ctx.request_repaint_after(Duration::from_millis(500));
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.spacing_mut().item_spacing.y = 2.0;
        if row(ui, self.app.tab == SESSIONS && self.view == View::Draft, None, t("+  New session", "+  Neue Sitzung"), "").clicked() {
            self.new_session();
        }
        ui.add_space(4.0);
        let search = TextEdit::singleline(&mut self.app.search).hint_text(t("Search", "Suchen")).margin(Margin::symmetric(10, 6)).desired_width(f32::INFINITY);
        ui.add(search);
        ui.add_space(4.0);

        Panel::bottom("nav").resizable(false).frame(Frame::new().inner_margin(Margin { top: 6, ..Default::default() })).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (i, name) in TABS.iter().enumerate().skip(1) {
                if row(ui, self.app.tab == i, None, tr(*name), "").clicked() {
                    self.tab(i);
                }
            }
            if row(ui, self.app.tab == GITHUB, None, "GitHub", "").clicked() {
                self.open_github(ui.ctx(), None);
            }
        });

        let cur = self.current().map(|s| s.id.clone());
        let home = self.app.tab == SESSIONS;
        let (mut open, mut show) = (None, None);
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let vis: Vec<Arc<Session>> = self.app.visible().into_iter().cloned().collect();
            // Terminals ohne (sichtbare) Sitzung, etwa ganz neue.
            let loose: Vec<&Pane> = self.panes.iter().filter(|p| !p.aux() && !vis.iter().any(|s| Some(&s.id) == p.session.as_ref())).collect();
            let fresh: Vec<&Talk> = self.talks.iter().filter(|k| !vis.iter().any(|s| Some(&s.id) == k.session.as_ref())).collect();
            if !loose.is_empty() || !fresh.is_empty() {
                ui.label(dim(t("  Open", "  Offen")));
            }
            for k in fresh {
                let name = k.session.as_ref().and_then(|s| self.find(s)).map_or_else(|| tf!("New in {}", "Neu in {}", data::tilde(&k.cwd)), |s| s.title());
                if row(ui, home && self.view == View::Talk(k.id), Some(talk_dot(k)), &name, "").clicked() {
                    open = Some(View::Talk(k.id));
                }
            }
            for p in loose {
                let name = p.session.as_ref().and_then(|s| self.find(s)).map_or_else(|| tf!("New in {}", "Neu in {}", p.label), |s| s.title());
                if row(ui, home && self.view == View::Pane(p.id), Some((GREEN, true)), &name, "").clicked() {
                    open = Some(View::Pane(p.id));
                }
            }
            let mut last = "";
            for s in &vis {
                let g = data::group(s.modified);
                if g != last {
                    ui.add_space(6.0);
                    ui.label(dim(format!("  {g}")));
                    last = g;
                }
                let here = self.panes.iter().any(|p| p.session.as_ref() == Some(&s.id));
                let talk = self.talks.iter().find(|k| k.session.as_ref() == Some(&s.id));
                let dot = if let Some(k) = talk { Some(talk_dot(k)) } else { match self.app.live.get(&s.id).map(|l| l.status.as_str()) {
                    Some("busy") => Some((ORANGE, here)),
                    Some(_) => Some((GREEN, here)),
                    None => here.then_some((DIM, true)),
                } };
                let r = row(ui, home && cur.as_ref() == Some(&s.id), dot, &s.title(), &data::ago_short(s.modified));
                if r.clicked() {
                    show = Some(s.id.clone());
                }
            }
            if vis.is_empty() {
                let t = match (self.app.loaded, self.app.search.is_empty()) {
                    (false, _) => t("  Reading sessions …", "  Lese Sitzungen …"),
                    (_, false) => t("  Nothing found", "  Nichts gefunden"),
                    _ => t("  No sessions yet", "  Noch keine Sitzungen"),
                };
                ui.label(dim(t));
            }
        });
        if let Some(v) = open {
            self.tab(SESSIONS);
            self.show(v);
        }
        if let Some(id) = show {
            self.tab(SESSIONS);
            self.show_session(&id);
        }
    }

    fn terminal(&mut self, ui: &mut Ui, id: u64) {
        let Some(p) = self.pane(id) else { return };
        let (editor, github, running, session) = (p.editor, p.github, self.running(p), p.session.clone());
        let label = if github { p.label.clone() } else if editor { format!("Editor · {}", p.label) } else { format!("fish · {}", p.label) };
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button(t("Close", "Schließen")).clicked() {
                    if !github && (editor || running) {
                        self.app.modal = Some(Modal::Confirm {
                            text: if editor {
                                t("Close the editor?\n\nUnsaved changes will be lost.", "Editor schließen?\n\nNicht gespeicherte Änderungen gehen verloren.").into()
                            } else {
                                t("Claude or another program is still running here. Close the terminal?\n\nThe conversation is saved and can be resumed.", "Hier läuft noch Claude oder ein anderes Programm. Terminal schließen?\n\nDas Gespräch bleibt gespeichert und lässt sich fortsetzen.").into()
                            },
                            yes: t("Close", "Schließen"),
                            act: Act::Close(id),
                        });
                    } else {
                        self.app.close = Some(id);
                    }
                }
                if ui.button(if self.big { t("Shrink", "Verkleinern") } else { t("Enlarge", "Vergrößern") }).clicked() {
                    self.big = !self.big;
                    self.focus_pane();
                }
                if !editor && !github && !running {
                    if let Some(s) = session.and_then(|s| self.find(&s)).filter(|s| !self.app.live.contains_key(&s.id))
                        && ui.button(t("Restart Claude", "Claude neu starten")).clicked()
                    {
                        self.session_key(&s, '\n');
                    }
                }
                ui.with_layout(Layout::left_to_right(Align::Center), |ui| ui.add(Label::new(dim(label)).truncate()));
            });
        });
        if let Some(p) = self.panes.iter_mut().find(|p| p.id == id) {
            p.show(ui, 13.0);
        }
    }

    fn sessions(&mut self, ui: &mut Ui) {
        if self.view == View::Draft {
            return self.draft(ui);
        }
        let s = self.current();
        let pane = if let View::Pane(n) = self.view { Some(n) } else { None };
        let term_frame = Frame::new().fill(crate::term::BG).inner_margin(Margin::symmetric(12, 8));
        if let Some(n) = pane {
            // Ohne Gespräch gehört der Platz dem Terminal.
            if self.big || s.is_none() {
                CentralPanel::default().frame(term_frame).show(ui, |ui| self.terminal(ui, n));
                return;
            }
            let max = (ui.available_height() - 140.0).max(160.0);
            Panel::bottom("terminal").resizable(true).default_size(360.0).min_size(140.0).max_size(max).frame(term_frame).show(ui, |ui| self.terminal(ui, n));
        } else {
            self.input(ui, s.as_ref());
        }
        CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin { left: 24, right: 12, top: 16, bottom: 0 })).show(ui, |ui| {
            if s.is_none() && !matches!(self.view, View::Talk(_)) {
                ui.label(dim(if self.app.loaded { t("No session selected.", "Keine Sitzung ausgewählt.") } else { t("Reading sessions …", "Lese Sitzungen …") }));
                return;
            }
            self.head(ui, s.as_ref());
            self.chat(ui, s);
        });
    }

    /// Unterer Bereich: Rückfragen von Claude und das Eingabefeld.
    fn input(&mut self, ui: &mut Ui, s: Option<&Arc<Session>>) {
        let talk = if let View::Talk(n) = self.view { self.talks.iter_mut().find(|k| k.id == n) } else { None };
        let (key, elsewhere) = match (&talk, s) {
            (Some(k), _) => (format!("#{}", k.id), false),
            (None, Some(s)) => (s.id.clone(), self.app.live.contains_key(&s.id)),
            _ => return,
        };
        let text = self.inputs.entry(key).or_default();
        // Hineingezogene Dateien als Verweis einfügen.
        for f in ui.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).filter(|p| !p.as_os_str().is_empty()).collect::<Vec<PathBuf>>()) {
            if !text.is_empty() && !text.ends_with(char::is_whitespace) {
                text.push(' ');
            }
            let f = f.display().to_string();
            *text += &if f.contains(' ') { format!("@\"{f}\" ") } else { format!("@{f} ") };
            self.focus_input = true;
        }
        let (mut fork, mut start) = (false, false);
        let half = ui.available_height() * 0.45;
        Panel::bottom("eingabe").resizable(false).show_separator_line(false).frame(Frame::new().fill(BG).inner_margin(Margin { left: 24, right: 24, top: 6, bottom: 14 })).show(ui, |ui| ui.vertical(|ui| {
            ui.set_width(ui.available_width().min(860.0));
            if let Some(k) = talk {
                chatui::status(ui, k);
                let (more, cwd) = (k.asks.len().saturating_sub(1), k.cwd.clone());
                if let Some(a) = k.asks.front_mut()
                    && let Some(a) = chatui::ask(ui, a, more, &cwd, half)
                {
                    k.answer(a);
                    self.focus_input = true;
                }
                if k.closing {
                    return;
                }
                let r = chatui::composer(ui, text, &k.pills, &k.commands, k.busy, &mut self.focus_input);
                if let Some((i, n)) = r.pill {
                    k.choose(i, n);
                }
                if r.stop {
                    k.interrupt();
                }
                if r.send {
                    k.send(&std::mem::take(text));
                }
            } else if elsewhere {
                ui.horizontal(|ui| {
                    ui.label(dim(t("This session is running in another terminal.", "Diese Sitzung läuft in einem anderen Terminal.")));
                    fork = ui.button(t("Continue in a copy", "In einer Kopie weitermachen")).clicked();
                });
            } else {
                let r = chatui::composer(ui, text, &self.app.pills, &self.commands, false, &mut self.focus_input);
                if let Some((i, n)) = r.pill {
                    self.app.pills[i] = n;
                }
                start = r.send;
            }
        }));
        let Some(s) = s.cloned() else { return };
        if fork {
            self.session_key(&s, 'f');
        } else if start {
            let cwd = s.cwd.clone().unwrap_or_else(data::home);
            if !cwd.is_dir() {
                self.app.status = tf!("The folder {} no longer exists.", "Der Ordner {} existiert nicht mehr.", data::tilde(&cwd));
                return;
            }
            let mut args = vec!["--resume".into(), s.id.clone()];
            args.extend(self.app.extra_args(false));
            args.extend(["--".into(), self.inputs.remove(&s.id).unwrap_or_default()]);
            self.app.run = Some(Run::claude(args, cwd));
            self.app.pills = [0; PILLS.len()];
        }
    }

    /// Titel und Knöpfe über dem Gespräch.
    fn head(&mut self, ui: &mut Ui, s: Option<&Arc<Session>>) {
        let talk = if let View::Talk(n) = self.view { self.talk(n) } else { None };
        let open = talk.map(|k| (k.id, k.busy || k.tasks > 0, k.closing));
        let cwd = talk.map(|k| k.cwd.clone()).or_else(|| s.and_then(|s| s.cwd.clone())).filter(|d| d.is_dir());
        let model = talk.and_then(|k| k.log.model.clone()).or_else(|| s.and_then(|s| s.model.clone()));
        let pane = matches!(self.view, View::Pane(_));
        let live = s.and_then(|s| self.app.live.get(&s.id)).cloned();
        ui.horizontal(|ui| {
            ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
                if let Some((id, busy, closing)) = open {
                    if ui.add_enabled(!closing, Button::new(t("End", "Beenden"))).on_hover_text(t("Ends Claude here. The conversation is saved.", "Beendet Claude hier. Das Gespräch bleibt gespeichert.")).clicked() {
                        if busy {
                            self.app.modal = Some(Modal::Confirm {
                                text: t("Claude is still working. End it anyway?\n\nThe conversation is saved, the current step stops.", "Claude arbeitet noch. Trotzdem beenden?\n\nDas Gespräch bleibt gespeichert, der laufende Schritt bricht ab.").into(),
                                yes: t("End", "Beenden"),
                                act: Act::Close(id),
                            });
                        } else {
                            self.app.close = Some(id);
                        }
                    }
                } else if let Some(s) = s {
                    if live.is_none() && ui.button(t("Delete", "Löschen")).clicked() {
                        self.session_key(s, 'd');
                    }
                    if live.as_ref().is_some_and(|l| l.kind != "interactive") && ui.button(t("Stop", "Beenden")).clicked() {
                        self.session_key(s, 's');
                    }
                }
                if let Some(s) = s {
                    let idle = open.is_none_or(|(_, busy, closing)| !busy && !closing);
                    if (open.is_some() || live.is_none())
                        && !pane
                        && ui.add_enabled(idle, Button::new("Terminal")).on_hover_text(t("Open this session in the built-in fish terminal instead", "Diese Sitzung stattdessen im eingebauten fish-Terminal öffnen")).clicked()
                    {
                        match open.and_then(|(id, ..)| self.talks.iter_mut().find(|k| k.id == id)) {
                            Some(k) => {
                                k.to_terminal = true;
                                k.close();
                            }
                            None => {
                                self.in_terminal = true;
                                self.session_key(s, '\n');
                            }
                        }
                    }
                    if ui.button(t("Fork", "Abzweigen")).on_hover_text(t("Continue in a copy of this session", "In einer Kopie dieser Sitzung weitermachen")).clicked() {
                        self.session_key(s, 'f');
                    }
                }
                if let Some(d) = &cwd
                    && ui.button("GitHub").on_hover_text(t("Upload this session's folder to GitHub", "Den Ordner dieser Sitzung auf GitHub hochladen")).clicked()
                {
                    self.open_github(ui.ctx(), Some(d.clone()));
                }
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    let Some(s) = s else {
                        let d = cwd.as_deref().map(data::tilde).unwrap_or_default();
                        let sub = std::iter::once(d).chain(model).collect::<Vec<_>>().join(" · ");
                        return title(ui, t("New session", "Neue Sitzung"), &sub);
                    };
                    let mut sub = vec![s.dir() + &s.branch.as_ref().map(|b| format!(" ({b})")).unwrap_or_default()];
                    if open.is_none()
                        && !pane
                        && let Some(l) = &live
                    {
                        let st = if l.status == "busy" { t("working", "arbeitet") } else { t("waiting for you", "wartet auf dich") };
                        sub.insert(0, tf!("{st}, in another terminal", "{st}, in einem anderen Terminal"));
                    }
                    sub.extend(model);
                    sub.push(format!("{} {}", s.prompts, if s.prompts == 1 { t("prompt", "Eingabe") } else { t("prompts", "Eingaben") }));
                    sub.push(tf!("{} output tokens", "{} Tokens Ausgabe", human(s.usage().output)));
                    title(ui, &s.title(), &sub.join(" · "));
                });
            });
        });
    }

    fn chat(&mut self, ui: &mut Ui, s: Option<Arc<Session>>) {
        let talk = if let View::Talk(n) = self.view { self.talks.iter_mut().find(|k| k.id == n) } else { None };
        let asked: Vec<String> = talk.iter().flat_map(|k| k.asks.iter().map(|a| a.call.clone())).collect();
        let (salt, log, stream, cwd, live) = match (talk, s) {
            (Some(k), _) => (format!("#{}", k.id), &mut k.log, k.stream.as_str(), k.cwd.clone(), k.busy),
            (None, Some(s)) => {
                match &mut self.chat {
                    Some((o, _)) if Arc::ptr_eq(o, &s) => {}
                    // Dieselbe Sitzung ist gewachsen, etwa in einem anderen Terminal.
                    Some((o, x)) if o.id == s.id => {
                        x.read();
                        *o = s.clone();
                    }
                    c => *c = Some((s.clone(), Transcript::open(&s.path))),
                }
                let busy = self.app.live.get(&s.id).is_some_and(|l| l.status == "busy");
                (s.id.clone(), &mut self.chat.as_mut().unwrap().1.log, "", s.cwd.clone().unwrap_or_default(), busy)
            }
            _ => return,
        };
        let shown = &mut self.shown;
        ScrollArea::vertical().id_salt(salt).auto_shrink(false).stick_to_bottom(true).show(ui, |ui| {
            ui.set_max_width((ui.available_width() - 12.0).min(860.0));
            ui.spacing_mut().item_spacing.y = 10.0;
            chatui::log(ui, log, stream, &cwd, live, &asked, shown);
            ui.add_space(12.0);
        });
    }

    fn draft(&mut self, ui: &mut Ui) {
        let mut go = false;
        CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(24)).show(ui, |ui| {
            let w = ui.available_width().min(700.0);
            ui.add_space(ui.available_height() * 0.18);
            ui.horizontal(|ui| {
                ui.add_space((ui.available_width() - w) / 2.0);
                ui.vertical(|ui| {
                    ui.set_width(w);
                    ui.label(RichText::new(t("What should Claude do?", "Was soll Claude tun?")).heading().color(Color32::WHITE));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.label(t("Folder", "Ordner"));
                        ui.add(TextEdit::singleline(&mut self.app.draft_dir).margin(Margin::symmetric(10, 6)).desired_width(w - 190.0));
                        ui.menu_button(t("Choose", "Auswählen"), |ui| {
                            ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                                for d in &self.dirs {
                                    if ui.button(d).clicked() {
                                        self.app.draft_dir = d.clone();
                                        ui.close();
                                    }
                                }
                            });
                        });
                    });
                    ui.add_space(4.0);
                    if let Input::Text { value, .. } = &mut self.app.compose {
                        let r = ui.add(
                            TextEdit::multiline(value)
                                .hint_text(t("Describe the task. Enter starts, Shift+Enter adds a line.", "Aufgabe beschreiben. Enter startet, Umschalt+Enter macht eine neue Zeile."))
                                .return_key(egui::KeyboardShortcut::new(egui::Modifiers::SHIFT, Key::Enter))
                                .margin(Margin::same(12))
                                .desired_rows(5)
                                .desired_width(f32::INFINITY),
                        );
                        if std::mem::take(&mut self.focus_draft) {
                            r.request_focus();
                        }
                        go = r.has_focus() && ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if let Some((i, n)) = chatui::pills(ui, &self.app.pills) {
                            self.app.pills[i] = n;
                        }
                        go |= ui.add(primary(t("Start", "Starten"))).clicked();
                    });
                });
            });
        });
        if go {
            self.start_draft();
        }
    }

    fn usage(&mut self, ui: &mut Ui) {
        title(ui, t("Usage", "Verbrauch"), t("On this computer, from the saved sessions", "Auf diesem Rechner, aus den gespeicherten Sitzungen"));
        let st = &self.app.stats;
        let all = &st.total;
        ui.label(tf!(
            "{} tokens in total: {} output, {} new input, {} from cache", "{} Tokens gesamt, davon {} Ausgabe, {} neue Eingabe, {} aus dem Cache",
            human(all.input + all.output + all.cache_write + all.cache_read),
            human(all.output),
            human(all.input + all.cache_write),
            human(all.cache_read)
        ));
        if st.cost_sessions > 0 {
            ui.label(tf!(
                "${:.2} at API prices, recorded by Claude Code for {} of {} sessions. Not a bill.", "{:.2} $ zu API-Preisen, von Claude Code erfasst für {} von {} Sitzungen. Kein Rechnungsbetrag.",
                st.cost,
                st.cost_sessions,
                self.app.sessions.len()
            ));
        }
        ui.add_space(12.0);
        ui.label(RichText::new(t("Output tokens per day", "Ausgabe-Tokens pro Tag")).color(ACCENT));
        let today = chrono::Local::now().date_naive();
        let days: Vec<_> = (0..14).rev().map(|d| today - chrono::Duration::days(d)).map(|d| (d, st.days.get(&d).map_or(0, |u| u.output))).collect();
        let max = days.iter().map(|d| d.1).max().unwrap_or(0).max(1);
        for (d, n) in days {
            ui.horizontal(|ui| {
                ui.add_sized([50.0, 16.0], Label::new(dim(d.format("%d.%m.").to_string())));
                let w = (ui.available_width() - 90.0).min(620.0) * n as f32 / max as f32;
                let (r, _) = ui.allocate_exact_size(Vec2::new(w.max(1.0), 14.0), Sense::hover());
                ui.painter().rect_filled(r, 3.0, if n == 0 { LINE } else { ACCENT });
                ui.label(dim(human(n)));
            });
        }
        ui.add_space(14.0);
        Grid::new("modelle").num_columns(5).spacing([28.0, 6.0]).show(ui, |ui| {
            for h in [t("Model", "Modell"), t("Replies", "Antworten"), t("Output", "Ausgabe"), t("Input", "Eingabe"), "Cache"] {
                ui.label(RichText::new(h).color(ACCENT));
            }
            ui.end_row();
            for (m, u, n) in &st.models {
                for c in [m.clone(), n.to_string(), human(u.output), human(u.input + u.cache_write), human(u.cache_read)] {
                    ui.label(c);
                }
                ui.end_row();
            }
        });
    }

    fn mcp(&mut self, ui: &mut Ui) {
        title(ui, t("MCP servers", "MCP-Server"), t("Extra tools Claude can use", "Werkzeuge, die Claude zusätzlich nutzen kann"));
        let mut key = None;
        ui.horizontal(|ui| {
            if ui.add(primary(t("Add", "Hinzufügen"))).clicked() {
                key = Some(KeyCode::Char('h'));
            }
            if ui.add_enabled(self.app.busy == 0, Button::new(t("Reload", "Neu laden"))).clicked() {
                key = Some(KeyCode::F(5));
            }
        });
        ui.add_space(8.0);
        match &self.app.mcp {
            None => drop(ui.label(dim(t("Checking connections …", "Prüfe Verbindungen …")))),
            Some(Err(e)) => drop(ui.label(e)),
            Some(Ok(l)) if l.is_empty() => drop(ui.label(t("No MCP servers set up.", "Keine MCP-Server eingerichtet."))),
            Some(Ok(l)) => {
                for (i, m) in l.iter().enumerate() {
                    card(ui, |ui| {
                        let c = if m.status.contains(['✔', '✓']) { GREEN } else if m.status.contains(['✘', '✗']) { RED } else { ACCENT };
                        // Diese Server verwaltet claude.ai bzw. ihr Plugin.
                        if !m.name.starts_with("claude.ai ") && !m.name.starts_with("plugin:") && ui.button(t("Remove", "Entfernen")).clicked() {
                            self.app.sel[MCP] = i;
                            key = Some(KeyCode::Char('d'));
                        }
                        ui.label(RichText::new(&m.status).color(c).small());
                        two_lines(ui, &m.name, &m.target);
                    });
                }
            }
        }
        if let Some(k) = key {
            self.app.key(k.into());
        }
    }

    fn plugins(&mut self, ui: &mut Ui) {
        title(ui, "Plugins", t("Extensions for Claude Code", "Erweiterungen für Claude Code"));
        let mut key = None;
        ui.horizontal(|ui| {
            if ui.add(primary(t("Install", "Installieren"))).clicked() {
                key = Some(KeyCode::Char('i'));
            }
            if ui.add_enabled(self.app.busy == 0, Button::new(t("Reload", "Neu laden"))).clicked() {
                key = Some(KeyCode::F(5));
            }
            ui.checkbox(&mut self.app.show_builtin, t("Show built-in", "Eingebaute zeigen"));
        });
        ui.add_space(8.0);
        match &self.app.plugins {
            None => drop(ui.label(dim(t("Reading plugins …", "Lese Plugins …")))),
            Some(Err(e)) => drop(ui.label(e)),
            _ => {
                let l: Vec<_> = self.app.visible_plugins().into_iter().cloned().collect();
                if l.is_empty() {
                    ui.label(t("No plugins of your own installed.", "Keine eigenen Plugins installiert."));
                }
                for (i, p) in l.iter().enumerate() {
                    card(ui, |ui| {
                        if !p.builtin() && ui.button(t("Remove", "Entfernen")).clicked() {
                            self.app.sel[PLUGINS] = i;
                            key = Some(KeyCode::Char('d'));
                        }
                        let (mut on, label) = (p.enabled, if p.enabled { t("on", "an") } else { t("off", "aus") });
                        if ui.add_enabled(self.app.busy == 0, egui::Checkbox::new(&mut on, label)).clicked() {
                            self.app.sel[PLUGINS] = i;
                            key = Some(KeyCode::Enter);
                        }
                        let origin = if p.builtin() { t("built-in", "eingebaut").into() } else { format!("{} {} ({})", p.id, p.version, p.scope) };
                        two_lines(ui, p.display_name.as_ref().unwrap_or(&p.id), &format!("{origin}  {}", p.summary.as_deref().unwrap_or("")));
                    });
                }
            }
        }
        if let Some(k) = key {
            self.app.key(k.into());
        }
    }

    fn setup(&mut self, ui: &mut Ui) {
        title(ui, t("Settings", "Einstellungen"), &data::tilde(&claude::settings_path()));
        if ui.button(t("Edit file", "Datei bearbeiten")).clicked() {
            self.app.edit(claude::settings_path());
        }
        ui.add_space(8.0);
        card(ui, |ui| {
            let now = crate::lang::german();
            ComboBox::from_id_salt("sprache").width(170.0).selected_text(if now { "Deutsch" } else { "English" }).show_ui(ui, |ui| {
                for (german, name) in [(false, "English"), (true, "Deutsch")] {
                    if ui.selectable_label(now == german, name).clicked() && now != german {
                        if let Err(e) = crate::lang::save(german) {
                            self.app.status = e;
                        }
                        // Gruppennamen und Ähnliches neu bilden.
                        self.app.refresh();
                        self.doc = None;
                    }
                }
            });
            two_lines(ui, t("Language of cdeck", "Sprache von cdeck"), "English, Deutsch");
        });
        ui.add_space(8.0);
        self.ext.show(ui, &mut self.app);
        ui.add_space(8.0);
        ui.label(RichText::new("Claude Code").color(ACCENT));
        let m = match &self.app.settings {
            Ok(m) => m.clone(),
            Err(e) => return drop(ui.label(RichText::new(e).color(RED))),
        };
        for (i, s) in SETTINGS.iter().enumerate() {
            let cur = claude::get(&m, s.key).cloned();
            card(ui, |ui| {
                if let Some(mut opts) = s.options() {
                    // Selbst eingetragene Werte (z. B. voller Modellname) bleiben wählbar.
                    if !opts.contains(&cur) {
                        opts.push(cur.clone());
                    }
                    ComboBox::from_id_salt(s.key).width(170.0).selected_text(claude::show(cur.as_ref())).show_ui(ui, |ui| {
                        for o in opts {
                            if ui.selectable_label(o == cur, claude::show(o.as_ref())).clicked() && o != cur {
                                self.app.save_setting(i, o);
                            }
                        }
                    });
                } else if ui.add(Button::new(claude::show(cur.as_ref())).min_size(Vec2::new(170.0, 0.0))).clicked() {
                    self.app.sel[SETUP] = i;
                    self.app.key(KeyCode::Enter.into());
                }
                two_lines(ui, tr(s.label), tr(s.hint));
            });
        }
    }

    /// Öffnet die GitHub-Seite, auf Wunsch gleich mit einem Ordner.
    fn open_github(&mut self, ctx: &egui::Context, dir: Option<PathBuf>) {
        let dir = dir.or_else(|| self.gh.dir.is_empty().then(|| self.current().and_then(|s| s.cwd.clone()).filter(|d| d.is_dir() && *d != data::home())).flatten());
        self.tab(GITHUB);
        self.dirs = self.app.known_dirs();
        if !matches!(self.gh.status, Some(Status::SignedIn(_))) {
            self.gh.refresh(ctx);
        }
        if let Some(d) = dir {
            self.gh.open(ctx, &d);
        }
    }

    /// Programm für die GitHub-Seite im Terminal darunter starten.
    fn github_pane(&mut self, ctx: &egui::Context, label: &str, cmd: &[&str]) {
        let id = self.next;
        self.next += 1;
        match Pane::new(ctx, id, label.into(), cmd[0], cmd[1..].iter().map(|s| s.to_string()).collect(), &data::home()) {
            Ok(mut p) => {
                p.github = true;
                self.panes.retain(|o| !o.github);
                self.panes.push(p);
            }
            Err(e) => self.gh.error = e,
        }
    }

    fn github(&mut self, ui: &mut Ui) {
        title(ui, "GitHub", t("Upload a folder as a repository to your account", "Einen Ordner als Repository in dein Konto hochladen"));
        let ctx = ui.ctx().clone();
        let pane = self.panes.iter().any(|p| p.github);
        let mut start: Option<(&str, Vec<String>)> = None;
        card(ui, |ui| match &self.gh.status {
            None if pane => two_lines(ui, t("Waiting for the terminal below", "Warte auf das Terminal unten"), ""),
            None => two_lines(ui, t("Checking your account …", "Prüfe dein Konto …"), ""),
            Some(Status::SignedIn(a)) => {
                if ui.add_enabled(!self.gh.uploading, Button::new(t("Sign out", "Abmelden"))).clicked() {
                    self.app.modal = Some(Modal::Confirm {
                        text: tf!(
                            "Sign {} out of GitHub?\n\nThis applies to the whole computer, not only to cdeck. Your repositories stay online.",
                            "{} von GitHub abmelden?\n\nDas gilt für den ganzen Rechner, nicht nur für cdeck. Deine Repositories bleiben online.",
                            a.login
                        ),
                        yes: t("Sign out", "Abmelden"),
                        act: Act::Logout,
                    });
                }
                two_lines(ui, &tf!("Signed in as {}", "Angemeldet als {}", a.login), t("Uploads go to this account", "Hochgeladen wird in dieses Konto"));
            }
            Some(Status::SignedOut) => {
                if !pane && ui.add(primary(t("Sign in", "Anmelden"))).clicked() {
                    let mut cmd = vec![github::program()];
                    cmd.extend(["auth", "login", "--hostname", "github.com", "--git-protocol", "https", "--web"].map(String::from));
                    start = Some((t("GitHub sign-in: copy the code, press Enter, paste it in the browser", "GitHub-Anmeldung: Code kopieren, Enter drücken, im Browser einfügen"), cmd));
                }
                two_lines(ui, t("Not signed in", "Nicht angemeldet"), t("Opens your browser. cdeck never sees your password.", "Öffnet deinen Browser. cdeck sieht dein Passwort nie."));
            }
            Some(Status::Missing) => {
                if ui.button(t("Check again", "Neu prüfen")).clicked() {
                    self.gh_refresh = true;
                }
                match github::install_command() {
                    Some(cmd) => {
                        if !pane && ui.add(primary(t("Install", "Installieren"))).clicked() {
                            start = Some((t("Installing the GitHub tool", "GitHub-Programm installieren"), cmd.map(String::from).to_vec()));
                        }
                        two_lines(ui, t("The GitHub tool “gh” is missing", "Das GitHub-Programm „gh“ fehlt"), &cmd.join(" "));
                    }
                    None => two_lines(ui, t("The GitHub tool “gh” is missing", "Das GitHub-Programm „gh“ fehlt"), "https://cli.github.com"),
                }
            }
            Some(Status::Error(e)) => {
                if ui.button(t("Check again", "Neu prüfen")).clicked() {
                    self.gh_refresh = true;
                }
                two_lines(ui, t("GitHub cannot be reached", "GitHub ist nicht erreichbar"), e);
            }
        });
        if let Some((label, cmd)) = start {
            self.gh.status = None;
            self.github_pane(&ctx, label, &cmd.iter().map(String::as_str).collect::<Vec<_>>());
        }

        ui.add_space(10.0);
        let free = !self.gh.uploading;
        let wide = (ui.available_width() - 330.0).max(160.0);
        let (mut chosen, mut check) = (None, false);
        ui.add_enabled_ui(free, |ui| {
            ui.horizontal(|ui| {
                caption(ui, t("Folder", "Ordner"));
                let r = ui.add(TextEdit::singleline(&mut self.gh.dir).margin(Margin::symmetric(10, 6)).desired_width(wide));
                if r.changed() {
                    self.gh.forget();
                }
                check |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                ui.menu_button(t("Choose", "Auswählen"), |ui| {
                    ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                        for d in &self.dirs {
                            if ui.button(d).clicked() {
                                chosen = Some(data::untilde(d));
                                ui.close();
                            }
                        }
                    });
                });
                check |= ui.add_enabled(!self.gh.dir.trim().is_empty(), Button::new(t("Check", "Prüfen"))).clicked();
            });
        });
        if check {
            chosen = Some(data::untilde(&self.gh.dir));
        }
        if let Some(d) = chosen {
            self.gh.open(&ctx, &d);
        }
        if !self.gh.error.is_empty() {
            ui.label(RichText::new(&self.gh.error).color(RED));
        }
        if !self.gh.note.is_empty() {
            ui.label(RichText::new(&self.gh.note).color(ORANGE));
        }
        if !self.gh.url.is_empty() {
            ui.add_space(6.0);
            card(ui, |ui| {
                ui.hyperlink_to(t("Open in browser", "Im Browser öffnen"), &self.gh.url);
                two_lines(ui, t("Uploaded", "Hochgeladen"), &self.gh.url);
            });
        }
        if self.gh.checking {
            ui.label(dim(t("Checking the files …", "Prüfe die Dateien …")));
        }
        let p = match &self.gh.project {
            Some(Ok(p)) => p.clone(),
            Some(Err(e)) => return drop(ui.label(RichText::new(e).color(RED))),
            None => return,
        };

        ui.add_space(6.0);
        ui.add_enabled_ui(free, |ui| {
            let field = |ui: &mut Ui, label: &str, text: &mut String, hint: &str| {
                ui.horizontal(|ui| {
                    caption(ui, label);
                    ui.add(TextEdit::singleline(text).hint_text(hint).margin(Margin::symmetric(10, 6)).desired_width(wide));
                });
            };
            match &p.remote {
                Some(r) => {
                    let vis = match p.public {
                        Some(true) => t("public, everyone can see it", "öffentlich, alle können es sehen"),
                        Some(false) => t("private", "privat"),
                        None => "",
                    };
                    ui.label(RichText::new(tf!("Updates {r}", "Aktualisiert {r}")).color(Color32::WHITE));
                    ui.label(dim(vis));
                }
                None => {
                    field(ui, "Name", &mut self.gh.name, "");
                    field(ui, t("Description", "Beschreibung"), &mut self.gh.description, t("optional", "freiwillig"));
                    ui.horizontal(|ui| {
                        caption(ui, t("Visibility", "Sichtbarkeit"));
                        ui.radio_value(&mut self.gh.public, false, t("Private, only you", "Privat, nur du"));
                        ui.radio_value(&mut self.gh.public, true, t("Public, everyone", "Öffentlich, alle"));
                    });
                }
            }
            if !p.files.is_empty() {
                let hint = if p.remote.is_some() { t("What changed?", "Was hat sich geändert?") } else { t("First version", "Erste Version") };
                field(ui, t("Message", "Nachricht"), &mut self.gh.message, hint);
            }
        });

        if !p.findings.is_empty() {
            ui.add_space(6.0);
            Frame::new().fill(BOX).stroke(Stroke::new(1.0, ORANGE)).corner_radius(8).inner_margin(12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(RichText::new(t("Please check before uploading", "Bitte vor dem Hochladen prüfen")).color(ORANGE));
                ScrollArea::vertical().id_salt("funde").max_height(130.0).show(ui, |ui| {
                    for f in &p.findings {
                        ui.add(Label::new(RichText::new(format!("{}: {}", f.file, f.why)).color(if f.block { RED } else { TEXT })).wrap());
                    }
                });
                if p.blocked() {
                    ui.label(dim(t("Remove the files marked red or add them to .gitignore.", "Entferne die rot markierten Dateien oder trage sie in .gitignore ein.")));
                } else {
                    ui.add_enabled(free, egui::Checkbox::new(&mut self.gh.accept, t("I have checked this, upload anyway", "Ich habe das geprüft, trotzdem hochladen")));
                }
            });
        }

        ui.add_space(6.0);
        let size: u64 = p.files.iter().filter_map(|f| f.1).sum();
        let mut sum = tf!("Files: {}, {}", "Dateien: {}, {}", p.files.len(), if size < 100_000 { format!("{:.1} KB", size as f64 / 1e3) } else { format!("{:.1} MB", size as f64 / 1e6) });
        if p.commits > 0 {
            sum += &tf!(" · earlier commits not on GitHub yet: {}", " · frühere Commits, die noch nicht auf GitHub sind: {}", p.commits);
        }
        ui.label(if p.nothing() { t("Everything is already on GitHub.", "Alles ist schon auf GitHub.").to_string() } else { sum });
        if !p.files.is_empty() {
            Frame::new().fill(BOX).corner_radius(8).inner_margin(10).show(ui, |ui| {
                ScrollArea::vertical().id_salt("gh-dateien").max_height(190.0).auto_shrink([false, true]).show_rows(ui, 18.0, p.files.len(), |ui, range| {
                    for (f, size) in &p.files[range] {
                        let f = if size.is_some() { f.clone() } else { tf!("{f}  (deleted)", "{f}  (gelöscht)") };
                        ui.add(Label::new(RichText::new(f).monospace().size(12.0)).truncate());
                    }
                });
            });
        }
        ui.add_space(8.0);
        let (mut go, mut prepare) = (false, false);
        ui.horizontal(|ui| {
            let account = self.gh.account();
            let named = p.remote.is_some() || github::valid_name(&self.gh.name);
            let known = p.remote.is_none() || p.public.is_some();
            let ready = free && account.is_some() && named && known && !p.nothing() && !p.blocked() && (p.findings.is_empty() || self.gh.accept);
            let public = p.public.unwrap_or(p.remote.is_none() && self.gh.public);
            let label = if public { t("Upload publicly", "Öffentlich hochladen") } else { t("Upload to GitHub", "Auf GitHub hochladen") };
            go = ui.add_enabled(ready, primary(label)).clicked();
            prepare = ui
                .add_enabled(free, Button::new(t("Let Claude prepare it", "Von Claude vorbereiten lassen")))
                .on_hover_text(t("Claude writes the README and .gitignore and looks for secrets. It uploads nothing.", "Claude schreibt README und .gitignore und sucht nach Geheimnissen. Hochgeladen wird dabei nichts."))
                .clicked();
            if !free {
                ui.spinner();
                ui.label(dim(t("Uploading …", "Lade hoch …")));
            } else if account.is_none() {
                ui.label(dim(t("Please sign in first", "Bitte erst anmelden")));
            } else if !named {
                ui.label(dim(t("Name: only letters, digits, - _ and .", "Name: nur Buchstaben, Ziffern, - _ und .")));
            }
        });
        if prepare {
            self.app.run = Some(Run::claude(vec!["--".into(), github::prepare_prompt().into()], p.dir.clone()));
            self.gh.forget();
        } else if go && let Some(account) = self.gh.account() {
            let first = p.remote.is_none() && self.gh.message.trim().is_empty();
            let up = Upload {
                shown: p,
                name: self.gh.name.clone(),
                description: self.gh.description.clone(),
                public: self.gh.public,
                message: if first { t("First version", "Erste Version").into() } else { self.gh.message.clone() },
                account,
            };
            self.gh.uploading = true;
            self.gh.note.clear();
            self.gh.error.clear();
            self.gh.spawn(&ctx, move || GhMsg::Uploaded(github::upload(&up)));
        }
    }

    fn docs(&mut self, ui: &mut Ui) {
        title(ui, t("Files", "Dateien"), t("Instructions, memory and configuration", "Anweisungen, Memory und Konfiguration"));
        let w = (ui.available_width() * 0.36).clamp(200.0, 380.0);
        Panel::left("dateiliste").resizable(true).default_size(w).frame(Frame::new().inner_margin(Margin { right: 12, ..Default::default() })).show(ui, |ui| {
            ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut last = "";
                for (i, d) in self.app.docs.iter().enumerate() {
                    if d.group != last {
                        ui.label(dim(format!("  {}", d.group)));
                        last = d.group;
                    }
                    let name = if d.group == "Memory" { d.path.file_name().unwrap_or_default().to_string_lossy().into() } else { data::tilde(&d.path) };
                    let r = row(ui, self.app.sel[DOCS] == i, None, &name, if d.path.exists() { "" } else { t("new", "neu") });
                    if r.on_hover_text(data::tilde(&d.path)).clicked() {
                        self.app.sel[DOCS] = i;
                    }
                }
            });
        });
        let Some(path) = self.app.docs.get(self.app.sel[DOCS]).map(|d| d.path.clone()) else { return };
        if !self.doc.as_ref().is_some_and(|(p, t, _)| *p == path && t.elapsed() < Duration::from_secs(1)) {
            let text = match std::fs::read(&path) {
                Ok(b) => data::clean(&String::from_utf8_lossy(&b[..b.len().min(200_000)])),
                Err(_) => t("This file does not exist yet. “Edit” creates it.", "Die Datei gibt es noch nicht. „Bearbeiten“ legt sie an.").into(),
            };
            let md = path.extension().is_some_and(|x| x == "md") || !path.exists();
            self.doc = Some((path.clone(), Instant::now(), if md { markdown(&text) } else { vec![Part::Code(text)] }));
        }
        CentralPanel::default().frame(Frame::new().inner_margin(Margin { left: 12, ..Default::default() })).show(ui, |ui| {
            if ui.add(primary(t("Edit", "Bearbeiten"))).clicked() {
                self.app.edit(path.clone());
            }
            ui.add_space(6.0);
            ScrollArea::vertical().id_salt(&path).auto_shrink(false).show(ui, |ui| parts(ui, &self.doc.as_ref().unwrap().2));
        });
    }

    fn modal(&mut self, ctx: &egui::Context) {
        let Some(modal) = &mut self.app.modal else { return };
        let mut key = None;
        let r = egui::Modal::new(Id::unique("dialog")).frame(Frame::new().fill(BOX).stroke(Stroke::new(1.0, LINE)).corner_radius(10).inner_margin(20)).show(ctx, |ui| {
            ui.set_width(460.0);
            let (head, yes) = match &*modal {
                Modal::Help => (t("Help", "Hilfe"), None),
                Modal::Info { title, .. } => (title.as_str(), None),
                Modal::Confirm { yes, .. } => (t("Confirm", "Bestätigen"), Some(*yes)),
                Modal::Form(f) => (f.title, Some(t("Apply", "Übernehmen"))),
            };
            ui.label(RichText::new(head).heading().color(Color32::WHITE));
            ui.add_space(6.0);
            match modal {
                Modal::Help => {}
                Modal::Info { text, .. } => {
                    let text = data::clean(text);
                    ScrollArea::vertical().max_height(360.0).show(ui, |ui| ui.label(text));
                }
                Modal::Confirm { text, .. } => drop(ui.label(text.as_str())),
                Modal::Form(f) => {
                    for (i, fd) in f.fields.iter_mut().enumerate() {
                        ui.label(fd.label);
                        match &mut fd.input {
                            Input::Text { value, cursor } => {
                                let r = ui.add(TextEdit::singleline(value).margin(Margin::symmetric(10, 6)).desired_width(f32::INFINITY));
                                *cursor = value.chars().count();
                                if r.changed() {
                                    f.error.clear();
                                }
                                if i == 0 && ui.memory(|m| m.focused().is_none()) {
                                    r.request_focus();
                                }
                            }
                            Input::Choice { options, idx } => {
                                ComboBox::from_id_salt(fd.label).selected_text(&options[*idx]).show_ui(ui, |ui| {
                                    for (n, o) in options.iter().enumerate() {
                                        ui.selectable_value(idx, n, o);
                                    }
                                });
                            }
                        }
                        ui.label(if fd.hint.contains('→') { dim("") } else { dim(fd.hint) });
                    }
                    if !f.error.is_empty() {
                        ui.label(RichText::new(&f.error).color(RED));
                    }
                }
            }
            ui.add_space(10.0);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if let Some(y) = yes
                    && ui.add(primary(y)).clicked()
                {
                    key = Some(KeyCode::Enter);
                }
                if ui.button(if yes.is_some() { t("Cancel", "Abbrechen") } else { t("Close", "Schließen") }).clicked() {
                    key = Some(KeyCode::Esc);
                }
            });
            if ui.input(|i| i.key_pressed(Key::Enter)) {
                key = Some(KeyCode::Enter);
            }
        });
        if r.should_close() {
            key = Some(KeyCode::Esc);
        }
        if let Some(k) = key {
            self.app.key(k.into());
            self.focus_pane();
        }
    }
}

/// Zeile einer Liste: Bedienelemente rechts, Beschreibung links.
pub fn card(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    Frame::new().fill(BOX).corner_radius(8).inner_margin(Margin::symmetric(12, 8)).show(ui, |ui| {
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 38.0), Layout::right_to_left(Align::Center), add);
    });
}

/// Beschriftung vor einem Eingabefeld, linksbündig mit fester Breite.
fn caption(ui: &mut Ui, text: &str) {
    let h = ui.spacing().interact_size.y.max(30.0);
    ui.allocate_ui_with_layout(Vec2::new(92.0, h), Layout::left_to_right(Align::Center), |ui| {
        ui.set_min_width(92.0);
        ui.label(text);
    });
}

pub fn two_lines(ui: &mut Ui, a: &str, b: &str) {
    ui.with_layout(Layout::top_down(Align::Min), |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.add(Label::new(RichText::new(a).color(Color32::WHITE)).truncate());
        ui.add(Label::new(dim(b)).truncate());
    });
}

impl eframe::App for Gui {
    fn logic(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.update(ctx);
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        Panel::left("sitzungen")
            .resizable(true)
            .default_size(290.0)
            .size_range(200.0..=480.0)
            .frame(Frame::new().fill(SIDE).inner_margin(Margin::symmetric(8, 10)))
            .show(ui, |ui| self.sidebar(ui));
        if !self.app.status.is_empty() || self.app.busy > 0 {
            Panel::bottom("status").resizable(false).frame(Frame::new().fill(SIDE).inner_margin(Margin::symmetric(12, 5))).show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui.small_button("×").clicked() {
                        self.app.status.clear();
                    }
                    ui.label(RichText::new(if self.app.status.is_empty() { t("Loading …", "Lade …") } else { &self.app.status }).color(ACCENT).small());
                });
            });
        }
        if self.app.tab == SESSIONS {
            self.sessions(ui);
        } else {
            if let Some(n) = self.panes.iter().find(|p| if self.app.tab == GITHUB { p.github } else { p.editor }).map(|p| p.id) {
                let frame = Frame::new().fill(crate::term::BG).inner_margin(Margin::symmetric(12, 8));
                let h = ui.available_height();
                let size = if self.big { h - 60.0 } else { h * 0.6 };
                Panel::bottom(if self.big { "editor-gross" } else { "editor" }).resizable(!self.big).default_size(size).max_size(h - 60.0).frame(frame).show(ui, |ui| self.terminal(ui, n));
            }
            CentralPanel::default().frame(Frame::new().fill(BG).inner_margin(Margin { left: 24, right: 12, top: 16, bottom: 0 })).show(ui, |ui| {
                if self.app.tab == DOCS {
                    return self.docs(ui);
                }
                ScrollArea::vertical().id_salt(self.app.tab).auto_shrink(false).show(ui, |ui| {
                    ui.set_max_width((ui.available_width() - 12.0).min(980.0));
                    match self.app.tab {
                        USAGE => self.usage(ui),
                        MCP => self.mcp(ui),
                        PLUGINS => self.plugins(ui),
                        GITHUB => self.github(ui),
                        _ => self.setup(ui),
                    }
                    ui.add_space(16.0);
                });
            });
        }
        let ctx = ui.ctx().clone();
        self.modal(&ctx);
    }
}
