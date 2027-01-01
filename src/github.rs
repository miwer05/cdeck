//! Ordner über das offizielle Programm `gh` auf GitHub hochladen.
//! Das Zugangstoken bleibt bei gh; cdeck liest und zeigt es nie.
use crate::data::{home, tilde};
use crate::lang::{t, tf};
use std::collections::BTreeSet;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// GitHub lehnt größere Dateien ab.
const MAX_FILE: u64 = 100_000_000;
/// Inhalte größerer Dateien werden nicht nach Schlüsseln durchsucht.
const MAX_SCAN: u64 = 5_000_000;

/// Standard `gh`; mit CDECK_GH austauschbar.
pub fn program() -> String {
    std::env::var("CDECK_GH").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "gh".into())
}

#[derive(Clone, Debug, PartialEq)]
pub struct Account {
    pub login: String,
    pub id: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Missing,
    SignedOut,
    SignedIn(Account),
    Error(String),
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub file: String,
    pub why: String,
    /// Kann nicht bestätigt werden, GitHub würde ablehnen.
    pub block: bool,
}

/// Was beim Hochladen eines Ordners passieren würde.
#[derive(Clone, Debug)]
pub struct Project {
    pub dir: PathBuf,
    /// Der Ordner ist bereits ein Git-Projekt.
    pub repo: bool,
    /// „besitzer/name“, wenn schon mit GitHub verbunden.
    pub remote: Option<String>,
    pub public: Option<bool>,
    /// Neue, geänderte und gelöschte Dateien (ohne Größe) bzw. beim ersten Mal alle.
    pub files: Vec<(String, Option<u64>)>,
    /// Commits, die GitHub noch nicht kennt.
    pub commits: usize,
    pub findings: Vec<Finding>,
}

impl Project {
    pub fn blocked(&self) -> bool {
        self.findings.iter().any(|f| f.block)
    }
    pub fn nothing(&self) -> bool {
        self.files.is_empty() && self.commits == 0
    }
}

pub struct Upload {
    pub shown: Project,
    pub name: String,
    pub description: String,
    pub public: bool,
    pub message: String,
    pub account: Account,
}

pub enum Outcome {
    Done(String),
    /// Seit der Anzeige kam etwas hinzu: erst neu zeigen, nicht hochladen.
    Changed(Project),
}

pub fn run(mut c: Command) -> Result<String, String> {
    let name = c.get_program().to_string_lossy().into_owned();
    // Ohne Terminal darf nichts nach einem Passwort fragen.
    c.stdin(Stdio::null()).env("GIT_TERMINAL_PROMPT", "0").env("GH_PROMPT_DISABLED", "1").env("LC_ALL", "C.UTF-8");
    let o = c.output().map_err(|e| tf!("Cannot start {}: {e}", "{} lässt sich nicht starten: {e}", name))?;
    if o.status.success() {
        return Ok(String::from_utf8_lossy(&o.stdout).into_owned());
    }
    let (err, out) = (String::from_utf8_lossy(&o.stderr).trim().to_string(), String::from_utf8_lossy(&o.stdout).trim().to_string());
    Err(if err.is_empty() { out } else { err })
}

fn gh(args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(program());
    c.args(args);
    run(c)
}

pub fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    c.arg("-C").arg(dir).args(args);
    run(c)
}

pub fn status() -> Status {
    if let Err(e) = Command::new(program()).arg("--version").stdin(Stdio::null()).output() {
        return if e.kind() == std::io::ErrorKind::NotFound { Status::Missing } else { Status::Error(e.to_string()) };
    }
    match gh(&["api", "user", "--jq", ".login, .id"]) {
        Ok(s) => {
            let mut l = s.lines();
            match (l.next(), l.next().and_then(|n| n.trim().parse().ok())) {
                (Some(login), Some(id)) if !login.is_empty() => Status::SignedIn(Account { login: login.into(), id }),
                _ => Status::Error(tf!("Unexpected answer: {s}", "Unerwartete Antwort: {s}")),
            }
        }
        // gh nennt in diesen Fällen selbst den Anmeldebefehl.
        Err(e) if e.contains("gh auth login") || e.contains("HTTP 401") => Status::SignedOut,
        Err(e) => Status::Error(e),
    }
}

