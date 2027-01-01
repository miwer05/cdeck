//! Liest Claude Codes lokale Daten: Transkripte, laufende Sitzungen, Dateien.
use crate::lang::{t, tf};
use chrono::{DateTime, Local, NaiveDate};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const PREVIEW_MESSAGES: usize = 60;
const PREVIEW_CHARS: usize = 12_000;

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into())
}

pub fn claude_dir() -> PathBuf {
    std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".claude"))
}

/// Ersetzt das Home-Verzeichnis durch `~`.
pub fn tilde(p: &Path) -> String {
    match p.strip_prefix(home()) {
        Ok(r) if r.as_os_str().is_empty() => "~".into(),
        Ok(r) => format!("~/{}", r.display()),
        Err(_) => p.display().to_string(),
    }
}

pub fn untilde(s: &str) -> PathBuf {
    let s = s.trim();
    if s == "~" {
        home()
    } else if let Some(r) = s.strip_prefix("~/") {
        home().join(r)
    } else {
        s.into()
    }
}

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Usage {
    pub input: u64,
    pub output: u64,
    pub cache_write: u64,
    pub cache_read: u64,
}

impl Usage {
    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.output += o.output;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
    }
}

#[derive(Clone, Debug)]
pub struct Call {
    pub day: NaiveDate,
    pub model: String,
    pub usage: Usage,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub human: bool,
    pub text: String,
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub path: PathBuf,
    pub cwd: Option<PathBuf>,
    pub branch: Option<String>,
    pub custom_title: Option<String>,
    pub ai_title: Option<String>,
    pub first_prompt: Option<String>,
    pub prompts: usize,
    pub modified: SystemTime,
    pub size: u64,
    pub cost: Option<f64>,
    pub model: Option<String>,
    pub messages: VecDeque<Message>,
    /// Ein Eintrag pro API-Antwort (Nachrichten-ID), da Claude Code dieselbe
    /// Antwort auf mehrere Zeilen verteilt.
    pub calls: HashMap<String, Call>,
    /// Bereits gelesene Bytes je Datei (Transkripte werden nur angehängt).
    offsets: HashMap<PathBuf, u64>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Raw<'a> {
    #[serde(rename = "type", default)]
    ty: String,
    cwd: Option<String>,
    git_branch: Option<String>,
    timestamp: Option<String>,
    #[serde(default)]
    is_sidechain: Option<bool>,
    #[serde(default)]
    is_meta: Option<bool>,
    ai_title: Option<String>,
    custom_title: Option<String>,
    #[serde(rename = "totalCostUSD")]
    cost: Option<f64>,
    #[serde(borrow)]
    message: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct RawMsg<'a> {
    id: Option<String>,
    model: Option<String>,
    #[serde(borrow)]
    content: Option<&'a RawValue>,
    usage: Option<RawUsage>,
}

#[derive(Deserialize)]
struct RawUsage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    cache_creation_input_tokens: Option<u64>,
    cache_read_input_tokens: Option<u64>,
}

#[derive(Deserialize)]
struct Block {
    #[serde(rename = "type", default)]
    ty: String,
    text: Option<String>,
    name: Option<String>,
}

