mod app;
mod chat;
mod chatui;
mod claude;
mod data;
mod desktop;
mod extensions;
mod extui;
mod github;
mod gui;
mod lang;
mod term;
mod ui;

use app::{App, Run};
use lang::{t, tf, tr};
use ratatui::crossterm::event::{self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture};
use ratatui::crossterm::execute;
use std::io::{Write, stdin, stdout};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::{Duration, Instant};

const HELP: [&str; 2] = ["cdeck – interface for Claude Code

  cdeck            Open the window (without a display: same as cdeck tui)
  cdeck tui        Interface in the terminal
  cdeck ls         List sessions (ID, time, folder, title)
  cdeck r [ID]     Resume a session, the latest one without an ID
  cdeck lang en|de Set the language
  cdeck fish       Print fish completions
  cdeck desktop    Create launchers in the menu and on the desktop
  cdeck help       This help

Environment variables:
  CDECK_CLAUDE       another program instead of “claude”
  CDECK_GH           another program instead of “gh”
  CLAUDE_CONFIG_DIR  another data folder instead of ~/.claude", "cdeck – Oberfläche für Claude Code

  cdeck            Fenster öffnen (ohne grafische Oberfläche: wie cdeck tui)
  cdeck tui        Oberfläche im Terminal
  cdeck ls         Sitzungen auflisten (ID, Zeit, Ordner, Titel)
  cdeck r [ID]     Sitzung fortsetzen, ohne ID die neueste
  cdeck lang en|de Sprache einstellen
  cdeck fish       fish-Vervollständigung ausgeben
  cdeck desktop    Starter im Menü und auf dem Schreibtisch anlegen
  cdeck help       Diese Hilfe

Umgebungsvariablen:
  CDECK_CLAUDE       anderes Programm statt „claude“
  CDECK_GH           anderes Programm statt „gh“
  CLAUDE_CONFIG_DIR  anderer Datenordner statt ~/.claude"];

/// Vervollständigung für fish: Unterbefehle mit Beschreibung in der gewählten Sprache.
fn fish() -> String {
    let mut out = String::from("# cdeck fish\ncomplete -c cdeck -f\n");
    for (cmd, text) in [
        ("tui", t("Interface in the terminal", "Oberfläche im Terminal")),
        ("ls", t("List sessions", "Sitzungen auflisten")),
        ("r", t("Resume a session", "Sitzung fortsetzen")),
        ("lang", t("Set the language", "Sprache einstellen")),
        ("fish", t("Print fish completions", "fish-Vervollständigung ausgeben")),
        ("desktop", t("Create launchers", "Starter anlegen")),
        ("help", t("Help", "Hilfe")),
    ] {
        out += &format!("complete -c cdeck -n __fish_use_subcommand -a {cmd} -d '{text}'\n");
    }
    out + "complete -c cdeck -n '__fish_seen_subcommand_from lang' -a 'en de'\ncomplete -c cdeck -n '__fish_seen_subcommand_from r' -k -a '(cdeck __ids)'\n"
}

fn main() {
    lang::load();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let res = match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        [] if has_display() => gui::run(),
        [] | ["tui"] => tui(),
        ["ls"] => list(false),
        ["__ids"] => list(true),
        ["r"] => resume(None),
        ["r", id] => resume(Some(id)),
        ["fish"] => print(&fish()),
        ["lang", l @ ("en" | "de")] => lang::save(l == "de").and_then(|()| print(t("Language: English\n", "Sprache: Deutsch\n"))),
        ["desktop"] => desktop::install().and_then(|t| print(&t)),
        ["help" | "-h" | "--help"] => print(&format!("{}\n", tr(HELP))),
        _ => {
            eprintln!("{}\n\n{}", t("Unknown command.", "Unbekannter Aufruf."), tr(HELP));
            std::process::exit(2);
        }
    };
    if let Err(e) = res {
        eprintln!("cdeck: {e}");
        std::process::exit(1);
    }
}

fn has_display() -> bool {
    ["WAYLAND_DISPLAY", "DISPLAY"].iter().any(|v| std::env::var_os(v).is_some_and(|s| !s.is_empty()))
}

