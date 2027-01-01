# cdeck

A Linux desktop window for [Claude Code](https://claude.com/claude-code): your sessions on the left and the
conversation with Claude on the right. No terminal needed: write, watch Claude work and approve changes with a click.

*[Deutsch](README.de.md)*

![cdeck](docs/screenshot.png)

- Type in any session and Claude continues it, several at once if you like
- Commands, file changes and results appear as cards in the conversation
- Buttons for permissions, questions and plans; mode, model and effort can be changed while Claude runs
- Claude Code commands such as `/compact` with suggestions when you type `/`
- Search, resume, fork and delete sessions (deleting moves them to the trash)
- Usage per day and model
- Manage MCP servers, plugins, settings, `CLAUDE.md` and memory
- Add plugins and project templates by pasting a repository link
- Check a folder and upload it to GitHub
- English or German, selectable under Settings

Not an official Anthropic product.

## Requirements

- Linux with Wayland or X11 and OpenGL
- [Claude Code](https://claude.com/claude-code), signed in
- git, for extensions and the GitHub page, which also needs the [GitHub CLI](https://cli.github.com) (`gh`)
- a few common libraries, and fish for the optional **Terminal** button:

| System | Command |
|---|---|
| Arch, CachyOS, Manjaro | `sudo pacman -S --needed fish fontconfig libglvnd libxkbcommon libxkbcommon-x11 libxcursor libxi wayland` |
| Debian, Ubuntu, Mint | `sudo apt install fish fontconfig libegl1 libgl1 libxkbcommon0 libxkbcommon-x11-0 libxcursor1 libxi6 libwayland-client0 libwayland-egl1` |
| Fedora | `sudo dnf install fish fontconfig libglvnd-egl libglvnd-glx libxkbcommon libxkbcommon-x11 libXcursor libXi libwayland-client libwayland-egl` |

## Install

### Prebuilt package

For x86_64 with glibc 2.30 or newer, such as Ubuntu 20.04, Debian 12 or later. Also tested on Fedora.
Download `cdeck-linux-x86_64.tar.gz` from **Releases**, then:

```sh
tar xf cdeck-linux-x86_64.tar.gz
cd cdeck-linux-x86_64
./install.sh
```

### Build it yourself

For all other systems, such as ARM or Alpine. Needs [Rust](https://rustup.rs) 1.95 or newer and a C linker
(`gcc`; `build-essential` on Debian, `base-devel` on Arch). In the source folder:

```sh
./install.sh
```

Everything goes into your user folder (`~/.local`). `./install.sh --uninstall` removes it again.

## Use

| Command | Effect |
|---|---|
| `cdeck` | Open the window |
| `cdeck tui` | Interface in the terminal, e.g. over SSH |
| `cdeck lang en` / `cdeck lang de` | Set the language |
| `cdeck ls` | List sessions |
| `cdeck r [ID]` | Resume a session in the current terminal |

Enter sends, Shift+Enter adds a line, Esc stops Claude. You can write more while Claude is working. Files dragged into the
window are added to the message. Dots in the list: orange = Claude is working, blue = Claude needs your answer, green =
ready, empty ring = running in another terminal.

A few Claude Code functions only exist in its own interface, such as signing in. The **Terminal** button opens the session
there, in a built-in fish terminal.

## Extensions

Under **Settings → Extensions**, paste the link of a repository and click **Check**. cdeck downloads it without running
anything and shows what is inside, including every hook and server Claude Code would start. Then you decide.

- **Plugins** and repositories with skills, agents or commands are loaded in every session you start or resume in cdeck.
  You can switch them off or exclude folders.
- **Project templates** (repositories with a `.claude` folder) are not loaded. **New project** copies them into a new folder.
- Updates only happen when you click **Update**, and show the contents again first.
- Extensions only apply in cdeck, through `claude --plugin-dir`. Your Claude Code settings stay as they are. To install a
  plugin for Claude Code everywhere, use the **Plugins** page.

Extensions can run programs with your rights. Only add what you trust.

## Upload to GitHub

On the **GitHub** page (or with the button in a session) you sign in through the official `gh` tool, choose a folder and
see every file before anything is uploaded. New repositories are private unless you choose otherwise.

- cdeck warns about files that look like passwords or keys, including in earlier commits. It only recognises known
  patterns, so still look through the list yourself.
- Commits made by cdeck use GitHub's noreply address, not your email.
- It never force-pushes. The access token stays with `gh`.
- “Let Claude prepare it” starts Claude in the folder and asks it to write the README and `.gitignore`, but to upload nothing.

## Good to know

- Extensions are stored in `~/.local/share/cdeck/extensions`, their list in `~/.config/cdeck/extensions.json`.
- cdeck reads local files from `~/.claude`. It only goes online through `claude`, through `git` for extensions, and through `gh` and `git` on the GitHub page.
- Before every change to `settings.json`, the previous state is saved as `settings.json.cdeck-bak`.
- The session files are an internal format of Claude Code and may change with updates.
- `CDECK_CLAUDE` and `CDECK_GH` run other programs instead of `claude` and `gh`. `CLAUDE_CONFIG_DIR` selects another data folder.

## Code

`data.rs` reads the data, `claude.rs` calls `claude` and writes settings, `app.rs` holds state and key handling,
`chat.rs` talks to Claude Code (`claude -p` with `stream-json`), `chatui.rs` draws the conversation,
`gui.rs` draws the window, `term.rs` is the embedded terminal, `ui.rs` draws the terminal interface, `github.rs` checks
and uploads folders, `extensions.rs` loads and inspects extensions, `extui.rs` draws their settings, `lang.rs` selects the language, `desktop.rs` creates the launchers. Code comments are in German.
Tests: `cargo test` (needs fish and git).

## License

[MIT](LICENSE)
