//! Zeichnet das Gespräch mit Claude: Verlauf, Werkzeuge, Rückfragen und Eingabe.
use crate::app::PILLS;
use crate::chat::{Answer, Ask, Item, Log, Phase, Talk, Tool};
use crate::data::{human, tilde};
use crate::gui::{ACCENT, BOX, BUBBLE, DIM, GREEN, LINE, ORANGE, RED, TEXT, dim, markdown, parts, primary, rgb};
use crate::lang::{t, tf, tr};
use eframe::egui::{
    Align, Button, Color32, ComboBox, CursorIcon, FontFamily, FontId, Frame, Id, Key, Label, Layout, Margin, Modifiers, RichText, ScrollArea, Sense, Stroke,
    TextEdit, Ui, Vec2,
    text::{CCursor, CCursorRange, LayoutJob, TextFormat},
};
use serde_json::Value;
use std::path::Path;

/// Zeilen einer Änderung, die ohne Aufklappen zu sehen sind.
const DIFF_LINES: usize = 12;

/// Name einer Auswahl; 0 ist immer die Voreinstellung.
pub fn pill_name(i: usize, n: usize) -> String {
    let p = &PILLS[i];
    let v = match (i, p.options[n]) {
        (_, "") => t("Default", "Standard"),
        (0, "manual") => t("Ask first", "Nachfragen"),
        (0, "acceptEdits") => t("Allow edits", "Änderungen erlauben"),
        (0, "plan") => t("Plan only", "Nur planen"),
        (0, "auto") => t("Automatic", "Automatisch"),
        (_, o) => o,
    };
    format!("{}: {v}", tr(p.label))
}

/// Auswahlfelder für Modus, Modell und Aufwand. Gibt eine geänderte Auswahl zurück.
pub fn pills(ui: &mut Ui, now: &[usize; 3]) -> Option<(usize, usize)> {
    let mut out = None;
    for (i, p) in PILLS.iter().enumerate() {
        ComboBox::from_id_salt(p.flag).width([170.0, 125.0, 130.0][i]).selected_text(pill_name(i, now[i])).show_ui(ui, |ui| {
            for n in 0..p.options.len() {
                if ui.selectable_label(now[i] == n, pill_name(i, n)).clicked() && now[i] != n {
                    out = Some((i, n));
                }
            }
        });
    }
    out
}

fn short(path: &str, cwd: &Path) -> String {
    let p = Path::new(path);
    p.strip_prefix(cwd).ok().filter(|r| !r.as_os_str().is_empty()).map_or_else(|| tilde(p), |r| r.display().to_string())
}

/// Bezeichnung und Gegenstand eines Werkzeugaufrufs.
fn describe(name: &str, input: &Value, cwd: &Path) -> (String, String) {
    let s = |k: &str| input[k].as_str().unwrap_or_default();
    let (label, text) = match name {
        "Bash" => (t("Run", "Ausführen"), s("command").into()),
        "Read" => (t("Read", "Lesen"), short(s("file_path"), cwd)),
        "Edit" => (t("Edit", "Ändern"), short(s("file_path"), cwd)),
        "Write" => (t("Write", "Schreiben"), short(s("file_path"), cwd)),
        "NotebookEdit" => (t("Edit", "Ändern"), short(s("notebook_path"), cwd)),
        "Grep" | "Glob" => (t("Search", "Suchen"), s("pattern").into()),
        "WebSearch" => (t("Web search", "Websuche"), s("query").into()),
        "WebFetch" => (t("Open page", "Seite öffnen"), s("url").into()),
        "Task" | "Agent" => ("Agent", s("description").into()),
        "AskUserQuestion" => (t("Question", "Frage"), input["questions"][0]["question"].as_str().unwrap_or_default().into()),
        "ExitPlanMode" => ("Plan", String::new()),
        "TodoWrite" => (t("To-do list", "Aufgabenliste"), String::new()),
        _ => {
            let text = input.as_object().into_iter().flatten().find_map(|(_, v)| v.as_str()).unwrap_or_default();
            // mcp__server__werkzeug lesbarer machen.
            return (name.strip_prefix("mcp__").map_or_else(|| name.into(), |n| n.replace("__", " · ")), text.into());
        }
    };
    (label.into(), text)
}

fn one_line(s: &str) -> String {
    s.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join("  ").chars().take(300).collect()
}

fn mono(ui: &mut Ui, s: &str, color: Color32) {
    ui.add(Label::new(RichText::new(s).monospace().size(12.5).color(color)).wrap());
}

