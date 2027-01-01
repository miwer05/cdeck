//! Zustand und Bedienung. Gezeichnet wird in ui.rs.
use crate::lang::{t, tf, tr};
use crate::claude::{self, Mcp, Plugin, SETTINGS};
use crate::data::{self, Doc, Live, Scanner, Session, Stats};
use ratatui::crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEventKind};
use ratatui::layout::{Position, Rect};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant};

pub const TABS: [[&str; 2]; 6] =
    [["Sessions", "Sitzungen"], ["Usage", "Verbrauch"], ["MCP", "MCP"], ["Plugins", "Plugins"], ["Settings", "Einstellungen"], ["Files", "Dateien"]];
pub const GITHUB: usize = 6;
pub const SESSIONS: usize = 0;
pub const USAGE: usize = 1;
pub const MCP: usize = 2;
pub const PLUGINS: usize = 3;
pub const SETUP: usize = 4;
pub const DOCS: usize = 5;

/// Programm, das im Vordergrund das Terminal übernimmt.
pub struct Run {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
}

impl Run {
    /// Claude mit den eingeschalteten Erweiterungen; sie müssen vor dem Text nach „--“ stehen.
    pub fn claude(mut args: Vec<String>, cwd: PathBuf) -> Self {
        let at = args.iter().position(|a| a == "--").unwrap_or(args.len());
        args.splice(at..at, crate::extensions::args(&cwd));
        Run { program: claude::program(), args, cwd }
    }
}

