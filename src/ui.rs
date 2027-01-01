//! Zeichnet die Oberfläche und merkt sich klickbare Flächen.
use crate::lang::{t, tf, tr};
use crate::app::*;
use crate::claude::{self, SETTINGS};
use crate::data::{self, human, tilde};
use ratatui::Frame;
use ratatui::crossterm::event::KeyCode::{self, Char, Delete, Enter, Esc, F, Right};
use ratatui::layout::{Constraint, Layout, Position, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Clear, Paragraph, Wrap};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

// Farben angelehnt an das dunkle Cursor-Design.
const BG: Color = Color::Rgb(24, 24, 24);
const SIDE: Color = Color::Rgb(20, 20, 20);
const BOX: Color = Color::Rgb(32, 32, 32);
const BUBBLE: Color = Color::Rgb(38, 38, 38);
const TEXT: Color = Color::Rgb(216, 216, 216);
const ACCENT: Color = Color::Rgb(136, 192, 208);
const BUTTON: Color = Color::Rgb(129, 161, 193);
const DIM: Color = Color::Rgb(128, 128, 128);
const LINE: Color = Color::Rgb(52, 52, 52);
const SELECT: Color = Color::Rgb(44, 44, 44);
const GREEN: Color = Color::Rgb(163, 190, 140);
const ORANGE: Color = Color::Rgb(235, 180, 120);
const RED: Color = Color::Rgb(215, 105, 115);

fn dim(s: impl Into<String>) -> Span<'static> {
    Span::styled(s.into(), Style::new().fg(DIM))
}
fn color(s: impl Into<String>, c: Color) -> Span<'static> {
    Span::styled(s.into(), Style::new().fg(c))
}
fn bold(s: impl Into<String>) -> Span<'static> {
    Span::styled(s.into(), Style::new().add_modifier(Modifier::BOLD))
}

/// Kürzt oder füllt auf genau `w` Terminalspalten.
fn fit(s: &str, w: usize) -> String {
    if s.width() <= w {
        return format!("{s}{}", " ".repeat(w - s.width()));
    }
    let (mut out, mut used) = (String::new(), 0);
    for c in s.chars() {
        let cw = c.width().unwrap_or(0);
        if used + cw + 1 > w {
            break;
        }
        out.push(c);
        used += cw;
    }
    if w > 0 {
        out.push('…');
        used += 1;
    }
    out + &" ".repeat(w.saturating_sub(used))
}

fn panel(title: impl Into<String>) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(LINE))
        .title(Span::styled(format!(" {} ", title.into()), Style::new().fg(ACCENT).add_modifier(Modifier::BOLD)))
}

/// Leiste aus klickbaren Tasten. Reicht der Platz nicht, entfallen hintere
/// Einträge; die letzten `keep` bleiben immer stehen.
fn buttons(f: &mut Frame, hits: &mut Vec<(Rect, Hit)>, area: Rect, items: &[(&str, &str, KeyCode)], keep: usize) {
    let w = |i: &(&str, &str, KeyCode)| (i.0.width() + i.1.width() + 4) as u16;
    let (opt, fixed) = items.split_at(items.len() - keep);
    let mut room = area.width.saturating_sub(fixed.iter().map(w).sum());
    let shown = opt.iter().take_while(|i| {
        let ok = w(i) <= room;
        room = room.saturating_sub(w(i));
        ok
    });
    let mut x = area.x;
    for it in shown.chain(fixed) {
        let r = Rect::new(x, area.y, w(it) - 1, 1).intersection(area);
        f.render_widget(Line::from(vec![color(format!(" {} ", it.0), TEXT), dim(it.1)]), r);
        hits.push((r, Hit::Key(it.2)));
        x += w(it);
    }
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let mut hits = vec![];
    let area = f.area();
    f.render_widget(Block::new().style(Style::new().bg(BG).fg(TEXT)), area);
    let side_w = (area.width * 27 / 100).clamp(26, 42).min(area.width);
    let [side, main] = Layout::horizontal([Constraint::Length(side_w), Constraint::Min(0)]).areas(area);
    sidebar(f, app, &mut hits, side);

    let [body, status, foot] =
        Layout::vertical([Constraint::Min(3), Constraint::Length(1), Constraint::Length(1)]).areas(main);
    // Lesbare Zeilenlänge: Inhalt mittig und begrenzt.
    let w = body.width.saturating_sub(4).min(if app.tab == SESSIONS { 100 } else { 140 });
    let page = Rect::new(body.x + (body.width - w) / 2, body.y + 1, w, body.height.saturating_sub(1));
    match app.tab {
        SESSIONS => sessions(f, app, &mut hits, page),
        USAGE => usage(f, app, page),
        MCP => mcp(f, app, &mut hits, page),
        PLUGINS => plugins(f, app, &mut hits, page),
        SETUP => setup(f, app, &mut hits, page),
        _ => docs(f, app, &mut hits, page),
    }
    let msg = if app.busy > 0 && app.status.is_empty() { t("Loading …", "Lade …") } else { &app.status };
    f.render_widget(Line::from(color(format!("  {msg}"), ACCENT)), status);
    let keys = footer(app);
    buttons(f, &mut hits, Rect { x: foot.x + 1, width: foot.width.saturating_sub(1), ..foot }, &keys, if app.writing || app.searching { 0 } else { 2 });
    if app.modal.is_some() {
        // Hinter einem Dialog ist nichts klickbar.
        hits.clear();
        modal(f, app, &mut hits);
    }
    app.hits = hits;
}

