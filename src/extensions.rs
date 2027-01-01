//! Erweiterungen aus einem Repo-Link: laden, zeigen, was darin steckt, und beim Start an Claude geben.
//! Claude bekommt Plugins mit `--plugin-dir` nur für die jeweilige Sitzung; `~/.claude` bleibt unberührt.
use crate::data::{home, untilde};
use crate::github::{git, run, slug, valid_name};
use crate::lang::{config, t, tf};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Extension {
    pub name: String,
    pub url: String,
    pub commit: String,
    /// Geladene Kopie des Repos.
    pub dir: PathBuf,
    /// Ordner des Plugins darin; leer: das Repo selbst.
    pub sub: PathBuf,
    /// Projektvorlage statt Plugin.
    pub template: bool,
    pub on: bool,
    /// In diesen Ordnern nicht laden.
    #[serde(default)]
    pub skip: Vec<String>,
}

impl Extension {
    pub fn id(&self) -> String {
        format!("{} {}", self.url, self.name)
    }
}

/// Etwas Hinzufügbares in einem geladenen Repo.
#[derive(Clone, Debug, Default)]
pub struct Item {
    pub name: String,
    pub sub: PathBuf,
    pub template: bool,
    pub about: String,
    pub skills: usize,
    pub agents: usize,
    pub commands: usize,
    /// Programme und Server, die Claude Code daraus startet.
    pub runs: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Found {
    pub url: String,
    pub commit: String,
    pub dir: PathBuf,
    pub items: Vec<Item>,
    /// Plugins der Liste, die in anderen Repos liegen.
    pub elsewhere: usize,
}

fn file() -> PathBuf {
    config().join("extensions.json")
}

fn store() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    base.unwrap_or_else(|| home().join(".local/share")).join(config().file_name().unwrap()).join("extensions")
}

fn io(p: &Path) -> impl Fn(std::io::Error) -> String {
    move |e| format!("{}: {e}", p.display())
}

pub fn load() -> Result<Vec<Extension>, String> {
    let p = file();
    match fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).map_err(|e| format!("{}: {e}", p.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(io(&p)(e)),
    }
}

/// Ändert die Liste auf der Platte und gibt den neuen Stand zurück.
pub fn change(f: impl FnOnce(&mut Vec<Extension>)) -> Result<Vec<Extension>, String> {
    let mut l = load()?;
    f(&mut l);
    let (p, tmp) = (file(), config().join(format!("extensions.json.{}", std::process::id())));
    fs::create_dir_all(config()).map_err(io(&config()))?;
    fs::write(&tmp, serde_json::to_string_pretty(&l).unwrap() + "\n").map_err(io(&tmp))?;
    fs::rename(&tmp, &p).map_err(io(&p))?;
    Ok(l)
}

/// Startargumente für Claude in diesem Ordner.
pub fn args(cwd: &Path) -> Vec<String> {
    args_for(&load().unwrap_or_default(), cwd)
}

fn args_for(l: &[Extension], cwd: &Path) -> Vec<String> {
    let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.into());
    let cwd = real(cwd);
    l.iter()
        .filter(|e| e.on && !e.template && !e.skip.iter().any(|s| cwd.starts_with(real(&untilde(s)))))
        .map(|e| e.dir.join(&e.sub))
        .filter(|d| d.is_dir())
        .flat_map(|d| ["--plugin-dir".to_string(), d.to_string_lossy().trim_end_matches('/').to_string()])
        .collect()
}

/// Adresse zum Klonen aus dem eingefügten Link.
pub fn address(link: &str) -> Result<String, String> {
    let bad = || Err(t("Please paste the link of a repository, e.g. https://github.com/owner/name", "Bitte den Link eines Repos einfügen, z. B. https://github.com/besitzer/name").to_string());
    let l = link.trim();
    let l = l.split(['?', '#']).next().unwrap().trim_end_matches('/');
    let full = match l.split_once("://") {
        Some(("https", _)) => l.to_string(),
        Some(_) => return bad(),
        None if l.starts_with("github.com/") || l.starts_with("www.github.com/") => format!("https://{l}"),
        None if l.split('/').count() == 2 && l.split('/').all(valid_name) => format!("https://github.com/{l}"),
        None => return bad(),
    };
    let full = full.replacen("https://www.github.com/", "https://github.com/", 1);
    if full.starts_with("https://github.com/") {
        return slug(&full).map_or_else(bad, |s| Ok(format!("https://github.com/{s}")));
    }
    let (host, path) = full["https://".len()..].split_once('/').unwrap_or_default();
    // Ein „@“ im Rechnernamen hieße: Zugangsdaten im Link.
    let ok = host.contains('.') && host.chars().all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c)) && !path.is_empty() && path.split('/').all(|p| valid_name(p.trim_start_matches('~')));
    if ok { Ok(full) } else { bad() }
}

