//! Aufrufe des `claude`-Programms und Zugriff auf settings.json.
use crate::lang::{t, tf};
use crate::data::claude_dir;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Standard `claude`; mit CDECK_CLAUDE austauschbar.
pub fn program() -> String {
    std::env::var("CDECK_CLAUDE").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "claude".into())
}

/// Führt claude ohne Terminal aus und liefert die Ausgabe.
pub fn capture(args: &[String]) -> Result<String, String> {
    let out = Command::new(program())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| tf!("Cannot start {}: {e}", "{} lässt sich nicht starten: {e}", program()))?;
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if out.status.success() {
        Ok(stdout)
    } else {
        Err(if stderr.is_empty() { stdout } else { stderr })
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Mcp {
    pub name: String,
    pub target: String,
    pub status: String,
}

/// Zeilen der Form `name: ziel - ✔ Connected`.
pub fn parse_mcp(text: &str) -> Vec<Mcp> {
    text.lines()
        .filter_map(|l| {
            let (rest, status) = l.trim().rsplit_once(" - ")?;
            let (name, target) = rest.split_once(": ")?;
            Some(Mcp { name: name.into(), target: target.into(), status: status.into() })
        })
        .collect()
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Plugin {
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub scope: String,
    pub enabled: bool,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub summary: Option<String>,
}

impl Plugin {
    pub fn builtin(&self) -> bool {
        self.id.ends_with("@builtin")
    }
}

/// Zerlegt eine Befehlszeile; kennt '…', "…" und Backslash.
pub fn split_command(s: &str) -> Result<Vec<String>, String> {
    let (mut out, mut cur, mut open, mut quote) = (Vec::new(), String::new(), false, None);
    let mut it = s.chars();
    while let Some(c) = it.next() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some('\''), c) => cur.push(c),
            (_, '\\') => {
                cur.push(it.next().ok_or(t("Trailing backslash", "Backslash am Ende"))?);
                open = true;
            }
            (Some(_), c) => cur.push(c),
            (None, '\'' | '"') => {
                quote = Some(c);
                open = true;
            }
            (None, c) if c.is_whitespace() => {
                if open {
                    out.push(std::mem::take(&mut cur));
                    open = false;
                }
            }
            (None, c) => {
                cur.push(c);
                open = true;
            }
        }
    }
    if quote.is_some() {
        return Err(t("Unclosed quote", "Anführungszeichen nicht geschlossen").into());
    }
    if open {
        out.push(cur);
    }
    Ok(out)
}

pub enum Kind {
    Choice(&'static [&'static str]),
    Bool,
    Number,
    Text,
}