fn sidebar(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    f.render_widget(Block::new().style(Style::new().bg(SIDE)), area);
    let w = area.width as usize;
    let [_, new, search, _, mid, rule, nav] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(1),
        Constraint::Length(1),
        Constraint::Length(TABS.len() as u16 - 1),
    ])
    .areas(area);
    let item = |f: &mut Frame, r: Rect, label: String, key: &str, on: bool| {
        let st = if on { Style::new().bg(SELECT).fg(Color::White) } else { Style::new() };
        let text = fit(&label, w.saturating_sub(key.width() + 2));
        f.render_widget(Paragraph::new(Line::from(vec![Span::raw(text), dim(key.to_string())])).style(st), r);
    };
    let home = app.tab == SESSIONS;
    item(f, new, t("  + New session", "  + Neue Sitzung").into(), "n", home && app.draft);
    hits.push((new, Hit::Key(Char('n'))));
    if app.searching || !app.search.is_empty() {
        let text = format!("  {}{}", app.search, if app.searching { "▏" } else { "" });
        item(f, search, text, &app.visible().len().to_string(), true);
    } else {
        item(f, search, t("    Search", "    Suchen").into(), "/", false);
    }
    hits.push((search, Hit::Search));

    // Sitzungen mit Datumsüberschriften
    let vis = app.visible();
    let (sel, mut at, mut last) = (app.sel[SESSIONS], 0, "");
    let mut rows: Vec<(Option<usize>, Line)> = vec![];
    for (i, s) in vis.iter().enumerate() {
        let g = data::group(s.modified);
        if g != last {
            if i > 0 {
                rows.push((None, Line::default()));
            }
            rows.push((None, Line::from(dim(format!("  {g}")))));
            last = g;
        }
        if i == sel {
            at = rows.len();
        }
        let dot = match app.live.get(&s.id).map(|l| l.status.as_str()) {
            Some("busy") => color("  ● ", ORANGE),
            Some(_) => color("  ● ", GREEN),
            None => Span::raw("    "),
        };
        let line = vec![dot, Span::raw(fit(&s.title(), w.saturating_sub(11))), dim(format!(" {:>5}", data::ago_short(s.modified)))];
        rows.push((Some(i), Line::from(line)));
    }
    if rows.is_empty() {
        let t = match (app.loaded, app.search.is_empty()) {
            (false, _) => t("  Reading sessions …", "  Lese Sitzungen …"),
            (_, false) => t("  Nothing found", "  Nichts gefunden"),
            _ => t("  No sessions yet", "  Noch keine Sitzungen"),
        };
        notice(f, mid, t);
    }
    let h = mid.height as usize;
    // Eine Zeile Vorlauf, damit die Überschrift der ersten Gruppe sichtbar bleibt.
    let off = app.offset[SESSIONS].min(at.saturating_sub(1)).max((at + 1).saturating_sub(h)).min(rows.len().saturating_sub(h));
    app.offset[SESSIONS] = off;
    for (y, (i, line)) in rows.into_iter().skip(off).take(h).enumerate() {
        let r = Rect::new(mid.x, mid.y + y as u16, mid.width, 1);
        let on = i == Some(sel) && home && !app.draft;
        f.render_widget(Paragraph::new(line).style(if on { Style::new().bg(SELECT).fg(Color::White) } else { Style::new() }), r);
        if let Some(i) = i {
            hits.push((r, Hit::Session(i)));
        }
    }

    f.render_widget(Line::from(color("─".repeat(w), LINE)), rule);
    for (i, name) in TABS.iter().enumerate().skip(1) {
        let r = Rect::new(nav.x, nav.y + i as u16 - 1, nav.width, 1).intersection(nav);
        item(f, r, format!("    {}", tr(*name)), &(i + 1).to_string(), app.tab == i);
        hits.push((r, Hit::Tab(i)));
    }
}