enum Msg {
    Sessions(Vec<Arc<Session>>),
    Mcp(Result<Vec<Mcp>, String>),
    Plugins(Result<Vec<Plugin>, String>),
    Done(Result<String, String>, usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Hit {
    Tab(usize),
    Row(usize),
    Session(usize),
    Search,
    Compose,
    Pill(usize),
    Send,
    Field(usize),
    Key(KeyCode),
    Preview,
}

#[derive(Clone)]
pub enum Act {
    Delete(Arc<Session>),
    /// Mit `true` wird der Text aus dem Eingabefeld mitgeschickt.
    Fork(Arc<Session>, bool),
    Stop(String),
    McpRemove(String),
    PluginRemove(String),
    /// Eingebettetes Terminal schließen (nur Fenster).
    Close(u64),
    /// Von GitHub abmelden (nur Fenster).
    Logout,
    /// Erweiterung entfernen (nur Fenster).
    ExtRemove(String),
    Quit,
}

#[derive(Clone, Copy, PartialEq)]
pub enum FormKind {
    Folder,
    McpAdd,
    PluginAdd,
    Setting(usize),
}

pub enum Input {
    Text { value: String, cursor: usize },
    Choice { options: Vec<String>, idx: usize },
}

impl Input {
    pub fn empty() -> Self {
        Input::Text { value: String::new(), cursor: 0 }
    }
}

pub struct Field {
    pub label: &'static str,
    pub hint: &'static str,
    pub input: Input,
}

impl Field {
    fn text(label: &'static str, hint: &'static str, value: String) -> Self {
        let cursor = value.chars().count();
        Field { label, hint, input: Input::Text { value, cursor } }
    }
    fn choice(label: &'static str, options: &[&str]) -> Self {
        let options = options.iter().map(|s| s.to_string()).collect();
        Field { label, hint: t("← → to change", "← → ändern"), input: Input::Choice { options, idx: 0 } }
    }
    fn get(&self) -> String {
        match &self.input {
            Input::Text { value, .. } => value.trim().to_string(),
            Input::Choice { options, idx } => options[*idx].clone(),
        }
    }
}

pub struct Form {
    pub kind: FormKind,
    pub title: &'static str,
    pub fields: Vec<Field>,
    pub focus: usize,
    pub error: String,
}

/// Auswahlfelder unter dem Eingabefeld; der erste Wert heißt „nicht gesetzt“.
pub struct Pill {
    pub label: [&'static str; 2],
    pub flag: &'static str,
    pub options: &'static [&'static str],
}

pub const PILLS: [Pill; 3] = [
    Pill { label: ["Mode", "Modus"], flag: "--permission-mode", options: &["", "manual", "acceptEdits", "plan", "auto"] },
    Pill { label: ["Model", "Modell"], flag: "--model", options: &["", "opus", "sonnet", "haiku", "fable"] },
    Pill { label: ["Effort", "Aufwand"], flag: "--effort", options: &["", "low", "medium", "high", "xhigh", "max"] },
];

pub enum Modal {
    Confirm { text: String, yes: &'static str, act: Act },
    Form(Form),
    Info { title: String, text: String },
    Help,
}

pub struct App {
    pub tab: usize,
    pub sessions: Vec<Arc<Session>>,
    pub loaded: bool,
    pub live: HashMap<String, Live>,
    pub search: String,
    pub searching: bool,
    pub show_empty: bool,
    pub stats: Stats,
    pub mcp: Option<Result<Vec<Mcp>, String>>,
    pub plugins: Option<Result<Vec<Plugin>, String>>,
    pub show_builtin: bool,
    pub settings: Result<Map<String, Value>, String>,
    pub docs: Vec<Doc>,
    pub sel: [usize; 7],
    pub offset: [usize; 7],
    /// Zeilen, die die Vorschau nach oben (Sitzung) bzw. unten (Datei) gerollt ist.
    pub scroll: usize,
    /// Ansicht „Neue Sitzung“ statt der gewählten Sitzung.
    pub draft: bool,
    pub draft_dir: String,
    pub compose: Input,
    pub writing: bool,
    pub pills: [usize; PILLS.len()],
    /// Bekannte IDs beim Start einer neuen Sitzung, um sie danach auszuwählen.
    before: Option<HashSet<String>>,
    pub modal: Option<Modal>,
    pub busy: usize,
    pub status: String,
    pub hits: Vec<(Rect, Hit)>,
    pub run: Option<Run>,
    pub quit: bool,
    pub close: Option<u64>,
    pub logout: bool,
    pub ext_remove: Option<String>,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    scan: Sender<()>,
    last_click: Option<(Instant, Hit)>,
    last_live: Instant,
}

fn strings(a: &[&str]) -> Vec<String> {
    a.iter().map(|s| s.to_string()).collect()
}

impl App {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (scan, scan_rx) = channel::<()>();
        let t = tx.clone();
        std::thread::spawn(move || {
            let mut sc = Scanner::default();
            loop {
                if t.send(Msg::Sessions(sc.scan())).is_err() {
                    break;
                }
                match scan_rx.recv_timeout(Duration::from_secs(4)) {
                    Err(RecvTimeoutError::Disconnected) => break,
                    _ => while scan_rx.try_recv().is_ok() {},
                }
            }
        });
        App {
            tab: 0,
            sessions: vec![],
            loaded: false,
            live: data::live(),
            search: String::new(),
            searching: false,
            show_empty: false,
            stats: Stats::default(),
            mcp: None,
            plugins: None,
            show_builtin: false,
            settings: claude::load_settings(&claude::settings_path()),
            docs: data::docs(&[]),
            sel: [0; 7],
            offset: [0; 7],
            scroll: 0,
            draft: false,
            draft_dir: "~".into(),
            compose: Input::empty(),
            writing: false,
            pills: [0; PILLS.len()],
            before: None,
            modal: None,
            busy: 0,
            status: String::new(),
            hits: vec![],
            run: None,
            quit: false,
            close: None,
            logout: false,
            ext_remove: None,
            tx,
            rx,
            scan,
            last_click: None,
            last_live: Instant::now(),
        }
    }

    pub fn tick(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Sessions(s) => {
                    let keep = self.session().map(|s| s.id.clone());
                    let doc = self.docs.get(self.sel[DOCS]).map(|d| d.path.clone());
                    self.sessions = s;
                    self.loaded = true;
                    self.stats = data::stats(&self.sessions);
                    self.docs = data::docs(&self.sessions);
                    if let Some(i) = self.visible().iter().position(|s| Some(&s.id) == keep.as_ref()) {
                        self.sel[SESSIONS] = i;
                    }
                    if let Some(old) = &self.before
                        && let Some(i) = self.visible().iter().position(|s| !old.contains(&s.id))
                    {
                        self.sel[SESSIONS] = i;
                        self.before = None;
                    }
                    if let Some(i) = self.docs.iter().position(|d| Some(&d.path) == doc.as_ref()) {
                        self.sel[DOCS] = i;
                    }
                }
                Msg::Mcp(r) => {
                    self.busy -= 1;
                    self.mcp = Some(r);
                }
                Msg::Plugins(r) => {
                    self.busy -= 1;
                    self.plugins = Some(r);
                }
                Msg::Done(r, tab) => {
                    self.busy -= 1;
                    match r {
                        Ok(out) => self.status = out.lines().next().unwrap_or(t("Done", "Erledigt")).to_string(),
                        Err(text) => self.modal = Some(Modal::Info { title: t("Error", "Fehler").into(), text }),
                    }
                    self.reload(tab);
                }
            }
        }
        if self.last_live.elapsed() > Duration::from_secs(1) {
            self.live = data::live();
            self.last_live = Instant::now();
        }
        self.clamp();
    }

    fn clamp(&mut self) {
        self.sel[self.tab] = self.sel[self.tab].min(self.rows().saturating_sub(1));
    }

    pub fn visible(&self) -> Vec<&Arc<Session>> {
        let words: Vec<String> = self.search.to_lowercase().split_whitespace().map(String::from).collect();
        self.sessions
            .iter()
            .filter(|s| self.show_empty || s.prompts > 0 || self.live.contains_key(&s.id))
            .filter(|s| {
                if words.is_empty() {
                    return true;
                }
                let hay = format!("{} {} {} {}", s.title(), s.dir(), s.id, s.first_prompt.as_deref().unwrap_or("")).to_lowercase();
                words.iter().all(|w| hay.contains(w))
            })
            .collect()
    }