fn diff(ui: &mut Ui, lines: &[(char, String)]) {
    let mut job = LayoutJob::default();
    for (i, (c, l)) in lines.iter().enumerate() {
        let (color, background) = match c {
            '+' => (rgb(184, 214, 164), rgb(32, 46, 32)),
            '-' => (rgb(226, 148, 154), rgb(54, 32, 34)),
            _ => (DIM, Color32::TRANSPARENT),
        };
        let nl = if i == 0 { "" } else { "\n" };
        job.append(&format!("{nl}{c} {}", l.replace('\t', "    ")), 0.0, TextFormat { font_id: FontId::monospace(12.5), color, background, ..Default::default() });
    }
    ui.add(Label::new(job).wrap());
}

fn plan(ui: &mut Ui, input: &Value) {
    parts(ui, &markdown(input["plan"].as_str().unwrap_or_default()));
}

fn tool(ui: &mut Ui, x: &mut Tool, cwd: &Path, live: bool, asked: bool) {
    let (label, text) = describe(&x.name, &x.input, cwd);
    let edit = !x.diff.is_empty();
    let todos = x.input["todos"].as_array();
    // Die Einzelheiten stehen schon in der Frage darunter.
    let open = x.open.unwrap_or(!asked && ((edit && !x.failed) || todos.is_some() || x.name == "ExitPlanMode"));
    let color = match (&x.result, x.failed) {
        (_, true) => RED,
        (Some(_), _) => GREEN,
        (None, _) if live => ORANGE,
        _ => DIM,
    };
    Frame::new().fill(BOX).corner_radius(8).inner_margin(Margin::symmetric(10, 6)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 5.0;
        let (r, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 20.0), Sense::click());
        resp.widget_info(|| eframe::egui::WidgetInfo::labeled(eframe::egui::Role::Button, true, format!("{label} {text}")));
        if ui.is_rect_visible(r) {
            let p = ui.painter();
            p.circle_filled(r.left_center() + Vec2::new(5.0, 0.0), 3.5, color);
            let right = if edit {
                let n = |c| x.diff.iter().filter(|l| l.0 == c).count();
                format!("+{} −{}", n('+'), n('-'))
            } else if x.steps > 0 {
                tf!("{} steps", "{} Schritte", x.steps)
            } else {
                String::new()
            };
            let g = p.layout_no_wrap(format!("{right}   {}", if open { "▾" } else { "▸" }), FontId::proportional(12.0), DIM);
            let rw = g.size().x;
            p.galley(r.right_center() - Vec2::new(rw, g.size().y / 2.0), g, DIM);
            let mut job = LayoutJob::default();
            let c = if resp.hovered() { Color32::WHITE } else { TEXT };
            job.append(&label, 0.0, TextFormat { font_id: FontId::new(13.0, FontFamily::Name("bold".into())), color: c, ..Default::default() });
            job.append(&one_line(&text), 8.0, TextFormat { font_id: FontId::monospace(12.0), color: DIM, ..Default::default() });
            job.wrap = eframe::egui::text::TextWrapping::truncate_at_width(r.width() - rw - 28.0);
            let g = p.layout_job(job);
            p.galley(r.left_center() + Vec2::new(16.0, -g.size().y / 2.0), g, TEXT);
        }
        if resp.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            x.open = Some(!open);
        }
        if !open {
            return;
        }
        if edit {
            // Von selbst offen nur der Anfang; nach einem Klick alles.
            let all = x.open == Some(true) || x.diff.len() <= DIFF_LINES + 3;
            diff(ui, if all { &x.diff } else { &x.diff[..DIFF_LINES] });
            if !all && ui.link(tf!("Show {} more lines", "{} weitere Zeilen zeigen", x.diff.len() - DIFF_LINES)).clicked() {
                x.open = Some(true);
            }
        } else if let Some(l) = todos {
            for d in l {
                let done = d["status"] == "completed";
                let mark = match d["status"].as_str() {
                    Some("completed") => "✔",
                    Some("in_progress") => "▸",
                    _ => "○",
                };
                let s = RichText::new(format!("{mark}  {}", d["content"].as_str().unwrap_or_default()));
                ui.label(if done { s.color(DIM) } else { s });
            }
        } else if x.name == "ExitPlanMode" {
            plan(ui, &x.input);
        } else if x.name == "Bash" {
            mono(ui, &format!("$ {text}"), TEXT);
        } else if !text.is_empty() {
            mono(ui, &text, TEXT);
        }
        if let Some(out) = x.result.as_ref().filter(|o| !o.is_empty() && (x.failed || !(edit || todos.is_some() || x.name == "ExitPlanMode"))) {
            ScrollArea::vertical().id_salt(&x.id).max_height(280.0).show(ui, |ui| {
                ui.set_width(ui.available_width());
                mono(ui, out, if x.failed { RED } else { DIM });
            });
        } else if x.result.is_none() && live {
            ui.label(dim(t("running …", "läuft …")));
        }
    });
}