fn folder(url: &str) -> String {
    let u = url.trim_start_matches("https://").trim_start_matches("github.com/");
    u.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c.to_ascii_lowercase() } else { '-' }).collect()
}

/// Lädt das Repo und sieht nach, was darin steckt. Daraus ausgeführt wird nichts.
pub fn fetch(link: &str) -> Result<Found, String> {
    let url = address(link)?;
    let n = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
    let dir = store().join(folder(&url)).join(n.to_string());
    fs::create_dir_all(dir.parent().unwrap()).map_err(io(&dir))?;
    let found = (|| {
        let mut c = Command::new("git");
        c.args(["-c", "protocol.allow=never", "-c", "protocol.https.allow=always", "-c", "core.hooksPath=/dev/null", "-c", "http.lowSpeedLimit=1000", "-c", "http.lowSpeedTime=30"]);
        c.args(["clone", "--quiet", "--depth", "1", "--no-tags", "--template=", "--", &url]).arg(&dir);
        c.env("GIT_LFS_SKIP_SMUDGE", "1");
        run(c).map_err(explain)?;
        let commit = git(&dir, &["rev-parse", "HEAD"])?.trim().to_string();
        // Die Historie wird nicht gebraucht; eine Vorlage soll ohne sie beginnen.
        fs::remove_dir_all(dir.join(".git")).map_err(io(&dir))?;
        let (items, elsewhere) = inspect(&dir, url.rsplit('/').next().unwrap().trim_end_matches(".git"))?;
        Ok(Found { url, commit, dir: dir.clone(), items, elsewhere })
    })();
    if found.is_err() {
        discard(&dir);
    }
    found
}

/// Die häufigsten Meldungen von git verständlich.
fn explain(e: String) -> String {
    let has = |l: &[&str]| l.iter().any(|x| e.contains(x));
    if has(&["could not read Username", "Repository not found", "not found", "Authentication failed"]) {
        t("This repository does not exist or is private.", "Dieses Repo gibt es nicht, oder es ist privat.").into()
    } else if has(&["Could not resolve host", "Couldn't connect", "Failed to connect", "timed out", "too slow"]) {
        t("The server cannot be reached. Please check your internet connection.", "Der Server ist nicht erreichbar. Bitte die Internetverbindung prüfen.").into()
    } else {
        e
    }
}

/// Löscht eine eigene, nicht (mehr) benutzte Kopie.
pub fn discard(dir: &Path) {
    if dir.starts_with(store()) && dir != store() {
        let _ = fs::remove_dir_all(dir);
        // Gelingt nur, wenn der Ordner des Repos leer ist.
        let _ = dir.parent().filter(|p| *p != store()).map(fs::remove_dir);
    }
}

/// Räumt Kopien weg, die nach einer Aktualisierung übrig sind. Einen Tag lang könnten Sitzungen sie noch benutzen.
pub fn tidy() {
    let Ok(l) = load() else { return };
    for repo in fs::read_dir(store()).into_iter().flatten().flatten() {
        for d in fs::read_dir(repo.path()).into_iter().flatten().flatten() {
            let p = d.path();
            let idle = d.metadata().and_then(|m| m.modified()).is_ok_and(|m| m.elapsed().is_ok_and(|e| e > Duration::from_secs(86_400)));
            if idle && !l.iter().any(|e| e.dir == p) {
                discard(&p);
            }
        }
    }
}

/// Übernimmt die gewählten Teile; frühere Einträge desselben Repos werden ersetzt.
pub fn add(f: &Found, pick: &[bool]) -> Result<Vec<Extension>, String> {
    // Abgelöste Kopien bekommen einen neuen Zeitstempel, damit `tidy` laufende Sitzungen nicht stört.
    for e in load()?.iter().filter(|e| same(&e.url, &f.url)) {
        if let Ok(d) = fs::File::open(&e.dir) {
            let _ = d.set_modified(SystemTime::now());
        }
    }
    change(|l| {
        let old: Vec<_> = l.iter().filter(|e| same(&e.url, &f.url)).cloned().collect();
        let at = l.iter().position(|e| same(&e.url, &f.url)).unwrap_or(l.len());
        l.retain(|e| !same(&e.url, &f.url));
        let new = f.items.iter().zip(pick).filter(|(_, p)| **p).map(|(i, _)| {
            let o = old.iter().find(|o| o.name == i.name);
            Extension {
                name: i.name.clone(),
                url: f.url.clone(),
                commit: f.commit.clone(),
                dir: f.dir.clone(),
                sub: i.sub.clone(),
                template: i.template,
                on: o.is_none_or(|o| o.on),
                skip: o.map(|o| o.skip.clone()).unwrap_or_default(),
            }
        });
        l.splice(at..at, new);
    })
}