fn footer(app: &App) -> Vec<(&'static str, &'static str, KeyCode)> {
    if app.searching {
        return vec![("Enter", t("Apply", "Übernehmen"), Enter), ("Esc", t("Clear search", "Suche löschen"), Esc)];
    }
    if app.writing {
        // Nur Hinweise: Ein Klick verlässt das Eingabefeld.
        return vec![("Esc", t("Done", "Fertig"), KeyCode::Null), ("Alt+Enter", t("New line", "Neue Zeile"), KeyCode::Null), (t("Ctrl+T", "Strg+T"), t("In window", "Im Fenster"), KeyCode::Null)];
    }
    let mut v = match app.tab {
        SESSIONS if app.draft => vec![("i", t("Write", "Schreiben"), Char('i'))],
        SESSIONS => vec![
            ("Enter", t("Resume", "Fortsetzen"), Enter),
            ("d", t("Delete", "Löschen"), Char('d')),
            ("i", t("Write", "Schreiben"), Char('i')),
            ("f", t("Fork", "Abzweigen"), Char('f')),
            ("t", t("In window", "Im Fenster"), Char('t')),
            ("a", t("Agents", "Agenten"), Char('a')),
            ("l", if app.show_empty { t("Hide empty", "Leere aus") } else { t("Show empty", "Leere zeigen") }, Char('l')),
        ],
        MCP => vec![("h", t("Add", "Hinzufügen"), Char('h')), ("d", t("Remove", "Entfernen"), Char('d')), ("F5", t("Check again", "Neu prüfen"), F(5))],
        PLUGINS => vec![
            ("Enter", t("On/off", "An/Aus"), Enter),
            ("i", t("Install", "Installieren"), Char('i')),
            ("d", t("Uninstall", "Deinstallieren"), Char('d')),
            ("b", if app.show_builtin { t("Hide built-in", "Eingebaute aus") } else { t("Show built-in", "Eingebaute zeigen") }, Char('b')),
        ],
        SETUP => vec![("Enter", t("Change", "Ändern"), Right), (t("Del", "Entf"), t("Reset", "Auf Standard"), Delete), ("e", t("Open file", "Datei öffnen"), Char('e'))],
        DOCS => vec![("Enter", t("Edit", "Bearbeiten"), Enter)],
        _ => vec![],
    };
    v.extend([("?", t("Help", "Hilfe"), Char('?')), ("q", t("Quit", "Beenden"), Char('q'))]);
    v
}

/// Liste mit Auswahl; rollt so, dass die Auswahl sichtbar bleibt.
fn list(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect, rows: Vec<Line<'static>>) {
    let (sel, h) = (app.sel[app.tab], area.height as usize);
    let off = &mut app.offset[app.tab];
    *off = (*off).min(sel).max((sel + 1).saturating_sub(h)).min(rows.len().saturating_sub(h));
    for (i, line) in rows.into_iter().enumerate().skip(*off).take(h) {
        let r = Rect::new(area.x, area.y + (i - *off) as u16, area.width, 1);
        let st = if i == sel { Style::new().bg(SELECT).add_modifier(Modifier::BOLD) } else { Style::new() };
        f.render_widget(Paragraph::new(line).style(st), r);
        hits.push((r, Hit::Row(i)));
    }
}

fn notice(f: &mut Frame, area: Rect, text: impl Into<String>) {
    f.render_widget(Paragraph::new(text.into()).style(Style::new().fg(DIM)).wrap(Wrap { trim: false }), area);
}

/// Bricht Text an Wortgrenzen auf die Spaltenbreite um.
fn wrap(text: &str, w: usize) -> Vec<String> {
    let w = w.max(4);
    let mut out = vec![];
    for l in text.lines() {
        let (mut cur, mut used) = (String::new(), 0);
        for word in l.split_inclusive(' ') {
            if used > 0 && used + word.trim_end().width() > w {
                out.push(std::mem::take(&mut cur));
                used = 0;
            }
            for c in word.chars() {
                let cw = c.width().unwrap_or(0);
                if used + cw > w {
                    if c == ' ' {
                        continue;
                    }
                    out.push(std::mem::take(&mut cur));
                    used = 0;
                }
                cur.push(c);
                used += cw;
            }
        }
        out.push(cur);
    }
    out
}

/// Seitenüberschrift; liefert die Fläche darunter.
fn page(f: &mut Frame, area: Rect, title: &str, sub: String) -> Rect {
    let [t, s, _, rest] = Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(area);
    f.render_widget(Line::from(Span::styled(title.to_string(), Style::new().fg(Color::White).add_modifier(Modifier::BOLD))), t);
    f.render_widget(Line::from(dim(fit(&sub, s.width as usize))), s);
    rest
}