pub fn log(ui: &mut Ui, log: &mut Log, stream: &str, cwd: &Path, live: bool, asked: &[String], shown: &mut usize) {
    let skip = log.items.len().saturating_sub(*shown);
    if skip > 0 {
        if ui.link(tf!("Show earlier messages ({skip})", "Frühere Nachrichten zeigen ({skip})")).clicked() {
            *shown += 200;
        }
    } else if log.cut {
        ui.label(dim(t("The beginning of this very long conversation is not shown.", "Der Anfang dieses sehr langen Gesprächs wird nicht gezeigt.")));
    }
    let turn = log.turn;
    for (i, item) in log.items.iter_mut().enumerate().skip(skip) {
        match item {
            Item::User(s) => bubble(ui, s),
            Item::Text(s, p) => parts(ui, p.get_or_init(|| markdown(s))),
            Item::Tool(x) => {
                // Dicht beieinander, damit viele Schritte das Gespräch nicht zerreißen.
                let asked = asked.contains(&x.id);
                tool(ui, x, cwd, live && i >= turn, asked);
                ui.add_space(-4.0);
            }
            Item::Note(s, error) => drop(ui.add(Label::new(if *error { RichText::new(s.as_str()).color(RED) } else { dim(s.as_str()) }).wrap())),
        }
    }
    if !stream.trim().is_empty() {
        parts(ui, &markdown(stream));
    }
}

fn bubble(ui: &mut Ui, s: &str) {
    Frame::new().fill(BUBBLE).corner_radius(8).inner_margin(Margin::symmetric(12, 9)).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(Label::new(RichText::new(s).color(TEXT)).wrap());
    });
}

/// Was Claude gerade tut, und rechts Kontext und Verbrauch.
pub fn status(ui: &mut Ui, k: &Talk) {
    ui.horizontal(|ui| {
        ui.set_height(18.0);
        if k.closing {
            ui.label(dim(t("Ending …", "Beende …")));
        } else if !k.asks.is_empty() {
            ui.label(RichText::new(t("Claude needs your answer", "Claude braucht deine Antwort")).color(ORANGE).small());
        } else if k.busy {
            ui.add(eframe::egui::Spinner::new().size(13.0).color(ORANGE));
            let what = match &k.phase {
                Phase::Work => t("Working …", "Arbeitet …").to_string(),
                Phase::Think => t("Thinking …", "Denkt nach …").into(),
                Phase::Write => t("Writing …", "Schreibt …").into(),
                Phase::Prepare(n) => tf!("Preparing: {} …", "Bereitet vor: {} …", describe(n, &Value::Null, &k.cwd).0),
                Phase::Compact => t("Summarising the conversation …", "Fasst das Gespräch zusammen …").into(),
            };
            let s = k.since.elapsed().as_secs();
            let time = if s < 60 { format!("{s} s") } else { format!("{} min {} s", s / 60, s % 60) };
            ui.label(dim(format!("{what}  {time}")));
        } else if k.tasks > 0 {
            ui.label(dim(tf!("Background tasks: {}", "Hintergrundaufgaben: {}", k.tasks)));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let mut s = vec![];
            if k.log.context > 0 {
                let p = if k.window > 0 { format!(" ({} %)", k.log.context * 100 / k.window) } else { String::new() };
                s.push(tf!("Context {}{p}", "Kontext {}{p}", human(k.log.context)));
            }
            if let Some((a, b)) = k.limits {
                s.push(tf!("Plan: {a} % of 5 h, {b} % of the week", "Abo: {a} % von 5 h, {b} % der Woche"));
            }
            ui.add(Label::new(dim(s.join("  ·  "))).truncate());
        });
    });
}

#[derive(Default)]
pub struct Typed {
    pub send: bool,
    pub stop: bool,
    pub pill: Option<(usize, usize)>,
}