pub fn sign_out(a: &Account) -> Result<(), String> {
    gh(&["auth", "logout", "--hostname", "github.com", "--user", &a.login]).map(drop)
}

/// Installationsbefehl für dieses System.
pub fn install_command() -> Option<[&'static str; 4]> {
    install_for(&fs::read_to_string("/etc/os-release").unwrap_or_default())
}

fn install_for(os: &str) -> Option<[&'static str; 4]> {
    let ids: Vec<String> = os
        .lines()
        .filter_map(|l| l.strip_prefix("ID=").or_else(|| l.strip_prefix("ID_LIKE=")))
        .flat_map(|v| v.trim_matches(['"', '\'']).split_whitespace().map(String::from).collect::<Vec<_>>())
        .collect();
    let is = |n: &[&str]| ids.iter().any(|i| n.contains(&i.as_str()));
    if is(&["arch"]) {
        Some(["sudo", "pacman", "-S", "github-cli"])
    } else if is(&["debian", "ubuntu"]) {
        Some(["sudo", "apt", "install", "gh"])
    } else if is(&["fedora"]) {
        Some(["sudo", "dnf", "install", "gh"])
    } else if is(&["suse", "opensuse"]) {
        Some(["sudo", "zypper", "install", "gh"])
    } else {
        None
    }
}

/// „besitzer/name“ aus einer GitHub-Adresse.
pub fn slug(url: &str) -> Option<String> {
    let u = url.trim();
    let rest = ["https://github.com/", "git@github.com:", "ssh://git@github.com/"].iter().find_map(|p| u.strip_prefix(p))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    (rest.split('/').count() == 2 && rest.split('/').all(valid_name)).then(|| rest.to_string())
}

pub fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 100 && n != "." && n != ".." && !n.starts_with('-') && n.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// Vorschlag für den Projektnamen aus dem Ordnernamen.
pub fn suggest(dir: &Path) -> String {
    let n = dir.file_name().unwrap_or_default().to_string_lossy();
    let n: String = n.chars().map(|c| if c.is_ascii_alphanumeric() || "-_.".contains(c) { c } else { '-' }).collect();
    n.trim_matches('-').into()
}

/// Dateien, die nach ihrem Namen nicht ins Netz gehören.
fn secret_name(path: &str) -> bool {
    let n = path.rsplit('/').next().unwrap_or(path).to_lowercase();
    if n.contains("example") || n.contains("sample") || n.contains("template") || n.ends_with(".pub") {
        return false;
    }
    n == ".env"
        || n.starts_with(".env.")
        || ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa", ".netrc", ".npmrc", ".pypirc", ".git-credentials", "credentials.json", ".credentials.json", "secrets.json", "hosts.yml"].contains(&n.as_str())
        || [".pem", ".key", ".p12", ".pfx", ".jks", ".keystore", ".kdbx"].iter().any(|e| n.ends_with(e))
        || path.ends_with(".claude/settings.local.json")
}

/// Art des Schlüssels in einer Textzeile. Der Wert selbst wird nie gezeigt.
fn secret_text(line: &str) -> Option<&'static str> {
    if line.contains("PRIVATE KEY")
        && line.contains("-----BEGIN ")
    {
        return Some(t("private key", "privater Schlüssel"));
    }
    const TOKENS: [(&str, usize, &str); 12] = [
        ("github_pat_", 30, "GitHub token"),
        ("ghp_", 30, "GitHub token"),
        ("gho_", 30, "GitHub token"),
        ("ghs_", 30, "GitHub token"),
        ("glpat-", 18, "GitLab token"),
        ("sk-ant-", 20, "Anthropic key"),
        ("sk-proj-", 20, "OpenAI key"),
        ("AKIA", 16, "AWS key"),
        ("AIza", 30, "Google key"),
        ("xoxb-", 20, "Slack token"),
        ("xoxp-", 20, "Slack token"),
        ("sk_live_", 20, "Stripe key"),
    ];
    TOKENS.iter().find_map(|(p, min, what)| {
        line.match_indices(p).any(|(i, _)| {
            let before = line[..i].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
            before && line[i + p.len()..].chars().take_while(|c| c.is_ascii_alphanumeric() || "-_".contains(*c)).count() >= *min
        })
        .then_some(*what)
    })
}