/// Einfaches Markdown: Überschriften, **fett**, `Code` und Codeblöcke.
fn markdown(text: &str, w: usize) -> Vec<Line<'static>> {
    let (mut out, mut code) = (vec![], false);
    for l in text.lines() {
        if l.trim_start().starts_with("```") {
            code = !code;
            continue;
        }
        if code {
            out.extend(wrap(l, w.saturating_sub(2)).into_iter().map(|t| {
                Line::from(Span::styled(format!(" {} ", fit(&t, w.saturating_sub(2))), Style::new().bg(BOX)))
            }));
            continue;
        }
        let head = l.starts_with('#');
        let l = if head { l.trim_start_matches('#').trim_start() } else { l };
        let (mut strong, mut mono) = (head, false);
        // Erst Zeichen mit Stil sammeln, dann umbrechen: So zählen die
        // entfernten Markierungen nicht zur Breite.
        let (mut plain, mut styles) = (String::new(), vec![]);
        let mut it = l.chars().peekable();
        while let Some(c) = it.next() {
            if c == '`' {
                mono = !mono;
            } else if c == '*' && !mono && it.peek() == Some(&'*') {
                it.next();
                strong = !strong;
            } else {
                let mut st = Style::new();
                if mono {
                    st = st.fg(ACCENT);
                }
                if strong {
                    st = st.fg(Color::White).add_modifier(Modifier::BOLD);
                }
                plain.push(c);
                styles.push((c, st));
            }
        }
        let mut rest = styles.into_iter().peekable();
        let wrapped = wrap(&plain, w);
        if wrapped.is_empty() {
            out.push(Line::default());
        }
        for row in wrapped {
            let mut spans: Vec<Span> = vec![];
            for c in row.chars() {
                // wrap() lässt höchstens Leerzeichen am Zeilenende weg.
                while rest.next_if(|(d, _)| *d != c).is_some() {}
                let st = rest.next().map_or(Style::new(), |x| x.1);
                match spans.last_mut() {
                    Some(s) if s.style == st => s.content.to_mut().push(c),
                    _ => spans.push(Span::styled(c.to_string(), st)),
                }
            }
            out.push(Line::from(spans));
        }
    }
    out
}

/// „⚙ Bash, Bash, Read“ → „Bash ×2, Read“
pub fn tools(text: &str) -> String {
    let mut n: Vec<(&str, usize)> = vec![];
    for t in text.trim_start_matches("⚙ ").split(", ") {
        match n.iter_mut().find(|x| x.0 == t) {
            Some(x) => x.1 += 1,
            None => n.push((t, 1)),
        }
    }
    n.iter().map(|(t, c)| if *c > 1 { format!("{t} ×{c}") } else { t.to_string() }).collect::<Vec<_>>().join(", ")
}

fn sessions(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    if app.draft {
        let h = composer_height(app, area);
        let top = area.height.saturating_sub(h + 3) / 3;
        let r = Rect::new(area.x, area.y + top, area.width, (h + 3).min(area.height));
        let [title, _, folder, boxed] =
            Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Length(1), Constraint::Min(0)]).areas(r);
        f.render_widget(Line::from(Span::styled(t("What should Claude do?", "Was soll Claude tun?"), Style::new().fg(Color::White).add_modifier(Modifier::BOLD))).centered(), title);
        let label = tf!(" Folder: {} ▾ ", " Ordner: {} ▾ ", app.draft_dir);
        let fr = Rect { width: (label.width() as u16).min(folder.width), ..folder };
        f.render_widget(Line::from(vec![dim(t(" Folder: ", " Ordner: ")), Span::raw(app.draft_dir.clone()), dim(" ▾ ")]), fr);
        hits.push((fr, Hit::Pill(0)));
        return composer(f, app, hits, boxed);
    }
    let Some(s) = app.session() else {
        let t = if app.loaded { t("No session selected. Press n for a new one.", "Keine Sitzung ausgewählt. n startet eine neue.") } else { "" };
        return notice(f, area, t);
    };
    let [body, _, boxed] = Layout::vertical([Constraint::Min(4), Constraint::Length(1), Constraint::Length(composer_height(app, area))]).areas(area);

    let mut sub = vec![s.dir() + &s.branch.as_ref().map(|b| format!(" ({b})")).unwrap_or_default()];
    if let Some(l) = app.live.get(&s.id) {
        let st = if l.status == "busy" { t("working", "arbeitet") } else { t("waiting", "wartet") };
        sub.insert(0, format!("● {st}{}", if l.kind == "interactive" { "" } else { t(" in the background", " im Hintergrund") }));
    }
    sub.extend(s.model.clone());
    sub.push(format!("{} {}", s.prompts, if s.prompts == 1 { t("prompt", "Eingabe") } else { t("prompts", "Eingaben") }));
    sub.push(tf!("{} output tokens", "{} Tokens Ausgabe", human(s.usage().output)));
    sub.push(format!("{:.1} MB", s.size as f64 / 1e6));
    let chat = page(f, body, &s.title(), sub.join(" · "));

    let w = chat.width as usize;
    let mut lines: Vec<Line> = vec![];
    for m in &s.messages {
        if m.human {
            for l in wrap(&m.text, w.saturating_sub(4)) {
                lines.push(Line::from(Span::styled(format!("  {}  ", fit(&l, w.saturating_sub(4))), Style::new().bg(BUBBLE).fg(Color::White))));
            }
        } else if m.text.starts_with("⚙ ") {
            lines.extend(wrap(&tools(&m.text), w).into_iter().map(|l| Line::from(dim(l))));
        } else {
            lines.extend(markdown(&m.text, w));
        }
        lines.push(Line::default());
    }
    lines.pop();
    let max = lines.len().saturating_sub(chat.height as usize);
    app.scroll = app.scroll.min(max);
    f.render_widget(Paragraph::new(lines).scroll(((max - app.scroll).min(u16::MAX as usize) as u16, 0)), chat);
    hits.push((body, Hit::Preview));
    composer(f, app, hits, boxed);
}