/// Eingabefeld mit Auswahl darunter. `/` am Anfang zeigt die Befehle von Claude Code.
pub fn composer(ui: &mut Ui, text: &mut String, now: &[usize; 3], commands: &[(String, String)], busy: bool, focus: &mut bool) -> Typed {
    let mut out = Typed::default();
    let id = Id::unique("eingabe");
    let word = text.strip_prefix('/').filter(|w| !w.contains(char::is_whitespace)).map(str::to_lowercase);
    let hits: Vec<_> = word.iter().flat_map(|w| commands.iter().filter(move |c| c.0.to_lowercase().starts_with(w) && c.0 != *w)).take(8).collect();
    let mut pick = None;
    if !hits.is_empty() {
        Frame::new().fill(BOX).stroke(Stroke::new(1.0, LINE)).corner_radius(8).inner_margin(6).show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            for (name, what) in &hits {
                let mut job = LayoutJob::default();
                job.append(&format!("/{name}"), 0.0, TextFormat { font_id: FontId::monospace(13.0), color: ACCENT, ..Default::default() });
                job.append(&one_line(what), 12.0, TextFormat { font_id: FontId::proportional(12.0), color: DIM, ..Default::default() });
                if ui.add(Button::new(job).frame(false).truncate().min_size(Vec2::new(ui.available_width(), 22.0))).clicked() {
                    pick = Some(name.clone());
                }
            }
        });
        if ui.memory(|m| m.has_focus(id)) && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Tab)) {
            pick = Some(hits[0].0.clone());
        }
    }
    let hint = if busy { t("Add something while Claude works …", "Etwas ergänzen, während Claude arbeitet …") } else { t("Message Claude …   ( / for commands )", "Nachricht an Claude …   ( / für Befehle )") };
    Frame::new().fill(rgb(28, 28, 28)).stroke(Stroke::new(1.0, LINE)).corner_radius(10).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
        ScrollArea::vertical().id_salt("eingabe").max_height(200.0).show(ui, |ui| {
            let r = ui.add(
                TextEdit::multiline(text)
                    .id(id)
                    .hint_text(hint)
                    .frame(Frame::NONE)
                    .lock_focus(true)
                    .return_key(eframe::egui::KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY),
            );
            if std::mem::take(focus) {
                r.request_focus();
            }
            if r.has_focus() {
                out.send = ui.input(|i| i.key_pressed(Key::Enter) && i.modifiers.is_none());
                out.stop = busy && ui.input(|i| i.key_pressed(Key::Escape));
            }
        });
        ui.horizontal(|ui| {
            out.pill = pills(ui, now);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                out.send |= ui.add_enabled(!text.trim().is_empty(), primary(t("Send", "Senden"))).clicked();
                if busy {
                    out.stop |= ui.button(t("Stop", "Anhalten")).on_hover_text("Esc").clicked();
                }
            });
        });
    });
    if let Some(name) = pick {
        *text = format!("/{name} ");
        let mut st = TextEdit::load_state(ui.ctx(), id).unwrap_or_default();
        st.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(text.chars().count()))));
        st.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
    }
    out.send &= !text.trim().is_empty();
    // Nach jedem Knopf gleich weitertippen können.
    *focus |= out.send || out.stop || out.pill.is_some();
    out
}