pub struct Setting {
    pub key: &'static str,
    pub label: [&'static str; 2],
    pub hint: [&'static str; 2],
    pub kind: Kind,
}

pub const SETTINGS: &[Setting] = &[
    Setting { key: "model", label: ["Model", "Modell"], hint: ["Default model for new sessions", "Standardmodell für neue Sitzungen"], kind: Kind::Choice(&["opus", "sonnet", "haiku", "fable"]) },
    Setting { key: "effortLevel", label: ["Effort", "Denkaufwand"], hint: ["How thoroughly Claude works", "Wie gründlich Claude arbeitet"], kind: Kind::Choice(&["low", "medium", "high", "xhigh"]) },
    Setting { key: "permissions.defaultMode", label: ["Permission mode", "Berechtigungsmodus"], hint: ["default = ask, acceptEdits = allow file changes, plan = read only", "default = nachfragen, acceptEdits = Dateiänderungen erlauben, plan = nur lesen"], kind: Kind::Choice(&["default", "acceptEdits", "plan", "auto", "dontAsk"]) },
    Setting { key: "alwaysThinkingEnabled", label: ["Extended thinking", "Erweitertes Denken"], hint: ["Always think at length", "Immer mit ausführlichem Nachdenken"], kind: Kind::Bool },
    Setting { key: "language", label: ["Reply language", "Antwortsprache"], hint: ["e.g. german", "z. B. german"], kind: Kind::Text },
    Setting { key: "theme", label: ["Color theme", "Farbschema"], hint: ["Look of Claude Code", "Aussehen von Claude Code"], kind: Kind::Choice(&["auto", "dark", "light", "dark-daltonized", "light-daltonized", "dark-ansi", "light-ansi"]) },
    Setting { key: "editorMode", label: ["Input mode", "Eingabemodus"], hint: ["Key bindings of the input line", "Tastenbelegung der Eingabezeile"], kind: Kind::Choice(&["normal", "vim"]) },
    Setting { key: "verbose", label: ["Verbose output", "Ausführliche Ausgabe"], hint: ["Show full tool output", "Werkzeugausgaben ungekürzt zeigen"], kind: Kind::Bool },
    Setting { key: "spinnerTipsEnabled", label: ["Tips while waiting", "Tipps beim Warten"], hint: ["Hints while Claude is working", "Hinweise, während Claude arbeitet"], kind: Kind::Bool },
    Setting { key: "cleanupPeriodDays", label: ["Keep sessions (days)", "Sitzungen behalten (Tage)"], hint: ["Claude Code deletes older sessions itself. Default: 30", "Ältere Sitzungen löscht Claude Code selbst. Standard: 30"], kind: Kind::Number },
    Setting { key: "autoUpdatesChannel", label: ["Update channel", "Update-Kanal"], hint: ["stable = slightly older but better tested", "stable = etwas älter, dafür erprobter"], kind: Kind::Choice(&["latest", "stable"]) },
];

impl Setting {
    /// Mögliche Werte; der leere Eintrag steht für „nicht gesetzt“.
    pub fn options(&self) -> Option<Vec<Option<Value>>> {
        let mut v = vec![None];
        match self.kind {
            Kind::Choice(o) => v.extend(o.iter().map(|s| Some(Value::from(*s)))),
            Kind::Bool => v.extend([Some(true.into()), Some(false.into())]),
            _ => return None,
        }
        Some(v)
    }

    pub fn parse(&self, s: &str) -> Result<Option<Value>, String> {
        let s = s.trim();
        if s.is_empty() {
            return Ok(None);
        }
        match self.kind {
            Kind::Number => match s.parse::<u32>() {
                Ok(n) if n >= 1 => Ok(Some(n.into())),
                _ => Err(t("Please enter a whole number of 1 or more", "Bitte eine ganze Zahl ab 1 eingeben").into()),
            },
            _ => Ok(Some(s.into())),
        }
    }
}

pub fn show(v: Option<&Value>) -> String {
    match v {
        None => t("Default", "Standard").into(),
        Some(Value::Bool(true)) => t("on", "an").into(),
        Some(Value::Bool(false)) => t("off", "aus").into(),
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
    }
}

pub fn settings_path() -> PathBuf {
    claude_dir().join("settings.json")
}

pub fn load_settings(path: &Path) -> Result<Map<String, Value>, String> {
    match fs::read_to_string(path) {
        Ok(s) if s.trim().is_empty() => Ok(Map::new()),
        Ok(s) => serde_json::from_str(&s).map_err(|e| tf!("settings.json is invalid: {e}", "settings.json ist ungültig: {e}")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
        Err(e) => Err(tf!("Cannot read settings.json: {e}", "settings.json nicht lesbar: {e}")),
    }
}

pub fn get<'a>(m: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    match key.split_once('.') {
        Some((a, b)) => m.get(a)?.get(b),
        None => m.get(key),
    }
}

/// Ändert genau einen Schlüssel. Liest frisch, sichert den alten Stand
/// und ersetzt die Datei atomar.
pub fn save_setting(path: &Path, key: &str, val: Option<Value>) -> Result<Map<String, Value>, String> {
    let err = |e: std::io::Error| tf!("Could not save: {e}", "Speichern fehlgeschlagen: {e}");
    // Symlinks (Dotfiles) erhalten statt ersetzen.
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let mut root = load_settings(&real)?;
    let (parent, leaf) = key.split_once('.').map_or((None, key), |(a, b)| (Some(a), b));
    let target = match parent {
        Some(p) => root
            .entry(p)
            .or_insert_with(|| Map::new().into())
            .as_object_mut()
            .ok_or_else(|| tf!("“{p}” in settings.json is not an object", "„{p}“ ist in settings.json kein Objekt"))?,
        None => &mut root,
    };
    match val {
        Some(v) => drop(target.insert(leaf.into(), v)),
        None => drop(target.shift_remove(leaf)),
    }
    if let Some(p) = parent
        && root[p].as_object().is_some_and(|o| o.is_empty())
    {
        root.shift_remove(p);
    }
    let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())? + "\n";
    let tmp = real.with_extension(format!("json.cdeck-{}", std::process::id()));
    if real.exists() {
        // copy übernimmt die Dateirechte (0600) für Sicherung und neue Datei.
        fs::copy(&real, real.with_extension("json.cdeck-bak")).map_err(err)?;
        fs::copy(&real, &tmp).map_err(err)?;
    }
    fs::write(&tmp, text).map_err(err)?;
    fs::rename(&tmp, &real).map_err(err)?;
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn befehle_zerlegen() {
        let ok = |s| split_command(s).unwrap();
        assert_eq!(ok(r#"npx -y "a b" 'c\d' e\ f """#), ["npx", "-y", "a b", r"c\d", "e f", ""]);
        assert!(split_command("'offen").is_err());
    }

    #[test]
    fn mcp_ausgabe() {
        let m = parse_mcp("Checking MCP server health…\n\nplugin:a:b: npx x - y - ✔ Connected\n");
        assert_eq!(m, [Mcp { name: "plugin:a:b".into(), target: "npx x - y".into(), status: "✔ Connected".into() }]);
    }

    #[test]
    fn einstellungen_bleiben_erhalten() {
        let dir = std::env::temp_dir().join(format!("cdeck-set-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("settings.json");
        fs::write(&p, r#"{"z":1,"hooks":{"a":[1]},"permissions":{"allow":["x"]}}"#).unwrap();
        save_setting(&p, "permissions.defaultMode", Some("plan".into())).unwrap();
        save_setting(&p, "model", Some("opus".into())).unwrap();
        let m = save_setting(&p, "permissions.defaultMode", None).unwrap();
        assert_eq!(Value::from(m).to_string(), r#"{"z":1,"hooks":{"a":[1]},"permissions":{"allow":["x"]},"model":"opus"}"#);
        fs::write(&p, "{kaputt").unwrap();
        assert!(save_setting(&p, "model", None).is_err());
        assert_eq!(fs::read_to_string(&p).unwrap(), "{kaputt");
        fs::remove_dir_all(dir).unwrap();
    }
}