/// Umbruch nach Zeichen samt Position des Cursors (Spalte, Zeile).
fn compose_rows(app: &App, w: usize) -> (Vec<String>, (usize, usize)) {
    let Input::Text { value, cursor } = &app.compose else { return (vec![], (0, 0)) };
    let (mut rows, mut used, mut pos) = (vec![String::new()], 0, (0, 0));
    for (i, c) in value.chars().chain([' ']).enumerate() {
        let cw = c.width().unwrap_or(0);
        if c != '\n' && used + cw > w {
            rows.push(String::new());
            used = 0;
        }
        if i == *cursor {
            pos = (used, rows.len() - 1);
        }
        if c == '\n' {
            rows.push(String::new());
            used = 0;
        } else {
            rows.last_mut().unwrap().push(c);
            used += cw;
        }
    }
    (rows, pos)
}

fn composer_height(app: &App, area: Rect) -> u16 {
    let rows = compose_rows(app, area.width.saturating_sub(4).max(4) as usize).0.len() as u16;
    rows.clamp(1, (area.height / 3).clamp(1, 8)) + 3
}

fn composer(f: &mut Frame, app: &App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(if app.writing { DIM } else { LINE }).bg(BG))
        .style(Style::new().bg(BOX));
    let inner = block.inner(area).inner(ratatui::layout::Margin::new(1, 0));
    f.render_widget(block, area);
    hits.push((area, Hit::Compose));
    let [text, bar] = Layout::vertical([Constraint::Min(1), Constraint::Length(1)]).areas(inner);
    let (rows, (cx, cy)) = compose_rows(app, text.width.max(4) as usize);
    if matches!(&app.compose, Input::Text { value, .. } if value.is_empty()) {
        let t = if app.draft { t("Describe the task, Enter starts", "Aufgabe beschreiben, Enter startet") } else { t("Continue here, Enter resumes the session", "Hier weiterschreiben, Enter setzt die Sitzung fort") };
        f.render_widget(Line::from(dim(fit(t, text.width as usize))), text);
    } else {
        let off = (cy + 1).saturating_sub(text.height as usize);
        let lines: Vec<Line> = rows.into_iter().skip(off).take(text.height as usize).map(Line::from).collect();
        f.render_widget(Paragraph::new(lines), text);
        if app.writing && app.modal.is_none() {
            f.set_cursor_position(Position::new(text.x + cx as u16, text.y + (cy - off) as u16));
        }
    }
    if app.writing && app.modal.is_none() && cx == 0 && cy == 0 {
        f.set_cursor_position(Position::new(text.x, text.y));
    }
    let mut x = bar.x;
    for (i, p) in PILLS.iter().enumerate() {
        let v = p.options[app.pills[i]];
        let span = if v.is_empty() { dim(format!("{} ▾", tr(p.label))) } else { color(format!("{v} ▾"), ACCENT) };
        let r = Rect::new(x, bar.y, span.width() as u16, 1).intersection(bar);
        f.render_widget(span, r);
        hits.push((r, Hit::Pill(i + 1)));
        x = r.right() + 2;
    }
    let r = Rect::new(bar.right().saturating_sub(3), bar.y, 3, 1).intersection(bar);
    f.render_widget(Span::styled(" ↑ ", Style::new().bg(BUTTON).fg(Color::Black).add_modifier(Modifier::BOLD)), r);
    hits.push((r, Hit::Send));
}

