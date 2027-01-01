//! Karte „Erweiterungen“ in den Einstellungen.
use crate::app::{Act, App, Modal};
use crate::data;
use crate::extensions::{self as ext, Extension, Found, Item};
use crate::gui::{ACCENT, BOX, LINE, ORANGE, RED, TEXT, card, dim, primary, two_lines};
use crate::lang::{t, tf};
use eframe::egui::{self, Button, Color32, Frame, Key, Label, Margin, RichText, ScrollArea, Stroke, TextEdit, Ui};
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

enum Msg {
    Found(Result<Found, String>),
    List(Result<Vec<Extension>, String>, String),
    Project(Result<PathBuf, String>),
}

/// Aufgeklapptes Feld unter einem Eintrag.
#[derive(PartialEq)]
enum Open {
    Nothing,
    Project(String),
    Folders(String),
}

pub struct Ext {
    list: Result<Vec<Extension>, String>,
    link: String,
    found: Option<(Found, Vec<bool>)>,
    /// Was gerade im Hintergrund läuft.
    busy: Option<&'static str>,
    open: Open,
    path: String,
    note: String,
    error: String,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
}

fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

fn host(url: &str) -> &str {
    url.trim_start_matches("https://").trim_start_matches("github.com/")
}

fn contents(i: &Item) -> String {
    let kind = if i.template { t("project template", "Projektvorlage") } else { "Plugin" };
    let mut l = vec![kind.to_string()];
    for (n, one, many) in [
        (i.skills, "Skill", "Skills"),
        (i.agents, t("agent", "Agent"), t("agents", "Agenten")),
        (i.commands, t("command", "Befehl"), t("commands", "Befehle")),
    ] {
        if n > 0 {
            l.push(format!("{n} {}", if n == 1 { one } else { many }));
        }
    }
    l.join(" · ")
}

fn wrapped(ui: &mut Ui, text: RichText) {
    ui.add(Label::new(text).wrap());
}