    pub fn session(&self) -> Option<Arc<Session>> {
        self.visible().get(self.sel[SESSIONS]).map(|s| (*s).clone())
    }

    pub fn visible_plugins(&self) -> Vec<&Plugin> {
        match &self.plugins {
            Some(Ok(p)) => p.iter().filter(|p| self.show_builtin || !p.builtin()).collect(),
            _ => vec![],
        }
    }

    pub fn rows(&self) -> usize {
        match self.tab {
            SESSIONS => self.visible().len(),
            MCP => self.mcp.as_ref().and_then(|m| m.as_ref().ok()).map_or(0, Vec::len),
            PLUGINS => self.visible_plugins().len(),
            SETUP => SETTINGS.len(),
            DOCS => self.docs.len(),
            _ => 0,
        }
    }

    pub fn refresh(&mut self) {
        let _ = self.scan.send(());
        self.live = data::live();
        self.settings = claude::load_settings(&claude::settings_path());
    }

    fn spawn(&mut self, f: impl FnOnce() -> Msg + Send + 'static) {
        self.busy += 1;
        let tx = self.tx.clone();
        std::thread::spawn(move || tx.send(f()));
    }

    fn reload(&mut self, tab: usize) {
        match tab {
            MCP => self.spawn(|| Msg::Mcp(claude::capture(&strings(&["mcp", "list"])).map(|t| claude::parse_mcp(&t)))),
            PLUGINS => self.spawn(|| {
                Msg::Plugins(claude::capture(&strings(&["plugin", "list", "--json"])).and_then(|t| {
                    let mut p: Vec<Plugin> = serde_json::from_str(&t).map_err(|e| tf!("Unexpected output: {e}", "Unerwartete Ausgabe: {e}"))?;
                    p.sort_by_key(|p| p.builtin());
                    Ok(p)
                }))
            }),
            _ => self.refresh(),
        }
    }

    /// claude-Unterbefehl im Hintergrund, danach den Reiter neu laden.
    fn claude(&mut self, args: Vec<String>, tab: usize) {
        self.status = t("Working …", "Arbeite …").into();
        self.spawn(move || Msg::Done(claude::capture(&args), tab));
    }

    pub fn open_tab(&mut self, t: usize) {
        self.tab = t;
        self.scroll = 0;
        self.searching = false;
        self.writing = false;
        self.draft = false;
        self.status.clear();
        if self.busy == 0 && ((t == MCP && self.mcp.is_none()) || (t == PLUGINS && self.plugins.is_none())) {
            self.reload(t);
        }
        if t == SETUP {
            self.settings = claude::load_settings(&claude::settings_path());
        }
        self.clamp();
    }

    fn select(&mut self, i: usize) {
        let i = i.min(self.rows().saturating_sub(1));
        self.draft = false;
        if i != self.sel[self.tab] {
            self.sel[self.tab] = i;
            self.scroll = 0;
        }
    }