/// Karte, mit der Claude um Erlaubnis oder eine Antwort bittet.
pub fn ask(ui: &mut Ui, a: &mut Ask, more: usize, cwd: &Path, height: f32) -> Option<Answer> {
    let mut out = None;
    Frame::new().fill(BOX).stroke(Stroke::new(1.0, ORANGE)).corner_radius(10).inner_margin(12).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let (label, text) = describe(&a.tool, &a.input, cwd);
        let (question, is_plan) = (!a.questions().is_empty(), a.tool == "ExitPlanMode");
        let head = if question {
            t("Claude asks", "Claude fragt").to_string()
        } else if is_plan {
            t("Claude's plan", "Plan von Claude").into()
        } else {
            tf!("Claude wants to: {label}", "Claude möchte: {label}")
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(head).color(Color32::WHITE).family(FontFamily::Name("bold".into())));
            if more > 0 {
                ui.label(dim(tf!("{more} more waiting", "{more} weitere warten")));
            }
        });
        ScrollArea::vertical().id_salt("frage").max_height(height).show(ui, |ui| {
            ui.set_width(ui.available_width());
            if question {
                let qs = a.questions().to_vec();
                for (i, q) in qs.iter().enumerate() {
                    ui.label(q["question"].as_str().unwrap_or_default());
                    let multi = q["multiSelect"] == true;
                    for (n, o) in q["options"].as_array().into_iter().flatten().enumerate() {
                        let mut on = a.picks[i][n];
                        let name = o["label"].as_str().unwrap_or_default();
                        ui.horizontal(|ui| {
                            let hit = if multi { ui.checkbox(&mut on, name).changed() } else { ui.radio(on, name).clicked() };
                            if hit {
                                if multi {
                                    a.picks[i][n] = on;
                                } else {
                                    a.picks[i].fill(false);
                                    a.picks[i][n] = true;
                                    a.other[i].clear();
                                }
                            }
                            ui.add(Label::new(dim(o["description"].as_str().unwrap_or_default())).wrap());
                        });
                    }
                    let r = ui.add(TextEdit::singleline(&mut a.other[i]).hint_text(t("Something else …", "Etwas anderes …")).margin(Margin::symmetric(8, 5)).desired_width(360.0));
                    if r.changed() && !multi {
                        a.picks[i].fill(false);
                    }
                    ui.add_space(6.0);
                }
            } else if is_plan {
                plan(ui, &a.input);
            } else {
                if let Some(d) = a.input["description"].as_str().filter(|d| *d != text) {
                    ui.label(dim(d));
                }
                mono(ui, &if a.tool == "Bash" { format!("$ {text}") } else { text.clone() }, TEXT);
                if !a.diff.is_empty() {
                    diff(ui, &a.diff);
                } else if text.is_empty() || a.tool.starts_with("mcp__") {
                    mono(ui, &serde_json::to_string_pretty(&a.input).unwrap_or_default(), DIM);
                }
            }
        });
        ui.add_space(4.0);
        if question {
            ui.horizontal(|ui| {
                if ui.add_enabled(a.answered(), primary(t("Answer", "Antworten"))).clicked() {
                    out = Some(Answer::Questions);
                }
                if ui.button(t("Don't answer", "Nicht beantworten")).clicked() {
                    out = Some(Answer::Deny);
                }
            });
            return;
        }
        let why = if is_plan { t("What should be different? (optional)", "Was soll anders sein? (freiwillig)") } else { t("What should Claude do instead? (optional)", "Was soll Claude stattdessen tun? (freiwillig)") };
        let r = ui.add(TextEdit::singleline(&mut a.reason).hint_text(why).margin(Margin::symmetric(8, 5)).desired_width(f32::INFINITY));
        let enter = r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) && !a.reason.trim().is_empty();
        ui.horizontal_wrapped(|ui| {
            // Mit einer Begründung ist Ablehnen gemeint.
            let free = a.reason.trim().is_empty();
            if is_plan {
                if ui.add_enabled(free, primary(t("Start, allow edits", "Loslegen, Änderungen erlauben"))).clicked() {
                    out = Some(Answer::Plan("acceptEdits"));
                }
                if ui.add_enabled(free, Button::new(t("Start, ask each time", "Loslegen, jedes Mal fragen"))).clicked() {
                    out = Some(Answer::Plan("default"));
                }
            } else {
                if ui.add_enabled(free, primary(t("Allow", "Erlauben"))).clicked() {
                    out = Some(Answer::Allow);
                }
                if let Some(s) = always(&a.always)
                    && ui.add_enabled(free, Button::new(s.0)).on_hover_text(s.1).clicked()
                {
                    out = Some(Answer::Always);
                }
            }
            if ui.button(if is_plan { t("Keep planning", "Weiter planen") } else { t("Deny", "Ablehnen") }).clicked() || enter {
                out = Some(Answer::Deny);
            }
        });
    });
    out
}

/// Beschriftung für die dauerhafte Erlaubnis und was sie genau bewirkt.
fn always(list: &[Value]) -> Option<(String, String)> {
    let first = list.first()?;
    if first["type"] == "setMode" {
        let n = PILLS[0].options.iter().position(|o| first["mode"] == *o).map_or_else(|| first["mode"].as_str().unwrap_or_default().into(), |n| pill_name(0, n));
        return Some((
            if first["mode"] == "acceptEdits" { t("Allow all edits", "Alle Änderungen erlauben").into() } else { n.clone() },
            tf!("For this session. {n}", "Für diese Sitzung. {n}"),
        ));
    }
    let mut what = vec![];
    for s in list {
        for r in s["rules"].as_array().into_iter().flatten() {
            let c = r["ruleContent"].as_str().map(|c| format!("({c})")).unwrap_or_default();
            what.push(format!("{}{c}", r["toolName"].as_str().unwrap_or_default()));
        }
        what.extend(s["directories"].as_array().into_iter().flatten().filter_map(Value::as_str).map(String::from));
    }
    let place = match first["destination"].as_str() {
        Some("session") => t("For this session", "Für diese Sitzung"),
        Some("userSettings") => t("Saved for all your projects", "Gespeichert für alle deine Projekte"),
        _ => t("Saved for this project", "Gespeichert für dieses Projekt"),
    };
    Some((t("Always allow", "Immer erlauben").into(), format!("{place}:\n{}", what.join("\n"))))
}