fn usage(f: &mut Frame, app: &App, area: Rect) {
    let st = &app.stats;
    let inner = page(f, area, t("Usage", "Verbrauch"), t("On this computer, from the saved sessions", "Auf diesem Rechner, aus den gespeicherten Sitzungen").into());
    if !app.loaded {
        return notice(f, inner, t("Reading sessions …", "Lese Sitzungen …"));
    }
    let total = |u: &data::Usage| u.input + u.output + u.cache_write + u.cache_read;
    let mut l = vec![
        Line::from(vec![
            bold(human(total(&st.total))),
            dim(t(" tokens in total: ", " Tokens gesamt, davon ")),
            bold(human(st.total.output)),
            dim(t(" output, ", " Ausgabe, ")),
            bold(human(st.total.input + st.total.cache_write)),
            dim(t(" new input, ", " neue Eingabe, ")),
            bold(human(st.total.cache_read)),
            dim(t(" from cache", " aus dem Cache")),
        ]),
    ];
    if st.cost_sessions > 0 {
        l.push(Line::from(vec![
            bold(format!("{:.2} $", st.cost)),
            dim(tf!(" at API prices, recorded by Claude Code for {} of {} sessions. Not a bill.", " zu API-Preisen, von Claude Code erfasst für {} von {} Sitzungen. Kein Rechnungsbetrag.", st.cost_sessions, app.sessions.len())),
        ]));
    }
    l.extend([Line::default(), Line::from(color(t("Output tokens per day", "Ausgabe-Tokens pro Tag"), ACCENT))]);
    let today = chrono::Local::now().date_naive();
    let days: Vec<_> = (0..(inner.height as i64 - 13).clamp(5, 14)).rev().map(|d| today - chrono::Duration::days(d)).collect();
    let out = |d| st.days.get(d).map_or(0, |u| u.output);
    let max = days.iter().map(out).max().unwrap_or(0).max(1);
    let bar = (inner.width as usize).saturating_sub(16).min(70);
    let name = (inner.width as usize).saturating_sub(40).clamp(10, 28);
    for d in &days {
        let n = out(d);
        let len = if n == 0 { 0 } else { (n as usize * bar / max as usize).max(1) };
        l.push(Line::from(vec![
            dim(format!("{}  ", d.format("%d.%m."))),
            color("█".repeat(len), ACCENT),
            Span::raw(if n == 0 { "·".into() } else { format!(" {}", human(n)) }),
        ]));
    }
    l.extend([Line::default(), Line::from(color(format!("{}{:>10}{:>10}{:>10}{:>10}", fit(t("Model", "Modell"), name), t("Replies", "Antworten"), t("Output", "Ausgabe"), t("Input", "Eingabe"), "Cache"), ACCENT))]);
    for (m, u, n) in &st.models {
        l.push(Line::from(format!("{}{n:>10}{:>10}{:>10}{:>10}", fit(m, name), human(u.output), human(u.input + u.cache_write), human(u.cache_read))));
    }
    f.render_widget(Paragraph::new(l).wrap(Wrap { trim: false }), inner);
}

fn mcp(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    let inner = page(f, area, t("MCP servers", "MCP-Server"), t("Extra tools Claude can use", "Werkzeuge, die Claude zusätzlich nutzen kann").into());
    let rows = match &app.mcp {
        None => return notice(f, inner, t("Checking connections …", "Prüfe Verbindungen …")),
        Some(Err(e)) => return notice(f, inner, e.clone()),
        Some(Ok(l)) if l.is_empty() => return notice(f, inner, t("No MCP servers set up. Press h to add one.", "Keine MCP-Server eingerichtet. Mit h einen hinzufügen.")),
        Some(Ok(l)) => {
            let nw = l.iter().map(|m| m.name.width()).max().unwrap_or(0).min(36);
            let sw = l.iter().map(|m| m.status.width()).max().unwrap_or(0).min(30);
            l.iter()
                .map(|m| {
                    let c = if m.status.contains('✔') || m.status.contains('✓') { GREEN } else if m.status.contains('✘') || m.status.contains('✗') { RED } else { ACCENT };
                    Line::from(vec![Span::raw(format!(" {}  ", fit(&m.name, nw))), color(fit(&m.status, sw), c), dim(format!("  {}", m.target))])
                })
                .collect()
        }
    };
    list(f, app, hits, inner, rows);
}

fn plugins(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    let inner = page(f, area, "Plugins", t("Extensions for Claude Code", "Erweiterungen für Claude Code").into());
    match &app.plugins {
        None => return notice(f, inner, t("Reading plugins …", "Lese Plugins …")),
        Some(Err(e)) => return notice(f, inner, e.clone()),
        _ => {}
    }
    let l = app.visible_plugins();
    if l.is_empty() {
        return notice(f, inner, t("No plugins of your own installed. i installs one, b shows the built-in ones.", "Keine eigenen Plugins installiert. i installiert eines, b zeigt die eingebauten."));
    }
    let name = |p: &claude::Plugin| p.display_name.clone().unwrap_or_else(|| p.id.clone());
    let nw = l.iter().map(|p| name(p).width()).max().unwrap_or(0).min(36);
    let rows = l
        .iter()
        .map(|p| {
            let on = if p.enabled { color(t(" on   ", " an   "), GREEN) } else { dim(t(" off  ", " aus  ")) };
            let origin = if p.builtin() { t("built-in", "eingebaut").into() } else { format!("{} {} ({})", p.id, p.version, p.scope) };
            Line::from(vec![on, Span::raw(fit(&name(p), nw)), dim(format!("  {origin}  {}", p.summary.as_deref().unwrap_or("")))])
        })
        .collect();
    list(f, app, hits, inner, rows);
}