    pub fn event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => self.key(k),
            Event::Paste(s) => {
                if self.writing && self.modal.is_none() {
                    if let Input::Text { value, cursor } = &mut self.compose {
                        let s = s.replace("\r\n", "\n").replace('\r', "\n").replace('\t', "    ");
                        for c in s.chars().filter(|c| *c == '\n' || !c.is_control()) {
                            insert(value, cursor, c);
                        }
                    }
                    return;
                }
                let s = s.replace(['\n', '\r'], " ");
                if let Some(Modal::Form(f)) = &mut self.modal {
                    if let Input::Text { value, cursor } = &mut f.fields[f.focus].input {
                        for c in s.chars().filter(|c| !c.is_control()) {
                            insert(value, cursor, c);
                        }
                    }
                } else if self.searching {
                    self.search.push_str(&s);
                }
            }
            Event::Mouse(m) => {
                let pos = Position::new(m.column, m.row);
                // Zuletzt gezeichnete Flächen liegen oben.
                let hit = self.hits.iter().rev().find(|(r, _)| r.contains(pos)).map(|(_, h)| *h);
                match m.kind {
                    MouseEventKind::Down(MouseButton::Left) => {
                        if let Some(h) = hit {
                            self.click(h);
                        }
                    }
                    MouseEventKind::ScrollDown | MouseEventKind::ScrollUp if self.modal.is_none() => {
                        let down = m.kind == MouseEventKind::ScrollDown;
                        if hit == Some(Hit::Preview) {
                            self.scroll_preview(down, 3);
                        } else if self.tab == SESSIONS || matches!(hit, Some(Hit::Row(_))) {
                            self.writing = false;
                            self.key(KeyEvent::from(if down { KeyCode::Down } else { KeyCode::Up }));
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn click(&mut self, h: Hit) {
        let double = self.last_click.is_some_and(|(t, l)| l == h && t.elapsed() < Duration::from_millis(450));
        self.last_click = if double { None } else { Some((Instant::now(), h)) };
        match h {
            Hit::Tab(t) => self.open_tab(t),
            Hit::Row(i) => {
                self.searching = false;
                self.select(i);
                if double {
                    self.key(KeyCode::Enter.into());
                }
            }
            Hit::Session(i) => {
                if self.tab != SESSIONS {
                    self.open_tab(SESSIONS);
                }
                self.searching = false;
                self.writing = false;
                self.select(i);
                if double {
                    self.key(KeyCode::Enter.into());
                }
            }
            Hit::Search => {
                self.open_tab(SESSIONS);
                self.searching = true;
            }
            Hit::Compose => {
                self.searching = false;
                self.writing = true;
            }
            Hit::Pill(i) => self.pill(i),
            Hit::Send => self.send(false),
            Hit::Field(i) => {
                if let Some(Modal::Form(f)) = &mut self.modal {
                    // Klick auf eine bereits gewählte Auswahl schaltet weiter.
                    if f.focus == i && matches!(f.fields[i].input, Input::Choice { .. }) {
                        self.key(KeyCode::Right.into());
                    } else {
                        f.focus = i;
                    }
                }
            }
            Hit::Key(k) => {
                self.searching = false;
                // Dialogtasten gehören zum Dialog, alle anderen zur Ansicht.
                if self.modal.is_none() {
                    self.writing = false;
                }
                self.key(k.into());
            }
            Hit::Preview => {}
        }
    }

    fn scroll_preview(&mut self, down: bool, n: usize) {
        // Gespräche beginnen am Ende, Dateien am Anfang.
        let forward = down != (self.tab == SESSIONS);
        self.scroll = if forward { self.scroll + n } else { self.scroll.saturating_sub(n) };
    }

    pub fn key(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.modal.is_some() {
            return self.modal_key(k);
        }
        if self.searching {
            match k.code {
                KeyCode::Esc => {
                    self.search.clear();
                    self.searching = false;
                }
                KeyCode::Enter => self.searching = false,
                KeyCode::Backspace => drop(self.search.pop()),
                KeyCode::Up => self.select(self.sel[0].saturating_sub(1)),
                KeyCode::Down => self.select(self.sel[0] + 1),
                KeyCode::Char('u') if k.modifiers.contains(KeyModifiers::CONTROL) => self.search.clear(),
                KeyCode::Char(c) => {
                    self.search.push(c);
                    self.sel[0] = 0;
                    self.scroll = 0;
                }
                _ => {}
            }
            return;
        }
        if self.writing {
            return self.compose_key(k);
        }
        let sel = self.sel[self.tab];
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') | KeyCode::F(1) => self.modal = Some(Modal::Help),
            KeyCode::Char(c @ '1'..='6') => self.open_tab(c as usize - '1' as usize),
            KeyCode::Tab => self.open_tab((self.tab + 1) % TABS.len()),
            KeyCode::BackTab => self.open_tab((self.tab + TABS.len() - 1) % TABS.len()),
            KeyCode::Up | KeyCode::Char('k') => self.select(sel.saturating_sub(1)),
            KeyCode::Down | KeyCode::Char('j') => self.select(sel + 1),
            KeyCode::Home | KeyCode::Char('g') => self.select(0),
            KeyCode::End | KeyCode::Char('G') => self.select(usize::MAX),
            KeyCode::PageDown => self.scroll_preview(true, 10),
            KeyCode::PageUp => self.scroll_preview(false, 10),
            KeyCode::F(5) => {
                self.status.clear();
                self.reload(self.tab);
            }
            KeyCode::Char('n') => self.new_session(),
            KeyCode::Char('/') => self.click(Hit::Search),
            code => match self.tab {
                SESSIONS => self.session_key(code),
                MCP => self.mcp_key(code),
                PLUGINS => self.plugin_key(code),
                SETUP => self.setup_key(code),
                DOCS if code == KeyCode::Enter => self.edit(self.docs[sel].path.clone()),
                _ => {}
            },
        }
    }

    fn session_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('i') => return self.writing = true,
            KeyCode::Enter if self.draft => return self.writing = true,
            KeyCode::Esc => return self.search.clear(),
            KeyCode::Char('l') => return self.show_empty = !self.show_empty,
            KeyCode::Char('a') => {
                self.run = Some(Run { program: claude::program(), args: strings(&["agents"]), cwd: data::home() });
                return;
            }
            _ => {}
        }
        // Im Entwurf ist keine Sitzung sichtbar, auf die sich Tasten beziehen könnten.
        if self.draft {
            return;
        }
        let Some(s) = self.session() else { return };
        let live = self.live.get(&s.id).cloned();
        match code {
            KeyCode::Enter | KeyCode::Char('t') if live.is_some() => {
                self.ask_fork(s, live.unwrap().pid, false);
            }
            KeyCode::Enter => self.resume(&s, false, false, false),
            KeyCode::Char('t') => self.resume(&s, false, true, false),
            KeyCode::Char('f') => self.resume(&s, true, false, false),
            KeyCode::Char('s') => match live {
                Some(l) if l.kind != "interactive" => {
                    self.modal = Some(Modal::Confirm {
                        text: tf!("Stop background session “{}”?\n\nThe conversation is kept.", "Hintergrund-Sitzung „{}“ beenden?\n\nDas Gespräch bleibt erhalten.", s.title()),
                        yes: t("Stop", "Beenden"),
                        act: Act::Stop(s.id.chars().take(8).collect()),
                    });
                }
                Some(_) => self.status = t("This session is running in a terminal. Please end it there.", "Diese Sitzung läuft in einem Terminal. Bitte dort beenden.").into(),
                None => self.status = t("This session is not running.", "Diese Sitzung läuft nicht.").into(),
            },
            KeyCode::Char('d') | KeyCode::Delete => {
                if live.is_some() {
                    self.status = t("A running session cannot be deleted.", "Eine laufende Sitzung kann nicht gelöscht werden.").into();
                } else {
                    self.modal = Some(Modal::Confirm {
                        text: tf!("Move “{}” to the trash?\n\n{} · {}", "„{}“ in den Papierkorb verschieben?\n\n{} · {}", s.title(), s.dir(), data::ago(s.modified)),
                        yes: t("Delete", "Löschen"),
                        act: Act::Delete(s),
                    });
                }
            }
            _ => {}
        }
    }

    fn ask_fork(&mut self, s: Arc<Session>, pid: u32, text: bool) {
        self.modal = Some(Modal::Confirm {
            text: tf!("“{}” is already running (PID {pid}).\n\nFork a copy and continue there instead?", "„{}“ läuft gerade (PID {pid}).\n\nStattdessen eine Kopie abzweigen und darin weiterarbeiten?", s.title()),
            yes: t("Fork", "Abzweigen"),
            act: Act::Fork(s, text),
        });
    }

    fn compose_key(&mut self, k: KeyEvent) {
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        match k.code {
            KeyCode::Esc => self.writing = false,
            KeyCode::Enter if !k.modifiers.intersects(KeyModifiers::ALT | KeyModifiers::SHIFT) => self.send(false),
            KeyCode::Enter => self.newline(),
            KeyCode::Char('j') if ctrl => self.newline(),
            KeyCode::Char('t') if ctrl => self.send(true),
            KeyCode::Char('o') if ctrl => self.pill(0),
            KeyCode::BackTab => self.pill(1),
            KeyCode::Char('p') if ctrl => self.pill(2),
            KeyCode::Char('e') if ctrl => self.pill(3),
            KeyCode::PageUp => self.scroll_preview(false, 10),
            KeyCode::PageDown => self.scroll_preview(true, 10),
            code => edit_field(&mut self.compose, code, k.modifiers),
        }
    }

    fn newline(&mut self) {
        if let Input::Text { value, cursor } = &mut self.compose {
            insert(value, cursor, '\n');
        }
    }

    /// 0 = Ordner (nur bei neuer Sitzung), sonst PILLS[i - 1] weiterschalten.
    fn pill(&mut self, i: usize) {
        if i > 0 {
            self.pills[i - 1] = (self.pills[i - 1] + 1) % PILLS[i - 1].options.len();
        } else if self.draft {
            self.modal = Some(Modal::Form(Form {
                kind: FormKind::Folder,
                title: t("Choose folder", "Ordner wählen"),
                fields: vec![Field::text(t("Folder", "Ordner"), t("Ctrl+↑/↓ cycles through known folders", "Strg+↑/↓ wechselt zwischen bekannten Ordnern"), self.draft_dir.clone())],
                focus: 0,
                error: String::new(),
            }));
        }
    }

    /// Gewählte Optionen und, falls gewünscht, der eingegebene Text.
    pub fn extra_args(&self, text: bool) -> Vec<String> {
        let mut args = vec![];
        for (p, i) in PILLS.iter().zip(self.pills) {
            if i > 0 {
                args.extend(strings(&[p.flag, p.options[i]]));
            }
        }
        if let Input::Text { value, .. } = &self.compose
            && text
            && !value.trim().is_empty()
        {
            args.extend(strings(&["--", value.trim()]));
        }
        args
    }

    /// Schickt den Text an die gewählte Sitzung oder startet eine neue.
    fn send(&mut self, window: bool) {
        if self.draft {
            let cwd = data::untilde(&self.draft_dir);
            if !cwd.is_dir() {
                self.status = tf!("The folder {} does not exist.", "Der Ordner {} existiert nicht.", self.draft_dir);
                return;
            }
            self.before = Some(self.sessions.iter().map(|s| s.id.clone()).collect());
            let run = Run::claude(self.extra_args(true), cwd);
            self.start(run, window, true);
            return;
        }
        let Some(s) = self.session() else { return };
        match self.live.get(&s.id).map(|l| l.pid) {
            Some(pid) => self.ask_fork(s, pid, true),
            None => self.resume(&s, false, window, true),
        }
    }

    fn start(&mut self, run: Run, window: bool, sent: bool) {
        if window {
            if !self.window(run) {
                return;
            }
        } else {
            self.run = Some(run);
        }
        self.writing = false;
        self.draft = false;
        if sent {
            self.compose = Input::empty();
        }
    }

    fn resume(&mut self, s: &Session, fork: bool, window: bool, text: bool) {
        let cwd = s.cwd.clone().unwrap_or_else(data::home);
        if !cwd.is_dir() {
            self.status = tf!("The folder {} no longer exists.", "Der Ordner {} existiert nicht mehr.", data::tilde(&cwd));
            return;
        }
        let mut args = strings(&["--resume", &s.id]);
        if fork {
            args.push("--fork-session".into());
        }
        args.extend(self.extra_args(text));
        let run = Run::claude(args, cwd);
        self.start(run, window, text);
    }

    /// Startet in einem eigenen Terminalfenster.
    fn window(&mut self, run: Run) -> bool {
        use std::os::unix::process::CommandExt;
        for term in ["alacritty", "konsole", "kitty", "ghostty", "foot"] {
            let mut c = Command::new(term);
            if term != "kitty" && term != "foot" {
                c.arg("-e");
            }
            c.arg(&run.program).args(&run.args).current_dir(&run.cwd);
            c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
            if let Ok(mut child) = c.spawn() {
                std::thread::spawn(move || child.wait());
                self.status = tf!("Opened in {term}.", "In {term} geöffnet.");
                return true;
            }
        }
        self.status = t("No supported terminal found.", "Kein unterstütztes Terminal gefunden.").into();
        false
    }

    fn mcp_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('h') => {
                self.modal = Some(Modal::Form(Form {
                    kind: FormKind::McpAdd,
                    title: t("Add MCP server", "MCP-Server hinzufügen"),
                    fields: vec![
                        Field::text("Name", t("Short name without spaces", "Kurzer Name ohne Leerzeichen"), String::new()),
                        Field::choice(t("Type", "Typ"), &["http", "stdio", "sse"]),
                        Field::text(t("Target", "Ziel"), t("URL, or the command for stdio, e.g. npx -y my-server", "URL, bei stdio der Befehl, z. B. npx -y mein-server"), String::new()),
                    ],
                    focus: 0,
                    error: String::new(),
                }));
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                let Some(Ok(l)) = &self.mcp else { return };
                let Some(m) = l.get(self.sel[MCP]) else { return };
                if m.name.starts_with("claude.ai ") || m.name.starts_with("plugin:") {
                    self.status = t("This server belongs to claude.ai or a plugin and is managed there.", "Dieser Server gehört zu claude.ai oder einem Plugin und wird dort verwaltet.").into();
                } else {
                    self.modal = Some(Modal::Confirm {
                        text: tf!("Remove MCP server “{}”?\n\n{}", "MCP-Server „{}“ entfernen?\n\n{}", m.name, m.target),
                        yes: t("Remove", "Entfernen"),
                        act: Act::McpRemove(m.name.clone()),
                    });
                }
            }
            _ => {}
        }
    }

    fn plugin_key(&mut self, code: KeyCode) {
        match code {
            KeyCode::Char('b') => return self.show_builtin = !self.show_builtin,
            KeyCode::Char('i') => {
                self.modal = Some(Modal::Form(Form {
                    kind: FormKind::PluginAdd,
                    title: t("Install plugin", "Plugin installieren"),
                    fields: vec![Field::text("Plugin", t("name or name@marketplace. Plugins run code: only install ones you trust.", "name oder name@marktplatz. Plugins führen Code aus: nur vertrauenswürdige."), String::new())],
                    focus: 0,
                    error: String::new(),
                }));
                return;
            }
            _ => {}
        }
        let Some(p) = self.visible_plugins().get(self.sel[PLUGINS]).map(|p| (*p).clone()) else { return };
        match code {
            KeyCode::Enter | KeyCode::Char(' ') => {
                let verb = if p.enabled { "disable" } else { "enable" };
                self.claude(strings(&["plugin", verb, &p.id]), PLUGINS);
            }
            KeyCode::Char('d') | KeyCode::Delete => {
                if p.builtin() {
                    self.status = t("Built-in plugins can only be turned off.", "Eingebaute Plugins lassen sich nur abschalten.").into();
                } else {
                    self.modal = Some(Modal::Confirm {
                        text: tf!("Uninstall plugin “{}”?", "Plugin „{}“ deinstallieren?", p.id),
                        yes: t("Uninstall", "Deinstallieren"),
                        act: Act::PluginRemove(p.id),
                    });
                }
            }
            _ => {}
        }
    }

    fn setup_key(&mut self, code: KeyCode) {
        let i = self.sel[SETUP];
        let st = &SETTINGS[i];
        let cur = match &self.settings {
            Ok(m) => claude::get(m, st.key).cloned(),
            Err(e) => {
                self.status = e.clone();
                return;
            }
        };
        let step = match code {
            KeyCode::Enter | KeyCode::Right | KeyCode::Char(' ') => 1,
            KeyCode::Left => -1,
            KeyCode::Backspace | KeyCode::Delete => return self.save_setting(i, None),
            KeyCode::Char('e') => return self.edit(claude::settings_path()),
            _ => return,
        };
        let Some(mut opts) = st.options() else {
            let value = cur.as_ref().map(|v| claude::show(Some(v))).unwrap_or_default();
            self.modal = Some(Modal::Form(Form {
                kind: FormKind::Setting(i),
                title: tr(st.label),
                fields: vec![Field::text(t("Value", "Wert"), t("Leave empty for the default", "Leer lassen für den Standard"), value)],
                focus: 0,
                error: String::new(),
            }));
            return;
        };
        // Selbst eingetragene Werte (z. B. voller Modellname) bleiben wählbar.
        if !opts.contains(&cur) {
            opts.push(cur.clone());
        }
        let at = opts.iter().position(|o| *o == cur).unwrap_or(0) as isize;
        let next = opts[(at + step).rem_euclid(opts.len() as isize) as usize].clone();
        self.save_setting(i, next);
    }

    pub fn save_setting(&mut self, i: usize, v: Option<Value>) {
        let st = &SETTINGS[i];
        let shown = claude::show(v.as_ref());
        match claude::save_setting(&claude::settings_path(), st.key, v) {
            Ok(m) => {
                self.settings = Ok(m);
                self.status = tf!("Saved: {} = {shown}", "Gespeichert: {} = {shown}", tr(st.label));
            }
            Err(e) => self.status = e,
        }
    }

    pub fn edit(&mut self, path: PathBuf) {
        let cwd = path.parent().filter(|p| p.is_dir()).map(PathBuf::from).unwrap_or_else(data::home);
        let env = ["VISUAL", "EDITOR"].iter().filter_map(|v| std::env::var(v).ok()).find(|v| !v.trim().is_empty());
        let on_path = |p: &str| std::env::var_os("PATH").is_some_and(|ps| std::env::split_paths(&ps).any(|d| d.join(p).is_file()));
        let cmd = env.unwrap_or_else(|| ["micro", "nano", "vim"].into_iter().find(|p| on_path(p)).unwrap_or("vi").into());
        match claude::split_command(&cmd) {
            Ok(mut a) if !a.is_empty() => {
                let program = a.remove(0);
                a.push(path.to_string_lossy().into());
                self.run = Some(Run { program, args: a, cwd });
            }
            _ => self.status = tf!("$EDITOR is invalid: {cmd}", "$EDITOR ist ungültig: {cmd}"),
        }
    }

    fn new_session(&mut self) {
        let dir = (self.tab == SESSIONS)
            .then(|| self.session().and_then(|s| s.cwd.clone()))
            .flatten()
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(data::home);
        self.open_tab(SESSIONS);
        self.draft_dir = data::tilde(&dir);
        self.draft = true;
        self.writing = true;
    }

    pub fn known_dirs(&self) -> Vec<String> {
        let mut out: Vec<String> = vec![];
        for s in self.sessions.iter().filter(|s| s.cwd.as_ref().is_some_and(|d| d.is_dir())) {
            if !out.contains(&s.dir()) {
                out.push(s.dir());
            }
        }
        for base in ["Projekte", "projects", "src", "code"] {
            let mut v: Vec<_> = std::fs::read_dir(data::home().join(base)).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p.is_dir()).map(|p| data::tilde(&p)).collect();
            v.sort();
            out.extend(v.into_iter().filter(|d| !out.contains(d)).collect::<Vec<_>>());
        }
        out
    }

    fn modal_key(&mut self, k: KeyEvent) {
        let Some(mut modal) = self.modal.take() else { return };
        match &mut modal {
            Modal::Help | Modal::Info { .. } => {
                if !matches!(k.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q' | '?')) {
                    self.modal = Some(modal);
                }
            }
            Modal::Confirm { act, .. } => match k.code {
                KeyCode::Enter | KeyCode::Char('j' | 'y') => self.act(act.clone()),
                KeyCode::Esc | KeyCode::Char('n' | 'q') => {}
                _ => self.modal = Some(modal),
            },
            Modal::Form(f) => {
                match k.code {
                    KeyCode::Esc => return,
                    KeyCode::Enter => match self.submit(f) {
                        Ok(()) => return,
                        Err(e) => f.error = e,
                    },
                    KeyCode::Up | KeyCode::Down if k.modifiers.contains(KeyModifiers::CONTROL) => {
                        if f.kind == FormKind::Folder {
                            let dirs = self.known_dirs();
                            if !dirs.is_empty() {
                                let n = dirs.len();
                                let d = match dirs.iter().position(|d| *d == f.fields[0].get()) {
                                    None => 0,
                                    Some(i) if k.code == KeyCode::Down => (i + 1) % n,
                                    Some(i) => (i + n - 1) % n,
                                };
                                f.fields[0].input = Input::Text { cursor: dirs[d].chars().count(), value: dirs[d].clone() };
                            }
                        }
                    }
                    KeyCode::Tab | KeyCode::Down => f.focus = (f.focus + 1) % f.fields.len(),
                    KeyCode::BackTab | KeyCode::Up => f.focus = (f.focus + f.fields.len() - 1) % f.fields.len(),
                    code => {
                        f.error.clear();
                        edit_field(&mut f.fields[f.focus].input, code, k.modifiers);
                    }
                }
                self.modal = Some(modal);
            }
        }
    }

    fn submit(&mut self, f: &Form) -> Result<(), String> {
        let v: Vec<String> = f.fields.iter().map(Field::get).collect();
        match f.kind {
            FormKind::Folder => {
                if !data::untilde(&v[0]).is_dir() {
                    return Err(tf!("Folder not found: {}", "Ordner nicht gefunden: {}", v[0]));
                }
                self.draft_dir = v[0].clone();
            }
            FormKind::McpAdd => {
                if v[0].is_empty() || v[0].starts_with('-') || !v[0].chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)) {
                    return Err(t("Name: only letters, digits, - and _", "Name: nur Buchstaben, Ziffern, - und _").into());
                }
                let mut args = strings(&["mcp", "add", "--scope", "user", "--transport", &v[1], &v[0]]);
                if v[1] == "stdio" {
                    let cmd = claude::split_command(&v[2])?;
                    if cmd.is_empty() {
                        return Err(t("Please enter a command", "Bitte einen Befehl angeben").into());
                    }
                    args.push("--".into());
                    args.extend(cmd);
                } else if v[2].starts_with("http://") || v[2].starts_with("https://") {
                    args.push(v[2].clone());
                } else {
                    return Err(t("The URL must start with http:// or https://", "Die URL muss mit http:// oder https:// beginnen").into());
                }
                self.claude(args, MCP);
            }
            FormKind::PluginAdd => {
                if v[0].is_empty() || v[0].starts_with('-') || v[0].contains(char::is_whitespace) {
                    return Err(t("Please enter a plugin name", "Bitte einen Plugin-Namen angeben").into());
                }
                self.claude(strings(&["plugin", "install", &v[0]]), PLUGINS);
            }
            FormKind::Setting(i) => {
                let val = SETTINGS[i].parse(&v[0])?;
                self.save_setting(i, val);
            }
        }
        Ok(())
    }

    fn act(&mut self, a: Act) {
        match a {
            Act::Fork(s, text) => self.resume(&s, true, false, text),
            Act::Close(id) => self.close = Some(id),
            Act::Quit => self.quit = true,
            Act::Logout => self.logout = true,
            Act::ExtRemove(id) => self.ext_remove = Some(id),
            Act::Stop(id) => self.claude(strings(&["stop", &id]), SESSIONS),
            Act::McpRemove(n) => self.claude(strings(&["mcp", "remove", &n]), MCP),
            Act::PluginRemove(n) => self.claude(strings(&["plugin", "uninstall", &n]), PLUGINS),
            Act::Delete(s) => {
                // Zwischen Frage und Antwort könnte sie gestartet worden sein.
                if data::live().contains_key(&s.id) {
                    self.status = t("The session has been started meanwhile. Not deleted.", "Die Sitzung läuft inzwischen. Nicht gelöscht.").into();
                    return;
                }
                let paths: Vec<_> = [s.path.clone(), s.side_dir()].into_iter().filter(|p| p.exists()).collect();
                match trash::delete_all(&paths) {
                    Ok(()) => {
                        self.sessions.retain(|x| x.id != s.id);
                        self.status = tf!("Moved to trash: {}", "Im Papierkorb: {}", s.title());
                    }
                    Err(e) => self.modal = Some(Modal::Info { title: t("Could not delete", "Löschen fehlgeschlagen").into(), text: e.to_string() }),
                }
                self.refresh();
            }
        }
    }
}

