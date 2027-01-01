//! Sprache der Oberfläche: Englisch als Standard, Deutsch wählbar.
use crate::data::home;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

static GERMAN: AtomicBool = AtomicBool::new(false);

/// Ordner für die eigenen Einstellungen.
pub fn config() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()).map(PathBuf::from);
    base.unwrap_or_else(|| home().join(".config")).join("cdeck")
}

fn path() -> PathBuf {
    config().join("language")
}

pub fn german() -> bool {
    GERMAN.load(Relaxed)
}

pub fn load() {
    GERMAN.store(std::fs::read_to_string(path()).is_ok_and(|s| s.trim() == "de"), Relaxed);
}

pub fn save(german: bool) -> Result<(), String> {
    GERMAN.store(german, Relaxed);
    let p = path();
    std::fs::create_dir_all(p.parent().unwrap())
        .and_then(|()| std::fs::write(&p, if german { "de\n" } else { "en\n" }))
        .map_err(|e| format!("{}: {e}", p.display()))
}

pub fn t(en: &'static str, de: &'static str) -> &'static str {
    if german() { de } else { en }
}

/// Wie `t` für Paare aus Konstanten: [englisch, deutsch].
pub fn tr(pair: [&'static str; 2]) -> &'static str {
    pair[german() as usize]
}

/// Wie format!, aber mit englischem und deutschem Muster.
macro_rules! tf {
    ($en:literal, $de:literal $(, $arg:expr)* $(,)?) => {
        if $crate::lang::german() { format!($de $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}
pub(crate) use tf;
