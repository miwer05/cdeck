//! Gespräch mit Claude Code ohne Terminal: `claude -p` mit Ein- und Ausgabe als
//! JSON-Zeilen, dieselbe Schnittstelle wie bei Editor-Erweiterungen.
use crate::claude;
use crate::data;
use crate::gui::Part;
use crate::lang::{t, tf};
use eframe::egui;
use serde_json::{Value, json};
use std::cell::OnceCell;
use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

/// Von sehr langen Verläufen wird nur das Ende geladen.
const MAX_READ: u64 = 96 << 20;
const MAX_RESULT: usize = 20_000;

pub struct Tool {
    pub id: String,
    pub name: String,
    pub input: Value,
    pub result: Option<String>,
    pub failed: bool,
    /// Zeilen mit Kennzeichen '+', '-' oder ' '.
    pub diff: Vec<(char, String)>,
    /// Vom Nutzer auf- oder zugeklappt.
    pub open: Option<bool>,
    /// Werkzeugaufrufe eines Unteragenten.
    pub steps: usize,
}

pub enum Item {
    User(String),
    Text(String, OnceCell<Vec<Part>>),
    Tool(Box<Tool>),
    /// Hinweis; `true` = Fehler.
    Note(String, bool),
}

#[derive(Default)]
pub struct Log {
    pub items: Vec<Item>,
    index: HashMap<String, usize>,
    pub model: Option<String>,
    /// Tokens im Kontext bei der letzten Antwort.
    pub context: u64,
    /// Der Anfang wurde nicht geladen.
    pub cut: bool,
    /// Ab hier gehören die Einträge zum laufenden Schritt.
    pub turn: usize,
}