fn check_file(dir: &Path, name: &str, out: &mut BTreeSet<Finding>) -> Option<u64> {
    let p = dir.join(name);
    let mut add = |why: String, block| {
        out.insert(Finding { file: name.into(), why, block });
    };
    if name.ends_with('/') {
        add(t("is its own Git project, its content would be missing", "ist ein eigenes Git-Projekt, sein Inhalt würde fehlen").into(), false);
        return Some(0);
    }
    let m = fs::symlink_metadata(&p).ok()?;
    if secret_name(name) {
        add(t("usually contains passwords or keys", "enthält meist Passwörter oder Schlüssel").into(), false);
    }
    if m.len() > MAX_FILE {
        add(t("larger than 100 MB, GitHub rejects it", "größer als 100 MB, GitHub lehnt das ab").into(), true);
    } else if m.is_file() && m.len() <= MAX_SCAN
        && let Ok(b) = fs::read(&p)
    {
        for (i, l) in b.split(|c| *c == b'\n').enumerate() {
            if let Some(w) = secret_text(&String::from_utf8_lossy(l)) {
                add(tf!("line {}: {w}", "Zeile {}: {w}", i + 1), false);
                break;
            }
        }
    }
    Some(m.len())
}

/// Auch in alten, noch nicht hochgeladenen Commits können Schlüssel stecken.
fn check_history(dir: &Path, out: &mut BTreeSet<Finding>) -> Result<(), String> {
    let mut child = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotePath=false", "log", "-p", "-m", "--no-color", "--no-ext-diff", "--no-textconv", "--unified=0", "--src-prefix=a/", "--dst-prefix=b/", "--format=", "HEAD", "--not", "--remotes=origin"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    let mut file = String::new();
    let mut r = BufReader::new(child.stdout.take().unwrap());
    let mut buf = vec![];
    loop {
        buf.clear();
        // Überlange Zeilen nur stückweise, damit der Speicher nicht volläuft.
        if r.by_ref().take(1 << 20).read_until(b'\n', &mut buf).map_err(|e| e.to_string())? == 0 {
            break;
        }
        let l = String::from_utf8_lossy(&buf);
        let l = l.trim_end();
        let mut add = |why: &str| {
            let why = tf!("in an earlier commit: {why}", "in einem früheren Commit: {why}");
            out.insert(Finding { file: file.clone(), why, block: false });
        };
        if let Some(f) = l.strip_prefix("+++ b/") {
            file = f.into();
            if secret_name(f) {
                let why = tf!("in an earlier commit: {}", "in einem früheren Commit: {}", t("usually contains passwords or keys", "enthält meist Passwörter oder Schlüssel"));
                out.insert(Finding { file: file.clone(), why, block: false });
            }
        } else if let Some(w) = l.strip_prefix('+').and_then(secret_text) {
            add(w);
        }
    }
    match child.wait() {
        Ok(s) if s.success() => Ok(()),
        _ => Err(t("Could not check earlier commits.", "Frühere Commits ließen sich nicht prüfen.").into()),
    }
}