impl Ext {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        Ext { list: ext::load(), link: String::new(), found: None, busy: None, open: Open::Nothing, path: String::new(), note: String::new(), error: String::new(), tx, rx }
    }

    fn spawn(&mut self, ctx: &egui::Context, what: &'static str, f: impl FnOnce() -> Msg + Send + 'static) {
        self.busy = Some(what);
        self.note.clear();
        self.error.clear();
        let (tx, ctx) = (self.tx.clone(), ctx.clone());
        std::thread::spawn(move || {
            let _ = tx.send(f());
            ctx.request_repaint();
        });
    }

    fn check(&mut self, ctx: &egui::Context, link: String) {
        self.cancel();
        self.spawn(ctx, t("Loading the repository …", "Lade das Repo …"), move || Msg::Found(ext::fetch(&link)));
    }

    /// Vorschau verwerfen; ihre Kopie wird nicht mehr gebraucht.
    fn cancel(&mut self) {
        if let Some((f, _)) = self.found.take() {
            ext::discard(&f.dir);
        }
    }

    pub fn remove(&mut self, ctx: &egui::Context, id: String) {
        self.open = Open::Nothing;
        self.spawn(ctx, t("Removing …", "Entferne …"), move || Msg::List(ext::remove(&id), t("Removed. The copy is in the trash.", "Entfernt. Die Kopie liegt im Papierkorb.").into()));
    }

    fn set(&mut self, id: &str, f: impl FnOnce(&mut Extension)) {
        let r = ext::change(|l| {
            if let Some(e) = l.iter_mut().find(|e| e.id() == id) {
                f(e);
            }
        });
        match r {
            Ok(l) => self.list = Ok(l),
            Err(e) => self.error = e,
        }
    }

    /// Gibt den Ordner eines gerade angelegten Projekts zurück.
    pub fn poll(&mut self) -> Option<PathBuf> {
        while let Ok(m) = self.rx.try_recv() {
            self.busy = None;
            match m {
                Msg::Found(Ok(f)) => {
                    let old: Vec<_> = self.list.iter().flatten().filter(|e| ext::same(&e.url, &f.url)).collect();
                    if !old.is_empty() && old.iter().all(|e| e.commit == f.commit && e.dir.is_dir()) && old.len() == f.items.len() {
                        self.note = tf!("{} is already added and up to date.", "{} ist schon hinzugefügt und aktuell.", host(&f.url));
                        ext::discard(&f.dir);
                        continue;
                    }
                    // Bei einer Aktualisierung bleibt die frühere Auswahl, sonst ist ein einzelner Fund gewählt.
                    let pick = f.items.iter().map(|i| if old.is_empty() { f.items.len() == 1 } else { old.iter().any(|e| e.name == i.name) }).collect();
                    self.found = Some((f, pick));
                }
                Msg::List(Ok(l), note) => {
                    self.list = Ok(l);
                    self.note = note;
                }
                Msg::Found(Err(e)) | Msg::List(Err(e), _) | Msg::Project(Err(e)) => self.error = e,
                Msg::Project(Ok(p)) => {
                    self.open = Open::Nothing;
                    return Some(p);
                }
            }
        }
        None
    }

    pub fn show(&mut self, ui: &mut Ui, app: &mut App) {
        let ctx = ui.ctx().clone();
        ui.label(RichText::new(t("Extensions", "Erweiterungen")).color(ACCENT));
        wrapped(ui, dim(t("Paste the link of a repository with a Claude Code plugin or project template. It only applies here in this program.", "Link zu einem Repo mit einem Plugin oder einer Projektvorlage für Claude Code einfügen. Gilt nur hier in diesem Programm.")));
        let free = self.busy.is_none();
        let mut check = None;
        ui.add_enabled_ui(free, |ui| {
            ui.horizontal(|ui| {
                let w = (ui.available_width() - 110.0).max(160.0);
                let r = ui.add(TextEdit::singleline(&mut self.link).hint_text("https://github.com/…").margin(Margin::symmetric(10, 6)).desired_width(w));
                let go = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                if (ui.add_enabled(!self.link.trim().is_empty(), primary(t("Check", "Prüfen"))).clicked() || go) && !self.link.trim().is_empty() {
                    check = Some(self.link.clone());
                }
            });
        });
        if let Some(b) = self.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(dim(b));
            });
        }
        if !self.error.is_empty() {
            wrapped(ui, RichText::new(&self.error).color(RED));
        }
        if !self.note.is_empty() {
            wrapped(ui, RichText::new(&self.note).color(ACCENT));
        }
        self.preview(ui, free);

        match self.list.clone() {
            Err(e) => wrapped(ui, RichText::new(e).color(RED)),
            Ok(l) => {
                for e in &l {
                    if let Some(u) = self.entry(ui, app, e, free) {
                        check = Some(u);
                    }
                }
            }
        }
        if let Some(l) = check {
            self.check(&ctx, l);
        }
    }

    fn preview(&mut self, ui: &mut Ui, free: bool) {
        let Some((f, pick)) = &mut self.found else { return };
        let (mut add, mut cancel) = (false, false);
        let old = self.list.iter().flatten().find(|e| ext::same(&e.url, &f.url)).map(|e| e.commit.clone());
        Frame::new().fill(BOX).stroke(Stroke::new(1.0, ORANGE)).corner_radius(8).inner_margin(12).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(host(&f.url)).color(Color32::WHITE));
            ui.label(dim(match &old {
                Some(o) => tf!("Update from {} to {}", "Aktualisierung von {} auf {}", short(o), short(&f.commit)),
                None => tf!("Version {}", "Stand {}", short(&f.commit)),
            }));
            ui.add_space(4.0);
            let many = f.items.len() > 1;
            ScrollArea::vertical().id_salt("ext-vorschau").max_height(300.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (i, on) in f.items.iter().zip(pick.iter_mut()) {
                    if many {
                        ui.checkbox(on, &i.name);
                    } else {
                        ui.label(&i.name);
                    }
                    ui.label(dim(contents(i)));
                    if !i.about.is_empty() {
                        wrapped(ui, dim(data::clean(&i.about)));
                    }
                    if i.template {
                        wrapped(ui, dim(t("Is not loaded into your sessions. You create new projects from it.", "Wird nicht in deine Sitzungen geladen. Du legst daraus neue Projekte an.")));
                    }
                    if !i.runs.is_empty() {
                        ui.label(RichText::new(t("Claude Code starts these on its own:", "Das startet Claude Code daraus von selbst:")).color(ORANGE).small());
                        for r in &i.runs {
                            wrapped(ui, RichText::new(data::clean(r)).monospace().size(12.0).color(TEXT));
                        }
                    }
                    ui.add_space(6.0);
                }
            });
            if f.elsewhere > 0 {
                wrapped(ui, dim(tf!("Plugins in other repositories, not included: {}", "Plugins in anderen Repos, nicht enthalten: {}", f.elsewhere)));
            }
            wrapped(ui, dim(t("Extensions can run programs with your rights. Only add what you trust.", "Erweiterungen können Programme mit deinen Rechten ausführen. Füge nur hinzu, was du für vertrauenswürdig hältst.")));
            ui.horizontal(|ui| {
                let label = if old.is_some() { t("Update", "Aktualisieren") } else { t("Add", "Hinzufügen") };
                add = ui.add_enabled(free && pick.contains(&true), primary(label)).clicked();
                cancel = ui.button(t("Cancel", "Abbrechen")).clicked();
            });
        });
        if cancel {
            self.cancel();
        } else if add && let Some((f, pick)) = self.found.take() {
            match ext::add(&f, &pick) {
                Ok(l) => {
                    self.list = Ok(l);
                    self.link.clear();
                    self.error.clear();
                    self.note = if f.items.iter().zip(&pick).any(|(i, p)| *p && !i.template) { t("Done. It is used from the next session you start or resume.", "Fertig. Es gilt ab der nächsten Sitzung, die du startest oder fortsetzt.") } else { t("Done. You can now create projects from it.", "Fertig. Du kannst jetzt Projekte daraus anlegen.") }.into();
                }
                Err(e) => {
                    self.error = e;
                    self.found = Some((f, pick));
                }
            }
        }
    }

    /// Ein Eintrag der Liste; gibt den Link zurück, wenn er aktualisiert werden soll.
    fn entry(&mut self, ui: &mut Ui, app: &mut App, e: &Extension, free: bool) -> Option<String> {
        let id = e.id();
        let mut update = None;
        card(ui, |ui| {
            ui.add_enabled_ui(free, |ui| {
                if ui.button(t("Remove", "Entfernen")).clicked() {
                    app.modal = Some(Modal::Confirm {
                        text: tf!("Remove “{}”?\n\nSessions that are using it right now may lose it. Projects you created stay.", "„{}“ entfernen?\n\nSitzungen, die es gerade benutzen, können es verlieren. Angelegte Projekte bleiben.", e.name),
                        yes: t("Remove", "Entfernen"),
                        act: Act::ExtRemove(id.clone()),
                    });
                }
                if ui.button(t("Update", "Aktualisieren")).clicked() {
                    update = Some(e.url.clone());
                }
                if e.template {
                    if ui.add(primary(t("New project", "Neues Projekt"))).clicked() {
                        let to = Open::Project(id.clone());
                        self.path = "~/".into();
                        self.open = if self.open == to { Open::Nothing } else { to };
                    }
                } else {
                    let label = if e.skip.is_empty() { t("Folders", "Ordner").to_string() } else { tf!("Folders ({})", "Ordner ({})", e.skip.len()) };
                    if ui.button(label).on_hover_text(t("Folders in which it is not loaded", "Ordner, in denen es nicht geladen wird")).clicked() {
                        let to = Open::Folders(id.clone());
                        self.path.clear();
                        self.open = if self.open == to { Open::Nothing } else { to };
                    }
                    let mut on = e.on;
                    if ui.checkbox(&mut on, if e.on { t("on", "an") } else { t("off", "aus") }).clicked() {
                        self.set(&id, |e| e.on = on);
                    }
                }
            });
            let kind = if e.template { t("template", "Vorlage") } else { "Plugin" };
            two_lines(ui, &e.name, &format!("{kind} · {} · {}", host(&e.url), short(&e.commit)));
        });
        let (project, folders) = (self.open == Open::Project(id.clone()), self.open == Open::Folders(id.clone()));
        if project || folders {
            Frame::new().stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(12).show(ui, |ui| {
                ui.set_width(ui.available_width());
                if project {
                    wrapped(ui, dim(t("New folder for the project. It gets a copy of the template.", "Neuer Ordner für das Projekt. Er bekommt eine Kopie der Vorlage.")));
                } else {
                    wrapped(ui, dim(t("Not loaded in these folders and everything below them:", "In diesen Ordnern und allem darunter nicht laden:")));
                    for (n, s) in e.skip.iter().enumerate() {
                        ui.horizontal(|ui| {
                            if ui.small_button("×").clicked() {
                                self.set(&id, |e| drop(e.skip.remove(n)));
                            }
                            ui.label(s);
                        });
                    }
                }
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 130.0).max(160.0);
                    let r = ui.add_enabled(free, TextEdit::singleline(&mut self.path).hint_text("~/…").margin(Margin::symmetric(10, 6)).desired_width(w));
                    let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    let label = if project { t("Create", "Anlegen") } else { t("Add", "Hinzufügen") };
                    let typed = !self.path.trim().trim_end_matches('/').trim_start_matches('~').is_empty();
                    if !(ui.add_enabled(free && typed, Button::new(label)).clicked() || enter && free && typed) {
                        return;
                    }
                    let dir = data::untilde(self.path.trim());
                    if project {
                        let e = e.clone();
                        self.spawn(ui.ctx(), t("Creating the project …", "Lege das Projekt an …"), move || Msg::Project(ext::project(&e, &dir).map(|()| dir.canonicalize().unwrap_or(dir))));
                    } else if !dir.is_absolute() || !dir.is_dir() {
                        self.note.clear();
                        self.error = tf!("Folder not found: {}", "Ordner nicht gefunden: {}", self.path.trim());
                    } else {
                        let s = data::tilde(&dir);
                        self.error.clear();
                        self.path.clear();
                        self.note.clear();
                        self.set(&id, |e| if !e.skip.contains(&s) { e.skip.push(s) });
                    }
                });
            });
        }
        update
    }
}