fn text_of(content: &Value) -> String {
    match content {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .filter_map(|b| match b["type"].as_str()? {
                "text" => b["text"].as_str().map(String::from),
                "image" => Some(t("[image]", "[Bild]").into()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

fn between<'a>(s: &'a str, tag: &str) -> Option<&'a str> {
    let (_, r) = s.split_once(&format!("<{tag}>"))?;
    Some(r.split_once(&format!("</{tag}>"))?.0.trim())
}

/// Geänderte Zeilen mit etwas Umgebung.
fn simple_diff(old: &str, new: &str) -> Vec<(char, String)> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    let pre = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let max = a.len().min(b.len()) - pre;
    let post = a.iter().rev().zip(b.iter().rev()).take(max).take_while(|(x, y)| x == y).count();
    let line = |c: char| move |s: &&str| (c, s.to_string());
    let mut out: Vec<_> = a[pre.saturating_sub(2)..pre].iter().map(line(' ')).collect();
    out.extend(a[pre..a.len() - post].iter().map(line('-')));
    out.extend(b[pre..b.len() - post].iter().map(line('+')));
    out.extend(a[a.len() - post..].iter().take(2).map(line(' ')));
    out
}

/// Änderung, wie sie aus dem Aufruf hervorgeht.
pub fn input_diff(name: &str, input: &Value) -> Vec<(char, String)> {
    let s = |k: &str| input[k].as_str().unwrap_or_default();
    match name {
        "Edit" => simple_diff(s("old_string"), s("new_string")),
        "Write" => s("content").lines().map(|l| ('+', l.to_string())).collect(),
        "NotebookEdit" => s("new_source").lines().map(|l| ('+', l.to_string())).collect(),
        _ => vec![],
    }
}

fn patch(result: &Value) -> Vec<(char, String)> {
    let mut out = vec![];
    for h in result["structuredPatch"].as_array().into_iter().flatten() {
        if !out.is_empty() {
            out.push((' ', "⋯".to_string()));
        }
        for l in h["lines"].as_array().into_iter().flatten().filter_map(Value::as_str) {
            let c = l.chars().next().unwrap_or(' ');
            if c != '\\' {
                out.push((c, l.get(1..).unwrap_or_default().to_string()));
            }
        }
    }
    out
}

impl Log {
    pub fn note(&mut self, s: impl Into<String>, error: bool) {
        self.items.push(Item::Note(s.into(), error));
    }

    fn user_text(&mut self, raw: &str) {
        let s = raw.trim_start();
        if let Some(c) = between(s, "command-name").filter(|_| s.starts_with("<command-")) {
            let args = between(s, "command-args").unwrap_or_default();
            self.items.push(Item::User(format!("{c} {args}").trim().into()));
        } else if let Some(o) = between(s, "local-command-stdout").filter(|o| !o.is_empty()) {
            self.note(data::clean(o), false);
        } else if let Some(u) = data::user_text(raw) {
            self.items.push(Item::User(u));
        }
    }

    /// Ein Eintrag aus der Verlaufsdatei (`file`) oder von der laufenden Sitzung.
    pub fn apply(&mut self, d: &Value, file: bool) {
        let content = &d["message"]["content"];
        let blocks = || content.as_array().into_iter().flatten();
        if let Some(parent) = d["parent_tool_use_id"].as_str() {
            let n = blocks().filter(|b| b["type"] == "tool_use").count();
            if let Some(Item::Tool(x)) = self.index.get(parent).and_then(|i| self.items.get_mut(*i)) {
                x.steps += n;
            }
            return;
        }
        if d["isSidechain"] == true || d["isMeta"] == true {
            return;
        }
        match d["type"].as_str().unwrap_or_default() {
            "assistant" => {
                let m = &d["message"];
                if let Some(model) = m["model"].as_str().filter(|m| *m != "<synthetic>") {
                    self.model = Some(model.into());
                    let u = |k: &str| m["usage"][k].as_u64().unwrap_or(0);
                    self.context = u("input_tokens") + u("cache_creation_input_tokens") + u("cache_read_input_tokens");
                }
                for b in blocks() {
                    match b["type"].as_str().unwrap_or_default() {
                        "text" => {
                            let s = data::clean(b["text"].as_str().unwrap_or_default());
                            if !s.is_empty() && s != "No response requested." {
                                self.items.push(Item::Text(s, OnceCell::new()));
                            }
                        }
                        // Interne Suche nach Werkzeugen, für den Nutzer ohne Belang.
                        "tool_use" if b["name"] != "ToolSearch" => {
                            let (id, name) = (b["id"].as_str().unwrap_or_default(), b["name"].as_str().unwrap_or_default());
                            self.index.insert(id.into(), self.items.len());
                            let diff = input_diff(name, &b["input"]);
                            self.items.push(Item::Tool(Box::new(Tool { id: id.into(), name: name.into(), input: b["input"].clone(), result: None, failed: false, diff, open: None, steps: 0 })));
                        }
                        _ => {}
                    }
                }
            }
            "user" if d["isCompactSummary"] == true => self.note(t("The conversation so far was summarised", "Das bisherige Gespräch wurde zusammengefasst"), false),
            "user" => {
                let mut result = false;
                for b in blocks().filter(|b| b["type"] == "tool_result") {
                    result = true;
                    let Some(i) = b["tool_use_id"].as_str().and_then(|i| self.index.get(i)) else { continue };
                    let Some(Item::Tool(x)) = self.items.get_mut(*i) else { continue };
                    let mut s = data::clean(&text_of(&b["content"]));
                    if let Some((i, _)) = s.char_indices().nth(MAX_RESULT) {
                        s.truncate(i);
                        s.push('…');
                    }
                    x.failed = b["is_error"] == true;
                    x.result = Some(s);
                    let full = if d["toolUseResult"].is_object() { &d["toolUseResult"] } else { &d["tool_use_result"] };
                    let p = patch(full);
                    if !p.is_empty() {
                        x.diff = p;
                    }
                }
                if !result {
                    let s = text_of(content);
                    if s.starts_with("[Request interrupted") {
                        self.note(t("Stopped", "Abgebrochen"), false);
                    } else if file {
                        self.user_text(&s);
                    }
                }
            }
            // Während der Arbeit nachgereichte Eingabe.
            "attachment" if file && d["attachment"]["type"] == "queued_command" => self.user_text(&text_of(&d["attachment"]["prompt"])),
            _ => {}
        }
    }
}

/// Verlauf aus der Datei einer Sitzung; liest nur Neues nach.
pub struct Transcript {
    path: PathBuf,
    offset: u64,
    pub log: Log,
}

impl Transcript {
    pub fn open(path: &Path) -> Self {
        let mut s = Transcript { path: path.into(), offset: 0, log: Log::default() };
        s.read();
        s
    }

    pub fn read(&mut self) {
        let Ok(mut f) = File::open(&self.path) else { return };
        let len = f.metadata().map_or(0, |m| m.len());
        if len < self.offset {
            (self.offset, self.log) = (0, Log::default());
        }
        let mut skip = false;
        if self.offset == 0 && len > MAX_READ {
            self.offset = len - MAX_READ;
            self.log.cut = true;
            skip = true;
        }
        if f.seek(SeekFrom::Start(self.offset)).is_err() {
            return;
        }
        let (mut r, mut buf) = (BufReader::with_capacity(1 << 20, f), vec![]);
        loop {
            buf.clear();
            // Ohne Zeilenende schreibt Claude die Zeile gerade noch.
            if r.read_until(b'\n', &mut buf).is_err() || buf.last() != Some(&b'\n') {
                break;
            }
            self.offset += buf.len() as u64;
            // Interne Protokollzeilen machen oft den größten Teil der Datei aus.
            if !std::mem::take(&mut skip)
                && !buf.starts_with(b"{\"type\":\"api-")
                && let Ok(v) = serde_json::from_slice::<Value>(&buf)
            {
                self.log.apply(&v, true);
            }
        }
    }
}

/// Claude wartet auf eine Entscheidung.
pub struct Ask {
    id: String,
    /// Zugehöriger Werkzeugaufruf im Verlauf.
    pub call: String,
    pub tool: String,
    pub input: Value,
    /// Vorschläge von Claude Code für „immer erlauben“.
    pub always: Vec<Value>,
    pub reason: String,
    pub picks: Vec<Vec<bool>>,
    pub other: Vec<String>,
    pub diff: Vec<(char, String)>,
}

#[derive(Debug, PartialEq)]
pub enum Answer {
    Allow,
    Always,
    /// Plan annehmen und in diesem Modus weiterarbeiten.
    Plan(&'static str),
    Questions,
    Deny,
}

impl Ask {
    fn new(d: &Value) -> Self {
        let r = &d["request"];
        let (tool, input) = (r["tool_name"].as_str().unwrap_or_default().to_string(), r["input"].clone());
        let q: Vec<usize> = input["questions"].as_array().into_iter().flatten().map(|q| q["options"].as_array().map_or(0, Vec::len)).collect();
        Ask {
            id: d["request_id"].as_str().unwrap_or_default().into(),
            call: r["tool_use_id"].as_str().unwrap_or_default().into(),
            diff: input_diff(&tool, &input),
            always: r["permission_suggestions"].as_array().cloned().unwrap_or_default(),
            reason: String::new(),
            other: vec![String::new(); q.len()],
            picks: q.into_iter().map(|n| vec![false; n]).collect(),
            tool,
            input,
        }
    }

    pub fn questions(&self) -> &[Value] {
        self.input["questions"].as_array().map_or(&[], Vec::as_slice)
    }

    pub fn answered(&self) -> bool {
        self.picks.iter().zip(&self.other).all(|(p, o)| p.contains(&true) || !o.trim().is_empty())
    }

    fn reply(&self, a: &Answer) -> Value {
        let set_mode = |m: &str| json!([{"type": "setMode", "mode": m, "destination": "session"}]);
        let allow = |input: &Value| json!({"behavior": "allow", "updatedInput": input});
        let r = match a {
            Answer::Allow => allow(&self.input),
            Answer::Always => {
                let mut r = allow(&self.input);
                r["updatedPermissions"] = self.always.clone().into();
                r
            }
            Answer::Plan(m) => {
                let mut r = allow(&self.input);
                r["updatedPermissions"] = set_mode(m);
                r
            }
            Answer::Questions => {
                let mut input = self.input.clone();
                let mut answers = serde_json::Map::new();
                for (i, q) in self.questions().iter().enumerate() {
                    let mut v: Vec<&str> = self.picks[i].iter().enumerate().filter(|(_, on)| **on).filter_map(|(n, _)| q["options"][n]["label"].as_str()).collect();
                    let o = self.other[i].trim();
                    if !o.is_empty() {
                        v.push(o);
                    }
                    answers.insert(q["question"].as_str().unwrap_or_default().into(), v.join(", ").into());
                }
                input["answers"] = answers.into();
                allow(&input)
            }
            Answer::Deny => match self.reason.trim() {
                // Ohne Begründung hält Claude an und wartet, wie im Terminal.
                "" => json!({"behavior": "deny", "message": "The user doesn't want to proceed with this. Stop and wait for the user.", "interrupt": true}),
                why => json!({"behavior": "deny", "message": format!("The user declined this and said: {why}")}),
            },
        };
        json!({"type": "control_response", "response": {"subtype": "success", "request_id": self.id, "response": r}})
    }
}

pub enum Phase {
    Work,
    Think,
    Write,
    Prepare(String),
    Compact,
}

enum Msg {
    Line(Value),
    End(Option<i32>),
}

/// Laufende Sitzung mit Claude.
pub struct Talk {
    pub id: u64,
    pub cwd: PathBuf,
    pub session: Option<String>,
    pub log: Log,
    /// Antwort, die gerade geschrieben wird.
    pub stream: String,
    pub busy: bool,
    pub since: Instant,
    pub phase: Phase,
    pub asks: VecDeque<Ask>,
    /// Auswahl für Modus, Modell und Aufwand wie in `PILLS`.
    pub pills: [usize; 3],
    pub commands: Vec<(String, String)>,
    pub window: u64,
    /// Auslastung des Abos in Prozent: 5 Stunden, Woche.
    pub limits: Option<(u32, u32)>,
    pub tasks: usize,
    /// Wird beendet; danach auf Wunsch im Terminal öffnen.
    pub closing: bool,
    pub to_terminal: bool,
    pub ended: Option<String>,
    /// Etwas ist fertig oder braucht eine Antwort.
    pub attention: bool,
    started: bool,
    first: Option<String>,
    pid: u32,
    gone: bool,
    count: u64,
    tx: Sender<String>,
    rx: Receiver<Msg>,
    err: Arc<Mutex<String>>,
}

impl Drop for Talk {
    fn drop(&mut self) {
        self.stop_process();
    }
}

/// Kurzname des Modus, wie ihn `PILLS` kennt.
fn mode_index(m: &str) -> usize {
    let m = if m == "default" { "manual" } else { m };
    crate::app::PILLS[0].options.iter().position(|o| *o == m).unwrap_or(0)
}

impl Talk {
    pub fn start(ctx: &egui::Context, id: u64, args: &[String], cwd: &Path, log: Log, session: Option<String>, pills: [usize; 3]) -> Result<Self, String> {
        let mut cmd = Command::new(claude::program());
        // SAFETY: prctl ist zwischen fork und exec erlaubt. Stirbt cdeck, soll Claude nicht allein weiterarbeiten.
        unsafe {
            cmd.pre_exec(|| {
                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                Ok(())
            })
        };
        let mut child = cmd
            .args(["-p", "--input-format", "stream-json", "--output-format", "stream-json", "--verbose", "--include-partial-messages", "--permission-prompt-tool", "stdio"])
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| tf!("Cannot start {}: {e}", "{} lässt sich nicht starten: {e}", claude::program()))?;
        let pid = child.id();
        let (mut stdin, stdout, mut stderr) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), child.stderr.take().unwrap());
        // Schreiben in einem eigenen Thread, damit ein stockender Prozess das Fenster nicht anhält.
        let (tx, out) = channel::<String>();
        std::thread::spawn(move || {
            for l in out {
                if stdin.write_all(l.as_bytes()).and_then(|()| stdin.flush()).is_err() {
                    break;
                }
            }
        });
        let err = Arc::new(Mutex::new(String::new()));
        let e2 = err.clone();
        let errors = std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                let mut s = e2.lock().unwrap();
                if s.len() < 8000 {
                    *s += &String::from_utf8_lossy(&buf[..n]);
                }
            }
        });
        let (itx, rx) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let mut buf = vec![];
            while r.read_until(b'\n', &mut buf).is_ok_and(|n| n > 0) {
                if let Ok(v) = serde_json::from_slice(&buf) {
                    if itx.send(Msg::Line(v)).is_err() {
                        break;
                    }
                    ctx.request_repaint();
                }
                buf.clear();
            }
            let code = child.wait().ok().and_then(|s| s.code());
            let _ = errors.join();
            let _ = itx.send(Msg::End(code));
            ctx.request_repaint();
        });
        let mut me = Talk {
            id,
            cwd: cwd.into(),
            session,
            log,
            stream: String::new(),
            busy: false,
            since: Instant::now(),
            phase: Phase::Work,
            asks: VecDeque::new(),
            pills,
            commands: vec![],
            window: 0,
            limits: None,
            tasks: 0,
            closing: false,
            to_terminal: false,
            ended: None,
            attention: false,
            started: false,
            first: None,
            pid,
            gone: false,
            count: 0,
            tx,
            rx,
            err,
        };
        me.control(json!({"subtype": "initialize"}));
        Ok(me)
    }

    fn write(&self, v: &Value) {
        let _ = self.tx.send(format!("{v}\n"));
    }

    fn control(&mut self, request: Value) {
        self.count += 1;
        self.write(&json!({"type": "control_request", "request_id": format!("cdeck-{}", self.count), "request": request}));
    }

    pub fn send(&mut self, text: &str) {
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        if !self.started {
            self.first.get_or_insert_with(|| text.into());
        }
        self.log.items.push(Item::User(text.into()));
        if !self.busy {
            self.log.turn = self.log.items.len();
            self.busy = true;
            self.since = Instant::now();
            self.phase = Phase::Work;
        }
        self.write(&json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": text}]}}));
    }

    pub fn interrupt(&mut self) {
        self.control(json!({"subtype": "interrupt"}));
    }

    pub fn answer(&mut self, a: Answer) {
        if let Some(q) = self.asks.pop_front() {
            self.write(&q.reply(&a));
        }
    }

    /// Modus, Modell oder Aufwand im laufenden Betrieb ändern.
    pub fn choose(&mut self, i: usize, n: usize) {
        self.pills[i] = n;
        let v = crate::app::PILLS[i].options[n];
        self.control(match i {
            0 => json!({"subtype": "set_permission_mode", "mode": if matches!(v, "" | "manual") { "default" } else { v }}),
            1 => json!({"subtype": "set_model", "model": if v.is_empty() { "default" } else { v }}),
            _ => json!({"subtype": "apply_flag_settings", "settings": {"effortLevel": if v.is_empty() { Value::Null } else { v.into() }}}),
        });
    }

    pub fn close(&mut self) {
        self.closing = true;
        self.stop_process();
    }

    fn stop_process(&self) {
        if !self.gone {
            // SAFETY: einfacher Systemaufruf auf den selbst gestarteten Prozess.
            unsafe { libc::kill(self.pid as i32, libc::SIGTERM) };
        }
    }

    /// Eingabe, die Claude nie erreicht hat, weil der Start fehlschlug.
    pub fn unsent(&mut self) -> Option<String> {
        if self.started { None } else { self.first.take() }
    }

    pub fn poll(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            match m {
                Msg::Line(v) => self.handle(&v),
                Msg::End(code) => {
                    self.gone = true;
                    self.busy = false;
                    self.asks.clear();
                    let e = data::clean(&self.err.lock().unwrap());
                    self.ended = Some(if self.closing {
                        String::new()
                    } else if e.is_empty() {
                        tf!("Claude Code has stopped (code {}).", "Claude Code wurde beendet (Code {}).", code.map_or("?".into(), |c| c.to_string()))
                    } else {
                        e
                    });
                }
            }
        }
    }

    fn handle(&mut self, d: &Value) {
        let s = |v: &Value| v.as_str().unwrap_or_default().to_string();
        match d["type"].as_str().unwrap_or_default() {
            "control_response" => {
                let r = &d["response"];
                if let Some(c) = r["response"]["commands"].as_array() {
                    self.commands = c.iter().map(|c| (s(&c["name"]), s(&c["description"]))).collect();
                    self.commands.sort();
                    if let Some(m) = r["response"]["current_permission_mode"].as_str() {
                        self.pills[0] = mode_index(m);
                    }
                }
                if r["subtype"] == "error" {
                    self.log.note(s(&r["error"]), true);
                }
            }
            "control_request" if d["request"]["subtype"] == "can_use_tool" => {
                self.asks.push_back(Ask::new(d));
                self.attention = true;
            }
            // Was cdeck nicht kennt, ausdrücklich ablehnen, sonst wartet Claude ewig.
            "control_request" => self.write(&json!({"type": "control_response", "response": {"subtype": "error", "request_id": d["request_id"], "error": "Not supported by this client"}})),
            "control_cancel_request" => self.asks.retain(|a| d["request_id"] != a.id.as_str()),
            "stream_event" if d["parent_tool_use_id"].is_null() => {
                let e = &d["event"];
                match e["type"].as_str().unwrap_or_default() {
                    "content_block_start" => {
                        self.stream.clear();
                        self.phase = match e["content_block"]["type"].as_str().unwrap_or_default() {
                            "thinking" | "redacted_thinking" => Phase::Think,
                            "text" => Phase::Write,
                            "tool_use" => Phase::Prepare(s(&e["content_block"]["name"])),
                            _ => Phase::Work,
                        };
                    }
                    "content_block_delta" => self.stream += e["delta"]["text"].as_str().unwrap_or_default(),
                    _ => {}
                }
            }
            "system" => match d["subtype"].as_str().unwrap_or_default() {
                "init" => {
                    self.started = true;
                    self.session = Some(s(&d["session_id"]));
                    self.pills[0] = mode_index(&s(&d["permissionMode"]));
                    if !self.busy {
                        // Claude macht von selbst weiter, etwa nach einer Hintergrundaufgabe.
                        self.busy = true;
                        self.since = Instant::now();
                    }
                    self.phase = Phase::Work;
                }
                "status" => {
                    if let Some(m) = d["permissionMode"].as_str() {
                        self.pills[0] = mode_index(m);
                    }
                    self.phase = if d["status"] == "compacting" { Phase::Compact } else { Phase::Work };
                }
                "compact_boundary" => self.log.note(t("The conversation so far was summarised", "Das bisherige Gespräch wurde zusammengefasst"), false),
                "background_tasks_changed" => self.tasks = d["tasks"].as_array().map_or(0, Vec::len),
                _ => {}
            },
            "conversation_reset" => {
                self.log = Log::default();
                self.session = Some(s(&d["new_conversation_id"]));
                self.log.note(t("New conversation. The previous one stays in the list.", "Neues Gespräch. Das vorige bleibt in der Liste."), false);
            }
            "rate_limit_event" => {
                let w = &d["rate_limit_info"]["unifiedWindows"];
                let p = |k: &str| w[k]["utilization"].as_f64().map(|u| (u * 100.0).round() as u32);
                if let (Some(a), Some(b)) = (p("five_hour"), p("seven_day")) {
                    self.limits = Some((a, b));
                }
            }
            "result" => {
                self.started = true;
                self.stream.clear();
                self.busy = d["queued_turn_count"].as_u64().unwrap_or(0) > 0;
                self.attention = true;
                if let Some(id) = d["session_id"].as_str() {
                    self.session = Some(id.into());
                }
                let w = d["modelUsage"].as_object().into_iter().flatten().filter_map(|(_, m)| m["contextWindow"].as_u64()).max();
                self.window = w.unwrap_or(self.window);
                let stopped = d["terminal_reason"].as_str().is_some_and(|r| r.starts_with("aborted"));
                if d["is_error"] == true && !stopped {
                    let mut e = s(&d["result"]);
                    if e.is_empty() {
                        e = d["errors"].as_array().into_iter().flatten().filter_map(Value::as_str).collect::<Vec<_>>().join("\n");
                    }
                    if !e.is_empty() && !matches!(self.log.items.last(), Some(Item::Text(l, _)) if *l == e.trim()) {
                        self.log.note(e, true);
                    }
                }
            }
            ty @ ("assistant" | "user") => {
                if ty == "assistant" && d["parent_tool_use_id"].is_null() {
                    self.stream.clear();
                }
                self.log.apply(d, false);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;

    fn kinds(l: &Log) -> Vec<String> {
        l.items
            .iter()
            .map(|i| match i {
                Item::User(s) => format!("U:{s}"),
                Item::Text(s, _) => format!("T:{s}"),
                Item::Tool(x) => format!("W:{}:{:?}:{}", x.name, x.result, x.failed),
                Item::Note(s, e) => format!("N:{s}:{e}"),
            })
            .collect()
    }

    #[test]
    fn verlauf_aus_datei() {
        let p = std::env::temp_dir().join(format!("cdeck-chat-{}.jsonl", std::process::id()));
        let lines = [
            r#"{"type":"user","message":{"content":"Hallo"}}"#,
            r#"{"type":"user","isMeta":true,"message":{"content":"unsichtbar"}}"#,
            r#"{"type":"user","message":{"content":"<command-name>/review</command-name><command-args>42</command-args>"}}"#,
            r#"{"type":"assistant","message":{"model":"claude-x","usage":{"input_tokens":5,"cache_read_input_tokens":7},"content":[{"type":"thinking","thinking":""},{"type":"text","text":"Gern."},{"type":"tool_use","id":"a","name":"Edit","input":{"file_path":"/x","old_string":"1\n2\n3","new_string":"1\nzwei\n3"}}]}}"#,
            r#"{"type":"assistant","parent_tool_use_id":"a","message":{"content":[{"type":"tool_use","id":"b","name":"Read","input":{}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"a","content":[{"type":"text","text":"ok"}]}]},"toolUseResult":{"structuredPatch":[{"lines":[" 1","-2","+zwei","\\ No newline"]}]}}"#,
            r#"{"type":"attachment","attachment":{"type":"queued_command","prompt":"und noch"}}"#,
            r#"{"type":"user","message":{"content":[{"type":"text","text":"[Request interrupted by user]"}]}}"#,
        ];
        std::fs::write(&p, lines.join("\n") + "\n{\"type\":\"user\",\"mess").unwrap();
        let mut x = Transcript::open(&p);
        assert_eq!(kinds(&x.log), ["U:Hallo", "U:/review 42", "T:Gern.", "W:Edit:Some(\"ok\"):false", "U:und noch", "N:Stopped:false"]);
        assert_eq!((x.log.context, x.log.model.as_deref()), (12, Some("claude-x")));
        let Item::Tool(w) = &x.log.items[3] else { panic!() };
        assert_eq!((w.steps, w.diff.len()), (1, 3));
        // Die halbe Zeile wird erst gelesen, wenn sie fertig ist.
        std::fs::write(&p, lines.join("\n") + "\n{\"type\":\"user\",\"message\":{\"content\":\"weiter\"}}\n").unwrap();
        x.read();
        assert_eq!(kinds(&x.log).last().unwrap(), "U:weiter");
        std::fs::remove_file(p).unwrap();
    }

    #[test]
    fn unterschiede() {
        let d = simple_diff("a\nb\nc\nd\ne", "a\nb\nX\nd\ne");
        assert_eq!(d.iter().map(|l| l.0).collect::<String>(), "  -+  ");
        assert_eq!(simple_diff("a", "a\nb").iter().map(|l| l.0).collect::<String>(), " +");
        assert!(simple_diff("", "").is_empty());
    }

    #[test]
    fn antworten() {
        let d = |tool: &str, input: Value| json!({"request_id": "r", "request": {"tool_name": tool, "input": input, "permission_suggestions": [{"type": "x"}]}});
        let mut a = Ask::new(&d("Bash", json!({"command": "ls"})));
        let r = |a: &Ask, w: Answer| a.reply(&w)["response"]["response"].clone();
        assert!(r(&a, Answer::Allow)["updatedPermissions"].is_null());
        assert_eq!(r(&a, Answer::Always)["updatedPermissions"][0]["type"], "x");
        assert_eq!(r(&a, Answer::Deny)["interrupt"], true);
        a.reason = "lieber find".into();
        assert!(r(&a, Answer::Deny)["interrupt"].is_null() && r(&a, Answer::Deny)["message"].as_str().unwrap().ends_with("lieber find"));
        let mut q = Ask::new(&d("AskUserQuestion", json!({"questions": [{"question": "F?", "options": [{"label": "A"}, {"label": "B"}]}]})));
        assert!(!q.answered());
        q.picks[0] = vec![true, true];
        q.other[0] = "C".into();
        assert!(q.answered());
        assert_eq!(r(&q, Answer::Questions)["updatedInput"]["answers"]["F?"], "A, B, C");
    }

    /// Ganzes Gespräch mit einem nachgebauten claude, samt Freigabe und Ende.
    #[test]
    fn gespraech() {
        let dir = std::env::temp_dir().join(format!("cdeck-talk-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("claude");
        std::fs::write(&bin, r#"#!/bin/sh
read -r a; echo '{"type":"control_response","response":{"subtype":"success","response":{"commands":[{"name":"compact","description":"x"}],"current_permission_mode":"plan"}}}'
read -r a; echo '{"type":"system","subtype":"init","session_id":"s1","permissionMode":"default"}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hal"}}}'
echo '{"type":"control_request","request_id":"q","request":{"subtype":"can_use_tool","tool_name":"Bash","input":{"command":"ls"}}}'
echo '{"type":"control_request","request_id":"fremd","request":{"subtype":"unbekannt"}}'
read -r fremd; read -r b; echo "$b" > antwort
echo '{"type":"assistant","message":{"content":[{"type":"text","text":"Hallo"}]}}'
echo '{"type":"result","is_error":false,"session_id":"s1"}'
read -r c; echo kaputt >&2; exit 3
"#).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: Kein anderer Test benutzt diese Variable.
        unsafe { std::env::set_var("CDECK_CLAUDE", &bin) };
        let mut k = Talk::start(&egui::Context::default(), 1, &[], &dir, Log::default(), None, [0; 3]).unwrap();
        k.send("hi");
        let wait = |k: &mut Talk, f: &dyn Fn(&Talk) -> bool| {
            let t = Instant::now();
            while !f(k) {
                assert!(t.elapsed() < Duration::from_secs(5), "{:?}", kinds(&k.log));
                std::thread::sleep(Duration::from_millis(5));
                k.poll();
            }
        };
        wait(&mut k, &|k| !k.asks.is_empty());
        assert_eq!((k.stream.as_str(), k.pills[0], k.commands.len(), k.busy), ("Hal", 1, 1, true));
        assert!(k.unsent().is_none());
        k.answer(Answer::Allow);
        wait(&mut k, &|k| !k.busy);
        assert_eq!(kinds(&k.log), ["U:hi", "T:Hallo"]);
        assert!(std::fs::read_to_string(dir.join("antwort")).unwrap().contains("\"allow\""));
        assert_eq!(k.session.as_deref(), Some("s1"));
        k.send("ende");
        wait(&mut k, &|k| k.ended.is_some());
        assert_eq!(k.ended.as_deref(), Some("kaputt"));
        drop(k);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