/// Entfernt Steuerzeichen (auch ANSI-Sequenzen-Anfänge) und Einfüge-Tags.
pub fn clean(s: &str) -> String {
    s.lines()
        .filter(|l| {
            let t = l.trim_start();
            !t.starts_with("<pasted_content") && !t.starts_with("</pasted_content")
        })
        .map(|l| {
            l.replace('\t', "    ").chars().filter(|c| !c.is_control()).collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn shorten(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// Text einer echten Nutzereingabe; Werkzeugergebnisse und Systemtexte nicht.
fn human_text(content: &RawValue) -> Option<String> {
    let raw = content.get();
    let text = if raw.starts_with('"') {
        serde_json::from_str::<String>(raw).ok()?
    } else {
        let blocks: Vec<Block> = serde_json::from_str(raw).ok()?;
        if blocks.iter().any(|b| b.ty == "tool_result") {
            return None;
        }
        blocks.into_iter().filter(|b| b.ty == "text").filter_map(|b| b.text).collect::<Vec<_>>().join("\n")
    };
    user_text(&text)
}

/// `None`, wenn der Text von Claude Code selbst stammt.
pub fn user_text(text: &str) -> Option<String> {
    const SYSTEM: [&str; 9] = [
        "<command-", "<local-command", "<system-reminder", "<task-notification", "<bash-",
        "Caveat:", "[Request interrupted", "[Image:", "This session is being continued",
    ];
    let t = text.trim_start();
    if SYSTEM.iter().any(|p| t.starts_with(p)) {
        return None;
    }
    Some(clean(text)).filter(|t| !t.is_empty())
}

impl Session {
    fn new(path: &Path) -> Self {
        Session {
            id: path.file_stem().unwrap_or_default().to_string_lossy().into(),
            path: path.into(),
            cwd: None,
            branch: None,
            custom_title: None,
            ai_title: None,
            first_prompt: None,
            prompts: 0,
            modified: SystemTime::UNIX_EPOCH,
            size: 0,
            cost: None,
            model: None,
            messages: VecDeque::new(),
            calls: HashMap::new(),
            offsets: HashMap::new(),
        }
    }

    pub fn title(&self) -> String {
        self.custom_title
            .as_ref()
            .or(self.ai_title.as_ref())
            .or(self.first_prompt.as_ref())
            .map(|t| shorten(&clean(t).split_whitespace().collect::<Vec<_>>().join(" "), 120))
            .unwrap_or_else(|| t("(empty)", "(leer)").into())
    }

    pub fn dir(&self) -> String {
        self.cwd.as_deref().map(tilde).unwrap_or_else(|| "?".into())
    }

    /// Zugehöriger Ordner mit Unteragenten und Werkzeugausgaben.
    pub fn side_dir(&self) -> PathBuf {
        self.path.with_extension("")
    }

    pub fn usage(&self) -> Usage {
        let mut u = Usage::default();
        self.calls.values().for_each(|c| u.add(&c.usage));
        u
    }

    fn push(&mut self, human: bool, text: &str) {
        self.messages.push_back(Message { human, text: shorten(text, PREVIEW_CHARS) });
        if self.messages.len() > PREVIEW_MESSAGES {
            self.messages.pop_front();
        }
    }

    fn line(&mut self, bytes: &[u8], sub: bool) {
        let Ok(r) = serde_json::from_slice::<Raw>(bytes) else { return };
        let side = sub || r.is_sidechain == Some(true);
        if !side {
            if self.cwd.is_none() {
                self.cwd = r.cwd.map(PathBuf::from);
            }
            if let Some(b) = r.git_branch.filter(|b| !b.is_empty() && b != "HEAD") {
                self.branch = Some(b);
            }
        }
        match r.ty.as_str() {
            "ai-title" if !sub => self.ai_title = r.ai_title,
            "custom-title" if !sub => self.custom_title = r.custom_title.filter(|t| !t.is_empty()),
            "cost-state" if !sub => self.cost = r.cost.or(self.cost),
            "user" if !side && r.is_meta != Some(true) => {
                let Some(m) = r.message else { return };
                let Ok(m) = serde_json::from_str::<RawMsg>(m.get()) else { return };
                if let Some(t) = m.content.and_then(human_text) {
                    self.prompts += 1;
                    self.first_prompt.get_or_insert_with(|| shorten(&t, 200));
                    self.push(true, &t);
                }
            }
            "assistant" => {
                let Some(m) = r.message else { return };
                let Ok(m) = serde_json::from_str::<RawMsg>(m.get()) else { return };
                let model = m.model.unwrap_or_default();
                let real = !model.is_empty() && model != "<synthetic>";
                if let (true, Some(id), Some(u), Some(ts)) = (real, m.id, m.usage, r.timestamp.as_deref())
                    && let Ok(ts) = DateTime::parse_from_rfc3339(ts)
                {
                    let usage = Usage {
                        input: u.input_tokens.unwrap_or(0),
                        output: u.output_tokens.unwrap_or(0),
                        cache_write: u.cache_creation_input_tokens.unwrap_or(0),
                        cache_read: u.cache_read_input_tokens.unwrap_or(0),
                    };
                    let day = ts.with_timezone(&Local).date_naive();
                    self.calls.insert(id, Call { day, model: model.clone(), usage });
                }
                if side {
                    return;
                }
                if real {
                    self.model = Some(model);
                }
                let blocks: Vec<Block> =
                    m.content.and_then(|c| serde_json::from_str(c.get()).ok()).unwrap_or_default();
                for b in blocks {
                    match (b.ty.as_str(), b.text, b.name) {
                        ("text", Some(t), _) => {
                            let t = clean(&t);
                            if !t.is_empty() {
                                self.push(false, &t);
                            }
                        }
                        ("tool_use", _, Some(n)) => {
                            // Aufeinanderfolgende Werkzeugaufrufe zusammenfassen.
                            match self.messages.back_mut() {
                                Some(l) if !l.human && l.text.starts_with("⚙ ") => {
                                    if l.text.len() < 200 {
                                        l.text.push_str(&format!(", {n}"));
                                    }
                                }
                                _ => self.push(false, &format!("⚙ {n}")),
                            }
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }

    /// Liest nur neu hinzugekommene, vollständige Zeilen.
    fn read(&mut self, path: &Path, sub: bool) -> std::io::Result<()> {
        let start = self.offsets.get(path).copied().unwrap_or(0);
        let mut f = File::open(path)?;
        if f.metadata()?.len() <= start {
            return Ok(());
        }
        f.seek(SeekFrom::Start(start))?;
        let mut rd = BufReader::with_capacity(1 << 20, f);
        let (mut pos, mut buf) = (start, Vec::new());
        loop {
            buf.clear();
            let n = rd.read_until(b'\n', &mut buf)?;
            if n == 0 || buf.last() != Some(&b'\n') {
                break;
            }
            pos += n as u64;
            if !buf.starts_with(b"{\"type\":\"api-") {
                self.line(&buf, sub);
            }
        }
        self.offsets.insert(path.into(), pos);
        Ok(())
    }
}

fn jsonl_below(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in fs::read_dir(dir).into_iter().flatten().flatten() {
        let (p, Ok(t)) = (e.path(), e.file_type()) else { continue };
        if t.is_dir() {
            jsonl_below(&p, out);
        } else if p.extension().is_some_and(|x| x == "jsonl") {
            out.push(p);
        }
    }
}

fn update(path: &Path, old: Option<Arc<Session>>) -> Option<Arc<Session>> {
    let meta = fs::metadata(path).ok()?;
    let mut subs = Vec::new();
    jsonl_below(&path.with_extension(""), &mut subs);
    let len = |p: &Path| fs::metadata(p).map(|m| m.len()).unwrap_or(0);

    let mut s = match old {
        Some(s) if !s.offsets.iter().any(|(p, o)| len(p) < *o) => {
            if s.size == meta.len() && subs.iter().all(|p| s.offsets.get(p) == Some(&len(p))) {
                return Some(s);
            }
            s
        }
        _ => Arc::new(Session::new(path)),
    };
    let m = Arc::make_mut(&mut s);
    m.read(path, false).ok()?;
    for p in subs {
        let _ = m.read(&p, true);
    }
    m.size = meta.len();
    m.modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    Some(s)
}

#[derive(Default)]
pub struct Scanner {
    known: HashMap<PathBuf, Arc<Session>>,
}

impl Scanner {
    /// Alle Sitzungen, neueste zuerst.
    pub fn scan(&mut self) -> Vec<Arc<Session>> {
        let mut paths = Vec::new();
        for proj in fs::read_dir(claude_dir().join("projects")).into_iter().flatten().flatten() {
            for e in fs::read_dir(proj.path()).into_iter().flatten().flatten() {
                let p = e.path();
                if p.extension().is_some_and(|x| x == "jsonl") && p.is_file() {
                    paths.push(p);
                }
            }
        }
        let jobs: Vec<_> = paths.into_iter().map(|p| { let o = self.known.remove(&p); (p, o) }).collect();
        let queue = std::sync::Mutex::new(jobs);
        let done = std::sync::Mutex::new(Vec::new());
        let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(8);
        std::thread::scope(|sc| {
            for _ in 0..n {
                sc.spawn(|| loop {
                    let Some((p, old)) = queue.lock().unwrap().pop() else { break };
                    if let Some(s) = update(&p, old) {
                        done.lock().unwrap().push(s);
                    }
                });
            }
        });
        let mut all = done.into_inner().unwrap();
        self.known = all.iter().map(|s| (s.path.clone(), s.clone())).collect();
        all.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
        all
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Live {
    pub pid: u32,
    pub session_id: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    proc_start: String,
}

/// Laufende Claude-Prozesse. Die Startzeit wird verglichen, damit eine
/// wiederverwendete PID nicht als laufende Sitzung gilt.
pub fn live() -> HashMap<String, Live> {
    let mut out = HashMap::new();
    for e in fs::read_dir(claude_dir().join("sessions")).into_iter().flatten().flatten() {
        if e.path().extension().is_none_or(|x| x != "json") {
            continue;
        }
        let Some(l) = fs::read(e.path()).ok().and_then(|b| serde_json::from_slice::<Live>(&b).ok()) else { continue };
        let Ok(stat) = fs::read_to_string(format!("/proc/{}/stat", l.pid)) else { continue };
        let start = stat.rsplit_once(')').and_then(|(_, r)| r.split_whitespace().nth(19));
        if l.proc_start.is_empty() || start == Some(l.proc_start.as_str()) {
            out.insert(l.session_id.clone(), l);
        }
    }
    out
}

#[derive(Default)]
pub struct Stats {
    pub days: BTreeMap<NaiveDate, Usage>,
    pub models: Vec<(String, Usage, usize)>,
    pub total: Usage,
    pub cost: f64,
    pub cost_sessions: usize,
}

pub fn stats(sessions: &[Arc<Session>]) -> Stats {
    // Abgezweigte Sitzungen kopieren alte Antworten: global nach ID zählen.
    let mut calls: HashMap<&str, &Call> = HashMap::new();
    let mut st = Stats::default();
    for s in sessions {
        calls.extend(s.calls.iter().map(|(k, v)| (k.as_str(), v)));
        if let Some(c) = s.cost {
            st.cost += c;
            st.cost_sessions += 1;
        }
    }
    let mut models: HashMap<&str, (Usage, usize)> = HashMap::new();
    for c in calls.values() {
        st.total.add(&c.usage);
        st.days.entry(c.day).or_default().add(&c.usage);
        let m = models.entry(&c.model).or_default();
        m.0.add(&c.usage);
        m.1 += 1;
    }
    st.models = models.into_iter().map(|(k, (u, n))| (k.to_string(), u, n)).collect();
    st.models.sort_by(|a, b| b.1.output.cmp(&a.1.output));
    st
}

#[derive(Clone)]
pub struct Doc {
    pub group: &'static str,
    pub path: PathBuf,
}

/// Anweisungen, Einstellungen, Memory, eigene Skills/Agents/Befehle.
pub fn docs(sessions: &[Arc<Session>]) -> Vec<Doc> {
    let c = claude_dir();
    let mut out = vec![
        Doc { group: "Global", path: c.join("CLAUDE.md") },
        Doc { group: "Global", path: c.join("settings.json") },
    ];
    let mut add = |group, path: PathBuf| {
        if path.is_file() && !out.iter().any(|d: &Doc| d.path == path) {
            out.push(Doc { group, path });
        }
    };
    let list = |d: PathBuf| {
        let mut v: Vec<_> = fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).collect();
        v.sort();
        v
    };
    let is_md = |p: &PathBuf| p.extension().is_some_and(|x| x == "md");
    for p in list(c.join("skills")) {
        add("Skill", p.join("SKILL.md"));
    }
    for (g, d) in [("Agent", "agents"), (t("Command", "Befehl"), "commands")] {
        list(c.join(d)).into_iter().filter(is_md).for_each(|p| add(g, p));
    }
    let mut dirs: Vec<_> = sessions.iter().filter_map(|s| s.cwd.clone()).collect();
    dirs.sort();
    dirs.dedup();
    for d in dirs {
        for f in ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md", ".mcp.json", ".claude/settings.json", ".claude/settings.local.json"] {
            add(t("Project", "Projekt"), d.join(f));
        }
    }
    for p in list(c.join("projects")) {
        list(p.join("memory")).into_iter().filter(is_md).for_each(|f| add("Memory", f));
    }
    out
}

pub fn ago(at: SystemTime) -> String {
    let s = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..60 => t("just now", "gerade").into(),
        60..3600 => tf!("{} min ago", "vor {} min", s / 60),
        3600..86400 => tf!("{} h ago", "vor {} h", s / 3600),
        86400..1209600 => tf!("{} d ago", "vor {} T", s / 86400),
        _ => DateTime::<Local>::from(at).format("%d.%m.%Y").to_string(),
    }
}

/// Sehr kurze Altersangabe für die Seitenleiste.
pub fn ago_short(at: SystemTime) -> String {
    let s = at.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..60 => t("now", "jetzt").into(),
        60..3600 => format!("{}m", s / 60),
        3600..86400 => format!("{}h", s / 3600),
        _ => tf!("{}d", "{}T", s / 86400),
    }
}

/// Überschrift der Datumsgruppe in der Seitenleiste.
pub fn group(at: SystemTime) -> &'static str {
    let day = DateTime::<Local>::from(at).date_naive();
    match (Local::now().date_naive() - day).num_days() {
        ..=0 => t("Today", "Heute"),
        1 => t("Yesterday", "Gestern"),
        2..=7 => t("Last 7 days", "Letzte 7 Tage"),
        8..=30 => t("Last 30 days", "Letzte 30 Tage"),
        _ => t("Older", "Älter"),
    }
}

pub fn human(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.1}G", n as f64 / 1e9),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn answer(id: &str, out: u64) -> String {
        format!(
            r#"{{"parentUuid":null,"cwd":"/x","type":"assistant","timestamp":"2027-01-01T12:00:00Z","message":{{"id":"{id}","model":"m","content":[{{"type":"text","text":"hi"}}],"usage":{{"input_tokens":1,"output_tokens":{out}}}}}}}"#
        ) + "\n"
    }

    #[test]
    fn liest_inkrementell_und_zaehlt_antworten_einmal() {
        let dir = std::env::temp_dir().join(format!("cdeck-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("abc.jsonl");
        let mut f = File::create(&p).unwrap();
        write!(f, "{}", r#"{"type":"user","cwd":"/x","message":{"role":"user","content":"Hallo"}}"#.to_string() + "\n").unwrap();
        write!(f, "{}{}", answer("a", 5), answer("a", 5)).unwrap();
        // Unvollständige letzte Zeile darf weder zählen noch verloren gehen.
        let b = answer("b", 7);
        f.write_all(&b.as_bytes()[..40]).unwrap();
        let s = update(&p, None).unwrap();
        assert_eq!((s.usage().output, s.prompts, s.title()), (5, 1, "Hallo".into()));
        f.write_all(&b.as_bytes()[40..]).unwrap();
        let s = update(&p, Some(s)).unwrap();
        assert_eq!((s.usage().output, s.prompts), (12, 1));
        // Dieselbe Antwort in einer zweiten Sitzung wird global nur einmal gezählt.
        assert_eq!(stats(&[s.clone(), s]).total.output, 12);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn werkzeugergebnisse_sind_keine_eingaben() {
        let r = |s: &str| human_text(&RawValue::from_string(s.into()).unwrap());
        assert_eq!(r(r#"[{"type":"tool_result","content":"x"}]"#), None);
        assert_eq!(r(r#""<command-name>/clear</command-name>""#), None);
        assert_eq!(r(r#""\n\n<pasted_content id=\"1\">\nfoo\u001b[1m\n</pasted_content>""#), Some("foo[1m".into()));
    }
}