/// Liest nur; am Ordner ändert sich nichts.
pub fn inspect(dir: &Path, account: Option<&Account>) -> Result<Project, String> {
    let dir = fs::canonicalize(dir).map_err(|_| tf!("Folder not found: {}", "Ordner nicht gefunden: {}", tilde(dir)))?;
    let home = fs::canonicalize(home()).unwrap_or_else(|_| home());
    if !dir.is_dir() || home.starts_with(&dir) {
        return Err(t("Please choose a project folder, not your whole home folder.", "Bitte einen Projektordner wählen, nicht dein ganzes Benutzerverzeichnis.").into());
    }
    let top = git(&dir, &["rev-parse", "--show-toplevel"]).ok().map(|s| PathBuf::from(s.trim_end_matches('\n')));
    if let Some(t) = top.as_ref().filter(|t| **t != dir) {
        return Err(tf!("This folder is part of the project {}. Please choose that one.", "Dieser Ordner gehört zum Projekt {}. Bitte dieses wählen.", tilde(t)));
    }
    let repo = top.is_some();
    let names = |s: String| s.split('\0').filter(|n| !n.is_empty()).map(String::from).collect::<Vec<_>>();
    let (mut remote, mut commits, mut files) = (None, 0, vec![]);
    let mut findings = BTreeSet::new();
    let has_head = repo && git(&dir, &["rev-parse", "--verify", "-q", "HEAD"]).is_ok();
    if repo {
        // Die eingetragene Adresse, nicht die nach persönlichen Umleitungen.
        if let Ok(u) = git(&dir, &["config", "--get", "remote.origin.url"]) {
            if git(&dir, &["config", "--get", "remote.origin.pushurl"]).is_ok() {
                return Err(t("This project uploads to a separate address (pushurl). Please use git push for it.", "Dieses Projekt lädt an eine gesonderte Adresse hoch (pushurl). Bitte dafür git push verwenden.").into());
            }
            remote = Some(slug(&u).ok_or_else(|| t("This project is connected to a server other than GitHub.", "Dieses Projekt ist mit einem anderen Server als GitHub verbunden."))?);
        }
        let mut all = names(git(&dir, &["ls-files", "-z", "-o", "--exclude-standard"])?);
        if has_head {
            all.extend(names(git(&dir, &["diff", "--name-only", "--no-renames", "--relative", "-z", "HEAD"])?));
            commits = git(&dir, &["rev-list", "--count", "HEAD", "--not", "--remotes=origin"])?.trim().parse().unwrap_or(0);
            if commits > 0 {
                check_history(&dir, &mut findings)?;
                let mails = git(&dir, &["log", "--format=%ae%n%ce", "HEAD", "--not", "--remotes=origin"])?;
                for m in mails.lines().filter(|m| !m.ends_with("@users.noreply.github.com")).collect::<BTreeSet<_>>() {
                    let why = tf!("this email address in earlier commits becomes visible", "diese E-Mail-Adresse in früheren Commits wird sichtbar");
                    findings.insert(Finding { file: m.into(), why, block: false });
                }
            }
        } else {
            all.extend(names(git(&dir, &["ls-files", "-z"])?));
        }
        files = all;
    } else {
        // Ein leeres Git-Verzeichnis woanders: So gilt .gitignore schon jetzt.
        let tmp = std::env::temp_dir().join(format!("cdeck-git-{}-{:?}", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        let res = (|| {
            let mut c = Command::new("git");
            c.args(["init", "-q", "--bare"]).arg(&tmp);
            run(c)?;
            let mut c = Command::new("git");
            c.arg("--git-dir").arg(&tmp).arg("--work-tree").arg(&dir).args(["ls-files", "-z", "-o", "--exclude-standard"]).current_dir(&dir);
            run(c)
        })();
        let _ = fs::remove_dir_all(&tmp);
        files.extend(names(res?));
    }
    files.sort();
    files.dedup();
    let files: Vec<_> = files.into_iter().map(|f| { let n = check_file(&dir, &f, &mut findings); (f, n) }).collect();
    let mut public = None;
    if let (Some(r), Some(_)) = (&remote, account) {
        let v = gh(&["repo", "view", r, "--json", "visibility", "--jq", ".visibility"])?;
        public = Some(v.trim().eq_ignore_ascii_case("public"));
    }
    Ok(Project { dir, repo, remote, public, files, commits, findings: findings.into_iter().collect() })
}

/// Erst prüfen, dann Commit, dann hochladen. Überschreibt nie mit Gewalt.
pub fn upload(u: &Upload) -> Result<Outcome, String> {
    let now = inspect(&u.shown.dir, Some(&u.account))?;
    let seen: BTreeSet<_> = u.shown.findings.iter().collect();
    let known: BTreeSet<_> = u.shown.files.iter().map(|f| &f.0).collect();
    let grown = now.files.iter().any(|f| !known.contains(&f.0)) || now.findings.iter().any(|f| !seen.contains(f));
    if grown || now.remote != u.shown.remote || now.public != u.shown.public || now.commits > u.shown.commits || now.blocked() {
        return Ok(Outcome::Changed(now));
    }
    if now.nothing() {
        return Err(t("There is nothing to upload.", "Es gibt nichts hochzuladen.").into());
    }
    let dir = &now.dir;
    let full = now.remote.clone().unwrap_or_else(|| format!("{}/{}", u.account.login, u.name));
    if now.remote.is_none() {
        if !valid_name(&u.name) {
            return Err(t("Project name: only letters, digits, - _ and .", "Projektname: nur Buchstaben, Ziffern, - _ und .").into());
        }
        // Vorher prüfen, damit ein vergebener Name nichts im Ordner hinterlässt.
        match gh(&["repo", "view", &full, "--json", "name"]) {
            Ok(_) => return Err(tf!("You already have a project called {}. Please choose another name.", "Du hast schon ein Projekt namens {}. Bitte einen anderen Namen wählen.", u.name)),
            Err(e) if e.contains("Could not resolve") || e.contains("HTTP 404") => {}
            Err(e) => return Err(e),
        }
    }
    if !now.repo {
        git(dir, &["init", "-q", "-b", "main"])?;
    }
    let branch = git(dir, &["symbolic-ref", "--short", "HEAD"]).map_err(|_| t("No branch is checked out in this project.", "In diesem Projekt ist kein Branch ausgewählt."))?;
    let branch = branch.trim();
    if !now.files.is_empty() {
        git(dir, &["add", "-A"])?;
        let name = format!("user.name={}", u.account.login);
        let mail = format!("user.email={}+{}@users.noreply.github.com", u.account.id, u.account.login);
        let msg = if u.message.trim().is_empty() { "Update" } else { u.message.trim() };
        // Nur für diesen Commit; die Git-Einstellungen bleiben, wie sie sind.
        git(dir, &["-c", &name, "-c", &mail, "-c", "commit.gpgsign=false", "commit", "-q", "-m", msg])?;
    }
    if now.remote.is_none() {
        let vis = if u.public { "--public" } else { "--private" };
        let desc = format!("--description={}", u.description.trim());
        gh(&["repo", "create", &full, vis, &desc])?;
        git(dir, &["remote", "add", "origin", &format!("https://github.com/{full}.git")])?;
    }
    let helper = format!("credential.helper=!'{}' auth git-credential", program().replace('\'', r"'\''"));
    let push = git(
        dir,
        &[
            "-c", "credential.helper=", "-c", &helper,
            "-c", "url.https://github.com/.insteadOf=git@github.com:",
            "-c", "url.https://github.com/.insteadOf=ssh://git@github.com/",
            "push", "-q", "-u", "origin", branch,
        ],
    );
    match push {
        Ok(_) => Ok(Outcome::Done(format!("https://github.com/{full}"))),
        Err(e) if e.contains("[rejected]") || e.contains("fetch first") => Err(t(
            "GitHub has changes that are missing in your folder. Nothing was overwritten. Run git pull in the folder, or ask Claude to do it, then try again.",
            "Auf GitHub gibt es Änderungen, die in deinem Ordner fehlen. Nichts wurde überschrieben. Führe im Ordner git pull aus oder bitte Claude darum, dann versuche es noch einmal.",
        )
        .into()),
        Err(e) => Err(e),
    }
}

/// Auftrag an Claude, den Ordner vorzubereiten. Hochladen soll es ausdrücklich nicht.
pub fn prepare_prompt() -> &'static str {
    t(
        "Prepare this folder for uploading it to GitHub. Create or improve README.md and .gitignore so that build output, caches, local settings and secrets stay out. Look for passwords, keys and personal data in the files and tell me what you find. Do not commit, push or create a repository; I will upload it myself with cdeck.",
        "Bereite diesen Ordner für das Hochladen auf GitHub vor. Erstelle oder verbessere README.md und .gitignore, damit Build-Ergebnisse, Caches, lokale Einstellungen und Geheimnisse draußen bleiben. Suche in den Dateien nach Passwörtern, Schlüsseln und persönlichen Daten und sag mir, was du findest. Mach keinen Commit, keinen Push und lege kein Repository an; ich lade es selbst mit cdeck hoch.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn sh(dir: &Path, cmd: &str) -> String {
        let o = Command::new("sh").arg("-c").arg(cmd).current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").output().unwrap();
        assert!(o.status.success(), "{cmd}: {}", String::from_utf8_lossy(&o.stderr));
        String::from_utf8_lossy(&o.stdout).trim().into()
    }

    #[test]
    fn adressen_und_namen() {
        for u in ["https://github.com/a/b.git", "git@github.com:a/b.git", "ssh://git@github.com/a/b", "https://github.com/a/b/\n"] {
            assert_eq!(slug(u).as_deref(), Some("a/b"), "{u}");
        }
        assert_eq!(slug("https://gitlab.com/a/b"), None);
        assert_eq!(slug("https://github.com/a/--x"), None);
        assert_eq!(suggest(Path::new("/x/Mein Projekt ä")), "Mein-Projekt");
        assert!(!valid_name("--public") && !valid_name("a b") && valid_name("a.b-c_1"));
    }

    #[test]
    fn geheimnisse() {
        assert!(secret_name("x/.env") && secret_name("a/id_rsa") && secret_name("server.pem") && secret_name(".claude/settings.local.json"));
        assert!(!secret_name(".env.example") && !secret_name("id_rsa.pub") && !secret_name("monkey.rs"));
        // Zusammengesetzt, damit dieser Quelltext nicht selbst als Fund gilt.
        let token = format!("x = \"{}{}\"", "ghp", "_0123456789abcdefghijABCDEFGHIJ012345");
        assert_eq!(secret_text(&token), Some("GitHub token"));
        assert_eq!(secret_text("prefix ghp_kurz und sk-ant-api"), None);
        // cdeck soll sich selbst ohne Fehlalarm hochladen können.
        assert!(include_str!("github.rs").lines().all(|l| secret_text(l).is_none()));
    }

    #[test]
    fn installationsbefehl() {
        assert_eq!(install_for("NAME=x\nID=cachyos\nID_LIKE=arch\n").unwrap()[1], "pacman");
        assert_eq!(install_for("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n").unwrap()[1], "apt");
        assert!(install_for("ID=alpine\n").is_none());
    }

    /// Ganzer Ablauf gegen ein nachgebautes gh und ein lokales Ziel statt github.com.
    #[test]
    fn hochladen() {
        let base = std::env::temp_dir().join(format!("cdeck-gh-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let proj = base.join("Mein Projekt");
        fs::create_dir_all(proj.join("target")).unwrap();
        let fake = base.join("gh");
        let script = format!(
            "#!/bin/sh\necho \"$*\" >> '{0}/log'\ncase \"$*\" in\n'repo view'*visibility*) echo PRIVATE;;\n'repo view'*) [ -e '{0}/r.git' ] || {{ echo 'Could not resolve to a Repository' >&2; exit 1; }};;\n'repo create'*) git init -q --bare '{0}/r.git';;\nesac\n",
            base.display()
        );
        fs::write(&fake, script).unwrap();
        fs::set_permissions(&fake, fs::Permissions::from_mode(0o755)).unwrap();
        // SAFETY: Nur dieser Test liest oder setzt diese Variablen.
        unsafe {
            std::env::set_var("CDECK_GH", &fake);
            std::env::set_var("GIT_CONFIG_GLOBAL", base.join("gitconfig"));
        }
        fs::write(base.join("gitconfig"), format!("[url \"{}/r.git\"]\n\tinsteadOf = https://github.com/otto/demo.git\n", base.display())).unwrap();
        fs::write(proj.join(".gitignore"), "target/\n").unwrap();
        fs::write(proj.join("target/gross"), "x").unwrap();
        fs::write(proj.join("a.txt"), "eins\n").unwrap();
        fs::write(proj.join(".env"), "PASSWORT=1\n").unwrap();

        let acc = Account { login: "otto".into(), id: 7 };
        let p = inspect(&proj, Some(&acc)).unwrap();
        assert_eq!(p.files.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), [".env", ".gitignore", "a.txt"]);
        assert_eq!(p.findings.len(), 1);
        assert!(!proj.join(".git").exists(), "Prüfen darf nichts anlegen");

        // Nach der Anzeige kommt eine Datei hinzu: nicht hochladen, neu zeigen.
        let up = |shown| Upload { shown, name: "demo".into(), description: "-x".into(), public: false, message: "Erste".into(), account: acc.clone() };
        fs::write(proj.join("neu.txt"), "n").unwrap();
        let Ok(Outcome::Changed(p)) = upload(&up(p)) else { panic!("hätte neu zeigen müssen") };
        assert!(!proj.join(".git").exists());

        let Outcome::Done(url) = upload(&up(p)).unwrap() else { panic!() };
        assert_eq!(url, "https://github.com/otto/demo");
        let log = sh(&base, "git -C r.git log --format='%s %an %ae' main");
        assert_eq!(log, "Erste otto 7+otto@users.noreply.github.com");
        assert!(sh(&base, "cat log").contains("repo create otto/demo --private --description=-x"));
        assert!(!sh(&base, "git -C r.git ls-tree -r --name-only main").contains("target"));

        // Zweites Mal: nur Änderungen, ohne neues Projekt.
        let p = inspect(&proj, Some(&acc)).unwrap();
        assert!(p.nothing() && p.remote.as_deref() == Some("otto/demo") && p.public == Some(false), "{p:?}");
        fs::write(proj.join("a.txt"), "zwei\n").unwrap();
        fs::remove_file(proj.join("neu.txt")).unwrap();
        let p = inspect(&proj, Some(&acc)).unwrap();
        assert_eq!(p.files.len(), 2);
        assert!(matches!(upload(&up(p)), Ok(Outcome::Done(_))));
        assert_eq!(sh(&base, "git -C r.git show main:a.txt"), "zwei");

        // Schlüssel nur in einem früheren Commit, dazu eine echte Adresse.
        let token = format!("{}{}", "ghp", "_0123456789abcdefghijABCDEFGHIJ012345");
        sh(&proj, &format!("export GIT_AUTHOR_NAME=o GIT_AUTHOR_EMAIL=o@x.de GIT_COMMITTER_NAME=o GIT_COMMITTER_EMAIL=o@x.de; echo {token} > k; git add k; git commit -qm k; git rm -q k; git commit -qm weg"));
        let p = inspect(&proj, Some(&acc)).unwrap();
        assert_eq!(p.commits, 2);
        assert!(p.findings.iter().any(|f| f.file == "k") && p.findings.iter().any(|f| f.file == "o@x.de"), "{:?}", p.findings);

        // Auf GitHub ist jemand weiter: ablehnen statt überschreiben.
        sh(&base, "git clone -q -b main r.git c && cd c && git -c user.name=x -c user.email=x@users.noreply.github.com commit -q --allow-empty -m fremd && git push -q");
        assert!(upload(&up(p)).is_err());
        assert!(sh(&base, "git -C r.git log --format=%s main").starts_with("fremd"));
        fs::remove_dir_all(base).unwrap();
    }
}