fn setup(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    let area = page(f, area, t("Settings", "Einstellungen"), tilde(&claude::settings_path()));
    let [inner, _, hint, _] =
        Layout::vertical([Constraint::Max(SETTINGS.len() as u16), Constraint::Length(1), Constraint::Max(3), Constraint::Min(0)]).areas(area);
    let rows = match &app.settings {
        Err(e) => return notice(f, inner, tf!("{e}\n\nPress e to open and fix the file.", "{e}\n\nMit e die Datei öffnen und korrigieren.")),
        Ok(m) => SETTINGS
            .iter()
            .map(|s| {
                let v = claude::get(m, s.key);
                let shown = fit(&claude::show(v), 18);
                let val = if v.is_some() { color(shown, ACCENT) } else { dim(shown) };
                Line::from(vec![Span::raw(format!(" {}", fit(tr(s.label), 28))), val])
            })
            .collect(),
    };
    list(f, app, hits, inner, rows);
    notice(f, hint, tr(SETTINGS[app.sel[SETUP]].hint));
}

fn docs(f: &mut Frame, app: &mut App, hits: &mut Vec<(Rect, Hit)>, area: Rect) {
    let area = page(f, area, t("Files", "Dateien"), t("Instructions, memory and configuration", "Anweisungen, Memory und Konfiguration").into());
    let [inner, _, right] = if area.width >= 90 {
        Layout::horizontal([Constraint::Percentage(45), Constraint::Length(3), Constraint::Min(0)]).areas(area)
    } else {
        Layout::vertical([Constraint::Percentage(40), Constraint::Length(1), Constraint::Min(0)]).areas(area)
    };
    let rows = app
        .docs
        .iter()
        .map(|d| {
            // Die Projektordner unter ~/.claude sind lang; der Dateiname zählt.
            let p = if d.group == "Memory" { d.path.file_name().unwrap_or_default().to_string_lossy().into() } else { tilde(&d.path) };
            let new = if d.path.exists() { 0 } else { 7 };
            // Zu lange Pfade vorn kürzen, damit der Dateiname sichtbar bleibt.
            let room = (inner.width as usize).saturating_sub(10 + new);
            let p = if p.width() > room {
                let skip = p.chars().count().saturating_sub(room.saturating_sub(1));
                format!("…{}", p.chars().skip(skip).collect::<String>())
            } else {
                p
            };
            Line::from(vec![dim(format!(" {:<9}", d.group)), Span::raw(p), dim(if d.path.exists() { "" } else { t("  (new)", "  (neu)") })])
        })
        .collect();
    list(f, app, hits, inner, rows);
    let Some(d) = app.docs.get(app.sel[DOCS]) else { return };
    let inner = right;
    let text = match std::fs::read(&d.path) {
        Ok(b) => String::from_utf8_lossy(&b[..b.len().min(200_000)]).into_owned(),
        Err(_) => t("This file does not exist yet. Enter creates it in the editor.", "Die Datei gibt es noch nicht. Enter legt sie im Editor an.").into(),
    };
    let text = data::clean(&text);
    let lines: Vec<Line> = if d.path.extension().is_some_and(|x| x == "md") {
        markdown(&text, inner.width as usize)
    } else {
        wrap(&text, inner.width as usize).into_iter().map(Line::from).collect()
    };
    app.scroll = app.scroll.min(lines.len().saturating_sub(inner.height as usize));
    f.render_widget(Paragraph::new(lines).scroll((app.scroll.min(u16::MAX as usize) as u16, 0)), inner);
    hits.push((inner, Hit::Preview));
}

fn dialog(f: &mut Frame, title: &str, w: u16, h: u16) -> Rect {
    let a = f.area();
    let (w, h) = (w.min(a.width), (h + 2).min(a.height));
    let r = Rect::new((a.width - w) / 2, (a.height - h) / 2, w, h);
    let block = panel(title).style(Style::new().bg(BOX).fg(TEXT));
    let inner = block.inner(r).inner(ratatui::layout::Margin::new(1, 0));
    f.render_widget(Clear, r);
    f.render_widget(block, r);
    inner
}

