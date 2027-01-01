# cdeck

Ein Fenster für [Claude Code](https://claude.com/claude-code) unter Linux: links deine Sitzungen, rechts das
Gespräch mit Claude. Ganz ohne Terminal: schreiben, zusehen und Änderungen per Klick freigeben.

*[English](README.md)*

![cdeck](docs/screenshot.png)

- In jeder Sitzung einfach weiterschreiben, auch in mehreren gleichzeitig
- Befehle, Änderungen und Ergebnisse erscheinen als Karten im Gespräch
- Knöpfe für Freigaben, Rückfragen und Pläne; Modus, Modell und Aufwand sind im Betrieb änderbar
- Befehle von Claude Code wie `/compact`, mit Vorschlägen beim Tippen von `/`
- Sitzungen suchen, fortsetzen, abzweigen und löschen (in den Papierkorb)
- Verbrauch pro Tag und Modell
- MCP-Server, Plugins, Einstellungen, `CLAUDE.md` und Memory verwalten
- Plugins und Projektvorlagen per Repo-Link hinzufügen
- Einen Ordner prüfen und auf GitHub hochladen
- Englisch oder Deutsch, umschaltbar unter Settings

Kein offizielles Programm von Anthropic.

## Voraussetzungen

- Linux mit Wayland oder X11 und OpenGL
- [Claude Code](https://claude.com/claude-code), angemeldet
- git für Erweiterungen und die GitHub-Seite, dort zusätzlich [GitHub CLI](https://cli.github.com) (`gh`)
- ein paar übliche Bibliotheken, dazu fish für den freiwilligen Knopf **Terminal**:

| System | Befehl |
|---|---|
| Arch, CachyOS, Manjaro | `sudo pacman -S --needed fish fontconfig libglvnd libxkbcommon libxkbcommon-x11 libxcursor libxi wayland` |
| Debian, Ubuntu, Mint | `sudo apt install fish fontconfig libegl1 libgl1 libxkbcommon0 libxkbcommon-x11-0 libxcursor1 libxi6 libwayland-client0 libwayland-egl1` |
| Fedora | `sudo dnf install fish fontconfig libglvnd-egl libglvnd-glx libxkbcommon libxkbcommon-x11 libXcursor libXi libwayland-client libwayland-egl` |

## Installieren

### Fertiges Paket

Für Rechner mit x86_64 und glibc ab 2.30, also etwa Ubuntu 20.04, Debian 12 oder neuer. Getestet auch mit Fedora.
Lade `cdeck-linux-x86_64.tar.gz` unter **Releases** herunter, dann:

```sh
tar xf cdeck-linux-x86_64.tar.gz
cd cdeck-linux-x86_64
./install.sh
```

### Selbst bauen

Für alle anderen Systeme, zum Beispiel ARM oder Alpine. Braucht [Rust](https://rustup.rs) ab 1.95 und einen C-Linker
(`gcc`, unter Debian `build-essential`, unter Arch `base-devel`).
Im heruntergeladenen Quellcode:

```sh
./install.sh
```

Installiert wird nur in deinen Benutzerordner (`~/.local`). `./install.sh --uninstall` entfernt alles wieder.

## Benutzen

| Befehl | Wirkung |
|---|---|
| `cdeck` | Fenster öffnen |
| `cdeck tui` | Oberfläche im Terminal, z. B. über SSH |
| `cdeck lang en` / `cdeck lang de` | Sprache einstellen |
| `cdeck ls` | Sitzungen auflisten |
| `cdeck r [ID]` | Sitzung im aktuellen Terminal fortsetzen |

Enter sendet, Umschalt+Enter macht eine neue Zeile, Esc hält Claude an. Auch während Claude arbeitet, kannst du
weiterschreiben. Ins Fenster gezogene Dateien landen in der Nachricht. Punkte in der Liste: orange = Claude arbeitet,
blau = Claude braucht deine Antwort, grün = bereit, leerer Ring = läuft in einem anderen Terminal.

Ein paar Funktionen gibt es nur in der eigenen Oberfläche von Claude Code, zum Beispiel das Anmelden. Der Knopf
**Terminal** öffnet die Sitzung dort, in einem eingebauten fish-Terminal.

## Erweiterungen

Unter **Einstellungen → Erweiterungen** den Link eines Repos einfügen und auf **Prüfen** klicken. cdeck lädt es, ohne
etwas daraus auszuführen, und zeigt, was darin steckt, auch jeden Hook und Server, den Claude Code starten würde.
Danach entscheidest du.

- **Plugins** und Repos mit Skills, Agenten oder Befehlen werden in jeder Sitzung geladen, die du in cdeck startest oder
  fortsetzt. Du kannst sie abschalten oder Ordner ausnehmen.
- **Projektvorlagen** (Repos mit einem Ordner `.claude`) werden nicht geladen. **Neues Projekt** kopiert sie in einen neuen Ordner.
- Aktualisiert wird nur, wenn du auf **Aktualisieren** klickst; der Inhalt wird dann erneut gezeigt.
- Erweiterungen gelten nur in cdeck, über `claude --plugin-dir`. Deine Einstellungen von Claude Code bleiben, wie sie
  sind. Soll ein Plugin überall in Claude Code gelten, nimm die Seite **Plugins**.

Erweiterungen können Programme mit deinen Rechten ausführen. Füge nur hinzu, was du für vertrauenswürdig hältst.

## Auf GitHub hochladen

Auf der Seite **GitHub** (oder über den Knopf in einer Sitzung) meldest du dich über das offizielle Programm `gh` an,
wählst einen Ordner und siehst vor dem Hochladen jede Datei. Neue Projekte sind privat, solange du nichts anderes wählst.

- cdeck warnt vor Dateien, die nach Passwörtern oder Schlüsseln aussehen, auch in früheren Commits. Die Prüfung erkennt
  nur bekannte Muster und ersetzt nicht deinen Blick auf die Liste.
- Commits aus cdeck tragen die Noreply-Adresse von GitHub, nicht deine E-Mail.
- Es wird nie mit Gewalt überschrieben. Das Zugangstoken bleibt bei `gh`.
- „Von Claude vorbereiten lassen“ startet Claude im Ordner mit dem Auftrag, README und `.gitignore` zu schreiben,
  aber nichts hochzuladen.

## Gut zu wissen

- Erweiterungen liegen in `~/.local/share/cdeck/extensions`, ihre Liste in `~/.config/cdeck/extensions.json`.
- cdeck liest lokale Dateien aus `~/.claude`. Ins Netz geht es nur über `claude`, für Erweiterungen über `git` und auf der GitHub-Seite über `gh` und `git`.
- Vor jeder Änderung an `settings.json` wird der alte Stand als `settings.json.cdeck-bak` gesichert.
- Die Sitzungsdateien sind ein internes Format von Claude Code und können sich mit Updates ändern.
- `CDECK_CLAUDE` und `CDECK_GH` starten andere Programme statt `claude` und `gh`, `CLAUDE_CONFIG_DIR` wählt einen anderen Datenordner.

## Code

`data.rs` liest die Daten, `claude.rs` ruft `claude` auf und schreibt Einstellungen, `app.rs` enthält Zustand und
Bedienung, `chat.rs` spricht mit Claude Code (`claude -p` mit `stream-json`), `chatui.rs` zeichnet das
Gespräch, `gui.rs` das Fenster, `term.rs` ist das eingebettete Terminal, `ui.rs` zeichnet die
Terminal-Oberfläche, `github.rs` prüft Ordner und lädt sie hoch,
`extensions.rs` lädt und prüft Erweiterungen, `extui.rs` zeichnet ihre Einstellungen,
`lang.rs` wählt die Sprache, `desktop.rs` legt den Starter an. Tests: `cargo test` (braucht fish).

## Lizenz

[MIT](LICENSE)