fn byte(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(i, _)| i)
}

fn insert(value: &mut String, cursor: &mut usize, c: char) {
    value.insert(byte(value, *cursor), c);
    *cursor += 1;
}

fn edit_field(input: &mut Input, code: KeyCode, mods: KeyModifiers) {
    match input {
        Input::Choice { options, idx } => match code {
            KeyCode::Right | KeyCode::Char(' ') => *idx = (*idx + 1) % options.len(),
            KeyCode::Left => *idx = (*idx + options.len() - 1) % options.len(),
            _ => {}
        },
        Input::Text { value, cursor } => match code {
            KeyCode::Char('u') if mods.contains(KeyModifiers::CONTROL) => {
                value.clear();
                *cursor = 0;
            }
            KeyCode::Char(c) if !mods.contains(KeyModifiers::CONTROL) => insert(value, cursor, c),
            KeyCode::Backspace if *cursor > 0 => {
                *cursor -= 1;
                value.remove(byte(value, *cursor));
            }
            KeyCode::Delete if *cursor < value.chars().count() => drop(value.remove(byte(value, *cursor))),
            KeyCode::Left => *cursor = cursor.saturating_sub(1),
            KeyCode::Right => *cursor = (*cursor + 1).min(value.chars().count()),
            KeyCode::Home => *cursor = 0,
            KeyCode::End => *cursor = value.chars().count(),
            _ => {}
        },
    }
}