/// Wie print!, aber ohne Absturz bei `cdeck ls | head`.
fn print(s: &str) -> Result<(), String> {
    match stdout().write_all(s.as_bytes()) {
        Err(e) if e.kind() != std::io::ErrorKind::BrokenPipe => Err(e.to_string()),
        _ => Ok(()),
    }
}

fn list(completion: bool) -> Result<(), String> {
    let mut out = String::new();
    for s in data::Scanner::default().scan() {
        if completion {
            if s.prompts > 0 {
                out += &format!("{}\t{} · {}\n", s.id, s.title(), s.dir());
            }
        } else {
            out += &format!("{}  {:<11}  {}  {}\n", s.id, data::ago(s.modified), s.dir(), s.title());
        }
    }
    print(&out)
}

fn resume(id: Option<&str>) -> Result<(), String> {
    let live = data::live();
    let all = data::Scanner::default().scan();
    let hits: Vec<_> = match id {
        Some(id) => all.iter().filter(|s| s.id.starts_with(id)).collect(),
        None => all.iter().filter(|s| s.prompts > 0 && !live.contains_key(&s.id)).take(1).collect(),
    };
    let s = match hits[..] {
        [s] => s,
        [] => return Err(t("No matching session found", "Keine passende Sitzung gefunden").into()),
        _ => return Err(t("The ID is ambiguous", "Die ID ist nicht eindeutig").into()),
    };
    if live.contains_key(&s.id) {
        return Err(t("This session is already running in another terminal", "Diese Sitzung läuft bereits in einem anderen Terminal").into());
    }
    let cwd = s.cwd.clone().unwrap_or_else(data::home);
    let e = Command::new(claude::program()).args(["--resume", &s.id]).args(extensions::args(&cwd)).current_dir(&cwd).exec();
    Err(format!("{} in {}: {e}", claude::program(), cwd.display()))
}

fn mouse(on: bool) {
    let _ = if on {
        execute!(stdout(), EnableMouseCapture, EnableBracketedPaste)
    } else {
        execute!(stdout(), DisableMouseCapture, DisableBracketedPaste)
    };
}

fn tui() -> Result<(), String> {
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |i| {
        mouse(false);
        hook(i);
    }));
    let mut term = ratatui::try_init().map_err(|e| tf!("no terminal: {e}", "kein Terminal: {e}"))?;
    mouse(true);
    let mut app = App::new();
    let res = loop {
        app.tick();
        if let Err(e) = term.draw(|f| ui::draw(f, &mut app)) {
            break Err(e.to_string());
        }
        match event::poll(Duration::from_millis(200)) {
            Ok(true) => match event::read() {
                Ok(ev) => app.event(ev),
                Err(e) => break Err(e.to_string()),
            },
            Ok(false) => {}
            Err(e) => break Err(e.to_string()),
        }
        if let Some(run) = app.run.take() {
            mouse(false);
            ratatui::restore();
            app.status = foreground(&run);
            term = match ratatui::try_init() {
                Ok(t) => t,
                Err(e) => break Err(e.to_string()),
            };
            let _ = term.clear();
            mouse(true);
            app.refresh();
        }
        if app.quit {
            break Ok(());
        }
    };
    mouse(false);
    ratatui::restore();
    res
}

/// Überlässt dem Programm das Terminal, bis es endet.
fn foreground(run: &Run) -> String {
    let start = Instant::now();
    let res = Command::new(&run.program).args(&run.args).current_dir(&run.cwd).status();
    let msg = match res {
        Ok(s) if s.success() => return String::new(),
        Ok(s) => tf!("{} exited with {s}", "{} endete mit {s}", run.program),
        Err(e) => format!("{} in {}: {e}", run.program, run.cwd.display()),
    };
    // Schnelles Scheitern: Fehlermeldung lesbar stehen lassen.
    if start.elapsed() < Duration::from_secs(5) {
        println!("\n{msg}\n{}", t("Press Enter to continue …", "Weiter mit Enter …"));
        let _ = stdin().read_line(&mut String::new());
    }
    msg
}