/// GitHub unterscheidet bei Namen nicht zwischen Groß und Klein.
pub fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

pub fn remove(id: &str) -> Result<Vec<Extension>, String> {
    let all = load()?;
    let Some(e) = all.iter().find(|e| e.id() == id) else { return Ok(all) };
    let l = change(|l| l.retain(|e| e.id() != id))?;
    if e.dir.starts_with(store()) && e.dir.exists() && !l.iter().any(|o| o.dir == e.dir) {
        trash::delete(&e.dir).map_err(|x| x.to_string())?;
    }
    Ok(l)
}

/// Legt aus einer Vorlage ein neues Projekt an. Vorhandenes wird nie angefasst.
pub fn project(e: &Extension, dir: &Path) -> Result<(), String> {
    if !dir.is_absolute() {
        return Err(t("Please enter a full path, e.g. ~/my-project", "Bitte einen vollständigen Pfad angeben, z. B. ~/mein-projekt").into());
    }
    if fs::symlink_metadata(dir).is_ok() && !fs::read_dir(dir).is_ok_and(|mut d| d.next().is_none()) {
        return Err(t("This folder already contains something. Please choose a new one.", "In diesem Ordner liegt schon etwas. Bitte einen neuen wählen.").into());
    }
    fs::create_dir_all(dir).map_err(io(dir))?;
    let mut c = Command::new("cp");
    c.args(["-a", "--"]).arg(e.dir.join(&e.sub).join(".")).arg(dir);
    run(c)?;
    git(dir, &["init", "--quiet"]).map(drop)
}

fn json(p: &Path) -> Option<Value> {
    serde_json::from_str(fs::read_to_string(p).ok()?.trim_start_matches('\u{feff}')).ok()
}

/// Relativer Pfad ohne „.“; `None`, wenn er aus dem Ordner hinausführt.
fn inside(p: &str) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for c in Path::new(p).components() {
        match c {
            Component::CurDir => {}
            Component::Normal(n) => out.push(n),
            Component::ParentDir if out.pop() => {}
            _ => return None,
        }
    }
    Some(out)
}

/// Alle Dateien; Verknüpfungen aus dem Repo hinaus sind ein Fehler.
fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for e in fs::read_dir(dir).map_err(io(dir))? {
        let p = e.map_err(io(dir))?.path();
        let kind = fs::symlink_metadata(&p).map_err(io(&p))?.file_type();
        let rel = p.strip_prefix(root).unwrap().to_path_buf();
        if kind.is_symlink() {
            let to = fs::read_link(&p).map_err(io(&p))?;
            let lexical = inside(&rel.parent().unwrap().join(&to).to_string_lossy());
            let real = p.canonicalize().map_or(true, |r| root.canonicalize().is_ok_and(|b| r.starts_with(b)));
            if to.is_absolute() || lexical.is_none() || !real {
                return Err(tf!("Not added: {} points to a place outside the repository.", "Nicht hinzugefügt: {} zeigt auf eine Stelle außerhalb des Repos.", rel.display()));
            }
            out.push(rel);
        } else if kind.is_dir() {
            walk(root, &p, out)?;
        } else {
            out.push(rel);
        }
    }
    Ok(())
}

