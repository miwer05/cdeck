//! Legt einen Starter im Anwendungsmenü und auf dem Schreibtisch an.
use crate::data::home;
use crate::lang::{t, tf};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const ICON: &str = include_str!("../assets/cdeck.svg");

fn write(path: &Path, text: &str, mode: u32) -> Result<(), String> {
    let run = || {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, text)?;
        fs::set_permissions(path, fs::Permissions::from_mode(mode))
    };
    run().map_err(|e: std::io::Error| format!("{}: {e}", path.display()))
}

pub fn install() -> Result<String, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.to_str().filter(|s| !s.contains(['"', '\\', '$', '`', '%'])).ok_or(t("Unsuitable program path", "Ungeeigneter Programmpfad"))?;
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"));
    let icon = data.join("icons/hicolor/scalable/apps/cdeck.svg");
    write(&icon, ICON, 0o644)?;
    // Absoluter Symbolpfad: wirkt sofort, ohne den Symbol-Cache neu aufzubauen.
    let entry = format!(
        "[Desktop Entry]\nType=Application\nVersion=1.0\nName=cdeck\nGenericName=Manage Claude Code\n\
         GenericName[de]=Claude Code verwalten\nComment=Sessions, usage, settings and GitHub for Claude Code\n\
         Comment[de]=Sitzungen, Verbrauch, Einstellungen und GitHub für Claude Code\nExec=\"{exe}\"\nIcon={}\nTerminal=false\n\
         Categories=Development;\nKeywords=claude;ai;code;\nStartupWMClass=cdeck\n",
        icon.display()
    );
    let mut paths = vec![data.join("applications/cdeck.desktop")];
    let desk = Command::new("xdg-user-dir").arg("DESKTOP").output().ok();
    let desk = desk.map(|o| PathBuf::from(String::from_utf8_lossy(&o.stdout).trim()));
    // Ohne eingerichteten Schreibtisch liefert xdg-user-dir das Home-Verzeichnis.
    if let Some(d) = desk.filter(|d| d.is_dir() && *d != home()) {
        paths.push(d.join("cdeck.desktop"));
    }
    let mut out = String::new();
    for p in paths {
        write(&p, &entry, 0o755)?;
        out += &tf!("Created: {}\n", "Angelegt: {}\n", p.display());
    }
    Ok(out)
}