const HELP: [&str; 2] = ["\
n / i          New session / write text
Enter          Resume the selected session
/              Search sessions
1–6, Tab       Switch section
PgUp PgDn      Scroll the conversation
f              Fork a copy, keep the original
t              Resume in a new window
d / s          Delete / stop background session
a / l          Agent view / show empty sessions
F5 / q         Reload / quit

While writing
Enter          Send         Ctrl+T  In window
Alt+Enter      New line     Ctrl+O  Folder
Shift+Tab      Mode         Ctrl+P  Model
Ctrl+E         Effort       Esc     Done

● orange = working, green = waiting for you", "\
n / i          Neue Sitzung / Text schreiben
Enter          Gewählte Sitzung fortsetzen
/              Sitzungen suchen
1–6, Tab       Bereich wechseln
Bild ↑ ↓       Gespräch rollen
f              Kopie abzweigen, Original bleibt
t              In neuem Fenster fortsetzen
d / s          Löschen / Hintergrund-Sitzung stoppen
a / l          Agentenansicht / leere Sitzungen zeigen
F5 / q         Neu laden / Beenden

Beim Schreiben
Enter          Senden       Strg+T  Im Fenster
Alt+Enter      Neue Zeile   Strg+O  Ordner
Umschalt+Tab   Modus        Strg+P  Modell
Strg+E         Aufwand      Esc     Fertig

● orange = arbeitet, grün = wartet auf dich"];

fn modal(f: &mut Frame, app: &App, hits: &mut Vec<(Rect, Hit)>) {
    let max_w = f.area().width.saturating_sub(4);
    let foot = |r: Rect| Rect::new(r.x, r.bottom().saturating_sub(1), r.width, 1).intersection(r);
    match app.modal.as_ref().unwrap() {
        Modal::Help => {
            let r = dialog(f, t("Help", "Hilfe"), 62.min(max_w), tr(HELP).lines().count() as u16 + 2);
            f.render_widget(Paragraph::new(tr(HELP)), r);
            buttons(f, hits, foot(r), &[("Esc", t("Close", "Schließen"), Esc)], 1);
        }
        Modal::Info { title, text } => {
            let w = 80.min(max_w);
            let lines = wrap(&data::clean(text), w as usize - 4);
            let r = dialog(f, title, w, lines.len() as u16 + 2);
            f.render_widget(Paragraph::new(lines.join("\n")), r);
            buttons(f, hits, foot(r), &[("Esc", t("Close", "Schließen"), Esc)], 1);
        }
        Modal::Confirm { text, yes, .. } => {
            let w = 66.min(max_w);
            let lines = wrap(text, w as usize - 4);
            let r = dialog(f, t("Confirm", "Bestätigen"), w, lines.len() as u16 + 2);
            f.render_widget(Paragraph::new(lines.join("\n")), r);
            buttons(f, hits, foot(r), &[("Enter", yes, Enter), ("Esc", t("Cancel", "Abbrechen"), Esc)], 1);
        }
        Modal::Form(form) => {
            let r = dialog(f, form.title, 84.min(max_w), form.fields.len() as u16 + 4);
            for (i, fd) in form.fields.iter().enumerate() {
                let row = Rect::new(r.x, r.y + i as u16, r.width, 1).intersection(r);
                let on = i == form.focus;
                let [label, val] = Layout::horizontal([Constraint::Length(10), Constraint::Min(1)]).areas(row);
                f.render_widget(if on { color(fd.label, ACCENT) } else { dim(fd.label) }, label);
                match &fd.input {
                    Input::Choice { options, idx } => {
                        let t = if on { format!("‹ {} ›", options[*idx]) } else { format!("  {}", options[*idx]) };
                        f.render_widget(Paragraph::new(t).style(if on { Style::new().bg(SELECT) } else { Style::new() }), val);
                    }
                    Input::Text { value, cursor } => {
                        let before: String = value.chars().take(*cursor).collect();
                        let shift = (before.width() as u16 + 1).saturating_sub(val.width);
                        let st = if on { Style::new().bg(SELECT) } else { Style::new() };
                        f.render_widget(Paragraph::new(value.as_str()).style(st).scroll((0, if on { shift } else { 0 })), val);
                        if on {
                            f.set_cursor_position(Position::new(val.x + before.width() as u16 - shift, val.y));
                        }
                    }
                }
                hits.push((row, Hit::Field(i)));
            }
            let note = Rect::new(r.x, r.y + form.fields.len() as u16 + 1, r.width, 1).intersection(r);
            let hint = form.fields[form.focus].hint;
            f.render_widget(if form.error.is_empty() { dim(hint) } else { color(form.error.clone(), RED) }, note);
            let ok = match form.kind {
                FormKind::Folder => t("Apply", "Übernehmen"),
                FormKind::McpAdd => t("Add", "Hinzufügen"),
                FormKind::PluginAdd => t("Install", "Installieren"),
                FormKind::Setting(_) => t("Save", "Speichern"),
            };
            buttons(f, hits, foot(r), &[("Enter", ok, Enter), ("Esc", t("Cancel", "Abbrechen"), Esc), ("Tab", t("Next field", "Nächstes Feld"), KeyCode::Tab)], 1);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markdown_behaelt_text_und_stil_beim_umbruch() {
        let l = markdown("a **fett** `x*y` ende\n\n## Titel", 8);
        let text: Vec<String> = l.iter().map(|l| l.to_string().trim_end().to_string()).collect();
        assert_eq!(text, ["a fett", "x*y ende", "", "Titel"]);
        assert!(l[0].spans[1].style.add_modifier.contains(Modifier::BOLD));
        assert_eq!(l[1].spans[0].style.fg, Some(ACCENT));
    }

    #[test]
    fn werkzeuge_zusammenfassen() {
        assert_eq!(tools("⚙ Bash, Read, Bash"), "Bash ×2, Read");
    }
}