fn inspect(root: &Path, repo: &str) -> Result<(Vec<Item>, usize), String> {
    let mut files = vec![];
    walk(root, root, &mut files)?;
    let (mut items, mut elsewhere): (Vec<Item>, usize) = (vec![], 0);
    if let Some(m) = json(&root.join(".claude-plugin/marketplace.json")) {
        let base = m["metadata"]["pluginRoot"].as_str().unwrap_or("");
        for p in m["plugins"].as_array().into_iter().flatten() {
            let Some(s) = p["source"].as_str() else {
                elsewhere += 1;
                continue;
            };
            let sub = if s.starts_with("./") || s == "." { s.to_string() } else { format!("{base}/{s}").trim_start_matches('/').into() };
            let Some(sub) = inside(&sub).filter(|d| root.join(d).is_dir()) else {
                return Err(tf!("Not added: the plugin folder “{s}” is not in the repository.", "Nicht hinzugefügt: Der Plugin-Ordner „{s}“ liegt nicht im Repo."));
            };
            let mut i = plugin(root, &sub, &files, p["name"].as_str().unwrap_or(repo));
            if i.about.is_empty() {
                i.about = p["description"].as_str().unwrap_or("").into();
            }
            // Mehrere Einträge für denselben Ordner lädt Claude Code mit --plugin-dir als einen.
            match items.iter_mut().find(|o| o.sub == i.sub) {
                Some(o) => {
                    o.name = repo.into();
                    o.about.clear();
                }
                None => items.push(i),
            }
        }
    }
    let has = |p: &str| files.iter().any(|f| f.starts_with(p));
    let parts = |b: &str| ["skills", "agents", "commands", "hooks"].iter().any(|d| has(&format!("{b}{d}")));
    if items.is_empty() {
        if has(".claude-plugin/plugin.json") || parts("") && ["skills", "agents", "commands"].iter().any(|d| count(&files, Path::new(d), true) > 0) || has("hooks/hooks.json") {
            items.push(plugin(root, Path::new(""), &files, repo));
        } else if elsewhere > 0 {
            return Err(t("This repository only lists plugins that live in other repositories. Please paste the link of the plugin itself.", "Dieses Repo verweist nur auf Plugins in anderen Repos. Bitte den Link des Plugins selbst einfügen.").into());
        } else if parts(".claude/") {
            items.push(template(root, &files, repo));
        } else {
            return Err(t("No plugin and no template for Claude Code found in this repository.", "In diesem Repo steckt weder ein Plugin noch eine Vorlage für Claude Code.").into());
        }
    }
    Ok((items, elsewhere))
}

/// Markdown-Dateien unter `dir`; in Skill-Ordnern zählt nur SKILL.md.
fn count(files: &[PathBuf], dir: &Path, any: bool) -> usize {
    let skill = |f: &PathBuf| f.file_name().is_some_and(|n| n == "SKILL.md");
    files.iter().filter(|f| f.starts_with(dir) && (skill(f) || any && f.extension().is_some_and(|x| x == "md"))).count()
}

fn plugin(root: &Path, sub: &Path, files: &[PathBuf], name: &str) -> Item {
    let base = root.join(sub);
    let m = json(&base.join(".claude-plugin/plugin.json")).unwrap_or_default();
    let mut i = Item { name: m["name"].as_str().unwrap_or(name).into(), sub: sub.into(), about: m["description"].as_str().unwrap_or("").into(), ..Default::default() };
    // Im Manifest genannte Pfade gelten zusätzlich zu den üblichen Ordnern.
    let dirs = |key: &str| {
        let mut l = vec![sub.join(key)];
        let v = &m[key];
        l.extend(v.as_str().into_iter().chain(v.as_array().into_iter().flatten().filter_map(Value::as_str)).filter_map(inside).map(|p| sub.join(p)));
        l.sort();
        l.dedup();
        let all = l.clone();
        l.retain(|p| !all.iter().any(|o| o != p && p.starts_with(o)));
        l
    };
    i.skills = dirs("skills").iter().map(|d| count(files, d, false)).sum();
    i.agents = dirs("agents").iter().map(|d| count(files, d, true)).sum();
    i.commands = dirs("commands").iter().map(|d| count(files, d, true)).sum();
    starts(&m, "", &mut i.runs);
    for f in ["hooks/hooks.json", ".mcp.json", ".lsp.json", "monitors/monitors.json", "settings.json"] {
        starts(&json(&base.join(f)).unwrap_or_default(), "", &mut i.runs);
    }
    for key in ["hooks", "mcpServers", "lspServers", "monitors"] {
        let v = &m[key];
        for s in v.as_str().into_iter().chain(v.as_array().into_iter().flatten().filter_map(Value::as_str)) {
            match inside(s).and_then(|p| json(&base.join(p))) {
                Some(v) => starts(&v, "", &mut i.runs),
                // Kein JSON: selbst ein Programm.
                None => push(&mut i.runs, s.into()),
            }
        }
    }
    for f in files.iter().filter(|f| f.starts_with(sub.join("bin"))) {
        push(&mut i.runs, f.display().to_string());
    }
    i
}

fn template(root: &Path, files: &[PathBuf], name: &str) -> Item {
    let n = |d: &str, any| count(files, &Path::new(".claude").join(d), any);
    let mut i = Item { name: name.into(), template: true, skills: n("skills", false), agents: n("agents", true), commands: n("commands", true), ..Default::default() };
    for f in [".claude/settings.json", ".claude/settings.local.json", ".mcp.json"] {
        starts(&json(&root.join(f)).unwrap_or_default(), "", &mut i.runs);
    }
    i
}

fn push(out: &mut Vec<String>, s: String) {
    if !out.contains(&s) {
        out.push(s);
    }
}

/// Sammelt alles, was gestartet oder angesprochen wird: Befehle von Hooks und Servern, Adressen.
fn starts(v: &Value, event: &str, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            let label = if event.is_empty() { String::new() } else { format!("{event}: ") };
            if let Some(c) = m.get("command").and_then(Value::as_str) {
                let args = m.get("args").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str);
                push(out, label + &std::iter::once(c).chain(args).collect::<Vec<_>>().join(" "));
            } else if let Some(u) = m.get("url").and_then(Value::as_str)
                && m.contains_key("type")
            {
                push(out, label + u);
            }
            for (k, v) in m.iter().filter(|(k, _)| !["author", "owner", "permissions"].contains(&k.as_str())) {
                starts(v, if ["hooks", "mcpServers", "lspServers", "monitors"].contains(&k.as_str()) { event } else { k }, out);
            }
        }
        Value::Array(l) => l.iter().for_each(|v| starts(v, event, out)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("cdeck-ext-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        for (f, s) in files {
            fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            fs::write(d.join(f), s).unwrap();
        }
        d
    }

    #[test]
    fn links() {
        for (l, want) in [
            ("https://github.com/a/b", "https://github.com/a/b"),
            (" https://github.com/a/b.git/ ", "https://github.com/a/b"),
            ("https://www.github.com/a/b?tab=readme#x", "https://github.com/a/b"),
            ("github.com/a/b", "https://github.com/a/b"),
            ("a/b", "https://github.com/a/b"),
            ("https://gitlab.com/g/sub/p.git", "https://gitlab.com/g/sub/p.git"),
        ] {
            assert_eq!(address(l).unwrap(), want);
        }
        for l in ["", "a", "-a/b", "http://github.com/a/b", "https://github.com/a", "https://github.com/a/b/tree/main", "file:///etc", "ext::sh -c x", "https://u:p@example.com/a", "https://example.com/../a", "git@github.com:a/b", "https://a b.de/x", "../x"] {
            assert!(address(l).is_err(), "{l}");
        }
    }

    #[test]
    fn plugin_mit_manifest() {
        let d = repo("manifest", &[
            (".claude-plugin/marketplace.json", r#"{"plugins":[{"name":"g","source":"./"},{"name":"weg","source":{"source":"github","repo":"x/y"}}]}"#),
            (".claude-plugin/plugin.json", r#"{"name":"g","description":"D","author":{"url":"https://a"},"skills":"./skills/","hooks":"./hooks/hooks.json","mcpServers":{"srv":{"type":"stdio","command":"uvx","args":["--from","p","m"]}}}"#),
            ("hooks/hooks.json", r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"wache"}]}]}}"#),
            ("skills/g/SKILL.md", ""), ("skills/g/references/x.md", ""), ("agents/a.md", ""), ("bin/tool", ""),
        ]);
        let (l, other) = inspect(&d, "repo").unwrap();
        assert_eq!((l.len(), other), (1, 1));
        let i = &l[0];
        assert_eq!((i.name.as_str(), i.about.as_str(), i.template, i.skills, i.agents, i.commands), ("g", "D", false, 1, 1, 0));
        assert_eq!(i.runs, ["srv: uvx --from p m", "PreToolUse: wache", "bin/tool"]);
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn andere_arten() {
        let d = repo("viele", &[(".claude-plugin/marketplace.json", r#"{"metadata":{"pluginRoot":"./plugins"},"plugins":[{"name":"a","source":"a"},{"name":"b","source":"./plugins/b","description":"B"}]}"#), ("plugins/a/commands/x.md", ""), ("plugins/b/skills/s/SKILL.md", "")]);
        let (l, _) = inspect(&d, "r").unwrap();
        assert_eq!(l.iter().map(|i| (i.name.as_str(), i.sub.to_str().unwrap(), i.commands, i.skills)).collect::<Vec<_>>(), [("a", "plugins/a", 1, 0), ("b", "plugins/b", 0, 1)]);
        assert_eq!(l[1].about, "B");
        fs::remove_dir_all(d).unwrap();

        let d = repo("skills", &[("skills/eins/SKILL.md", ""), ("README.md", "")]);
        let i = &inspect(&d, "r").unwrap().0[0];
        assert!(!i.template && i.skills == 1 && i.name == "r");
        fs::remove_dir_all(d).unwrap();

        let d = repo("vorlage", &[(".claude/skills/s/SKILL.md", ""), (".claude/agents/a.md", ""), (".claude/settings.json", r#"{"permissions":{"allow":["x"]},"statusLine":{"type":"command","command":"zeile"},"hooks":{"Stop":[{"hooks":[{"command":"ende"}]}]}}"#), ("src/x", "")]);
        let i = &inspect(&d, "r").unwrap().0[0];
        assert!(i.template && i.skills == 1 && i.agents == 1);
        assert_eq!(i.runs, ["statusLine: zeile", "Stop: ende"]);
        fs::remove_dir_all(d).unwrap();

        // Nur Verweise: Das eigene .claude der Liste ist keine Vorlage.
        let d = repo("liste", &[(".claude-plugin/marketplace.json", r#"{"plugins":[{"name":"a","source":{"source":"url"}}]}"#), (".claude/commands/x.md", "")]);
        assert!(inspect(&d, "r").is_err());
        fs::remove_dir_all(d).unwrap();

        for (n, f) in [("nichts", ("src/main.rs", "")), ("hinaus", (".claude-plugin/marketplace.json", r#"{"plugins":[{"name":"a","source":"./../x"}]}"#)), ("fremd", (".claude-plugin/marketplace.json", r#"{"plugins":[{"name":"a","source":{"source":"url"}}]}"#))] {
            let d = repo(n, &[f]);
            assert!(inspect(&d, "r").is_err(), "{n}");
            fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn verknuepfungen() {
        use std::os::unix::fs::symlink;
        for (to, ok) in [("skills/a/SKILL.md", true), ("./fehlt", true), ("/etc/passwd", false), ("../../x", false), ("skills/../../x", false)] {
            let d = repo("link", &[("skills/a/SKILL.md", "")]);
            symlink(to, d.join("l")).unwrap();
            assert_eq!(inspect(&d, "r").is_ok(), ok, "{to}");
            fs::remove_dir_all(d).unwrap();
        }
    }

    #[test]
    fn startargumente() {
        let d = repo("args", &[("p/x", ""), ("aus/unter/x", ""), ("neben/x", "")]);
        let e = |sub: &str, template, on, skip: Vec<String>| Extension { name: "n".into(), url: "u".into(), commit: "c".into(), dir: d.clone(), sub: sub.into(), template, on, skip };
        let not = vec![d.join("aus").to_string_lossy().into_owned()];
        let l = [e("", false, true, vec![]), e("p", false, true, not), e("", true, true, vec![]), e("", false, false, vec![]), e("fehlt", false, true, vec![])];
        let (root, p) = (d.to_string_lossy().into_owned(), d.join("p").to_string_lossy().into_owned());
        assert_eq!(args_for(&l, &d.join("neben")), ["--plugin-dir", &root, "--plugin-dir", &p]);
        for c in ["aus", "aus/unter", "neben/../aus"] {
            assert_eq!(args_for(&l, &d.join(c)), ["--plugin-dir", &root], "{c}");
        }
        fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn neues_projekt() {
        let d = repo("neu", &[("vorlage/.claude/settings.json", "{}"), ("vorlage/CLAUDE.md", "hallo"), ("voll/x", "meins")]);
        fs::create_dir(d.join("leer")).unwrap();
        let e = Extension { name: "n".into(), url: "u".into(), commit: "c".into(), dir: d.join("vorlage"), sub: PathBuf::new(), template: true, on: true, skip: vec![] };
        assert!(project(&e, &d.join("voll")).is_err() && project(&e, &d.join("voll/x")).is_err() && project(&e, Path::new("relativ")).is_err());
        assert_eq!(fs::read_dir(d.join("voll")).unwrap().count(), 1);
        for to in ["leer", "tief/neu"] {
            project(&e, &d.join(to)).unwrap();
            assert_eq!(fs::read_to_string(d.join(to).join("CLAUDE.md")).unwrap(), "hallo");
            assert!(d.join(to).join(".claude/settings.json").exists() && d.join(to).join(".git/HEAD").exists());
        }
        fs::remove_dir_all(d).unwrap();
    }
}
