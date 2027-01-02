# wisp

A lightweight, fast, easily customizable terminal for Linux, which also runs on macOS.

![An image shown in wisp, with tabs above it](docs/images.png)

## Installing

```sh
curl -fsSL https://raw.githubusercontent.com/AaronYTDev/wisp/main/install.sh | sh
```

This downloads the binary of the [latest release](https://github.com/AaronYTDev/wisp/releases/latest)
(x86_64 or aarch64, glibc 2.35 or newer), installs it to `~/.local/bin` and adds a menu entry. It also
installs [whish](https://github.com/AaronYTDev/whish), the shell made for wisp. It needs no root. Run it
again to update.

To build the newest source instead, add `--source` or `-s`. This takes a few minutes and needs
[Rust](https://rustup.rs) 1.91 or newer and a C compiler:

```sh
curl -fsSL https://raw.githubusercontent.com/AaronYTDev/wisp/main/install.sh | sh -s -- --source
```

From a copy of the source, `./install.sh --source` builds that copy.

GitHub also builds binaries of every change: open the latest run on the
[Actions page](https://github.com/AaronYTDev/wisp/actions/workflows/build.yml) and download one under
Artifacts (needs a GitHub login).

### macOS

The same command works on macOS 11 or newer, on Apple and Intel processors:

```sh
curl -fsSL https://raw.githubusercontent.com/AaronYTDev/wisp/main/install.sh | sh
```

It installs `wisp.app` to Applications and the command `wisp`. Run it again to update.

Or download `wisp-macos.pkg` from the [latest release](https://github.com/AaronYTDev/wisp/releases/latest). Apple has not
signed it, so macOS blocks a copy downloaded with a browser the first time: allow it under System Settings, Privacy &
Security. The command above avoids this.

The usual Command keys work (Cmd+C, V, T, W, N, K, F, D, 1 to 9 and comma; Cmd+Shift+T, [ and ] for tabs). `option_as_alt` under `[keyboard]` makes Option
act as Alt. See-through windows and whish are not available there.

To uninstall, delete `wisp.app` and the command (`which wisp` shows where it is).

### Uninstalling on Linux

Delete `~/.local/bin/wisp`, `~/.local/bin/whish`, `~/.config/whish`, `~/.local/share/applications/wisp.desktop` and `~/.config/wisp`.

## Customizing

Press **Ctrl+,** or run `wisp config`. Every change is saved and applied at once; `u` undoes it.
The theme list previews each theme as you move through it.

| Settings | Themes |
|---|---|
| ![The settings editor](docs/settings.png) | ![Choosing a theme with a live preview](docs/themes.png) |

Press `/` in the editor to find a setting by name. The editor changes `~/.config/wisp/config.toml` and keeps your comments. You can also edit that file
yourself (`e` in the editor opens it): changes apply when you save, and every setting is explained
there. Mistakes show a message and never stop wisp from starting.

Try a setting without editing anything: `wisp -o theme=nord -o font.size=14 -o window.opacity=0.85`

**Your own theme:** copy a file from `themes/` to `~/.config/wisp/themes/NAME.toml`, edit it, and set `theme = "NAME"`.

**Light and dark:** set `theme_light` and `theme_dark` to follow the desktop as it changes (on Linux this needs `gdbus`
and a desktop portal).

**Several files:** `include = ["work.toml"]` reads more settings from files beside the config.

**Colors from your wallpaper:** with the [Serpantinum](https://github.com/ilyamiro/serpantinum) desktop
shell, set `theme = "serpantinum"`. Wisp then uses its Matugen colors, or its preset, in the same way
as Serpantinum's themes for other terminals, and changes along with them. Nothing has to be set up in
Serpantinum. The theme list shows this theme once Serpantinum has made its colors.

**Your own keys:**

```toml
[keys]
"ctrl+shift+g" = "send:git status\n"   # type something
"ctrl+shift+b" = "run:firefox"         # start something
"f11" = "none"                         # unbind
"ctrl+a>v" = "split_right"             # Ctrl+A, then V
"ctrl+shift+s" = ["select_all", "copy"] # several actions
"alt+r" = "mode:resize"                # keys that work until Esc is pressed

[modes.resize]
"left" = "resize_left"
"right" = "resize_right"

[mouse_keys]
"right" = "extend_selection"
"ctrl+wheel_up" = "zoom_in"
```

Ctrl+Shift+P lists all actions with their keys. The settings cover much more: a picture or logo behind
the text, ligatures and font features, fonts for icons, a cursor trail, the scrollbar, the look and place
of the tab bar, what links are and what opens them, marked words, sounds, and commands to run on events
(`[hooks]`).

## Shell

New tabs run [whish](https://github.com/AaronYTDev/whish), a small, fast shell that asks before it runs
dangerous commands such as `rm`. Its settings are on the page Shell of the settings. Without whish, tabs
run your login shell.

To use another shell:

```sh
wisp shell            # choose from a list
wisp shell fish       # or name one; `login` is your login shell, `whish` the default
```

This only affects wisp, not the rest of the system.

![The page Shell in the settings](docs/shell.png)

## Images

    wisp img photo.jpg animation.gif     # also: -c COLUMNS  -r ROWS  -f contain|cover|stretch

Shows PNG, JPEG, GIF and WebP, also over ssh. Programs that draw images with Kitty's graphics
protocol work too. Wisp adds a few things to that protocol: see [PROTOCOL.md](PROTOCOL.md).

## Tabs

Click `x` to close a tab and `+` to open one. Drag tabs to reorder them, middle-click to close, scroll
over the bar to switch. A `!` marks a tab whose bell rang. Closing a tab where a program is still
running has to be repeated (`confirm_close` in the config turns that off). Double-click a tab to name it.

## Panes

![Three panes and the list of actions](docs/panes.png)

Ctrl+Shift+Enter opens another terminal in the same tab; the actions `split_left`, `split_right`,
`split_up` and `split_down` choose a side. Ctrl+Shift+L goes through the layouts: free splits, `tall`,
`fat`, `grid`, `columns`, `rows`, and `stack`, which shows one at a time.

A session file opens tabs and panes at the start. Put it beside the config and set `session = "work.toml"`
under `[window]`:

```toml
[[tab]]
title = "site"
layout = "tall"
[[tab.pane]]
dir = "~/site"
[[tab.pane]]
run = "npm start"
split = "right"

[[tab]]
run = "htop"
```

The action `save_session` writes the open tabs, panes and folders to such a file. Put it on a key or choose it
with Ctrl+Shift+P.

## Disasters

Press Enter on `sudo rm -rf /*` and wisp asks before the shell gets it. The same goes for overwriting or formatting
disks, fork bombs, crashing the kernel, and a few more, in any shell and over ssh. Add your own under `[behavior]`:

```toml
confirm_words = ["push --force", "DROP TABLE"]
```

It reads the line on the screen, so it can't see what scripts and aliases do. `confirm_danger = false` turns it off.

## Shell marks and remote control

whish tells wisp where prompts and output are. So you can jump between prompts, open or copy the output
of the last command, and be told when a long command ends (`notify_after`). Other shells can do the same
by printing the OSC 133 sequences in their prompt.

With `remote_control = true` under `[behavior]`, programs inside wisp can control it:

```sh
wisp do split_right:htop          # any action, or several
wisp do list                      # tabs and panes
wisp do @3 'send:hello'           # in pane 3
```

It is off by default because actions can type commands, so anything running in wisp could too.

## Default keys

| Keys | Action |
|---|---|
| Ctrl+Shift+C / V, Shift+Insert | copy / paste, paste selection |
| Ctrl+Shift+T / W / N | new tab / close tab / new window |
| Ctrl+Tab, Ctrl+Shift+Tab, Alt+1..9 | switch tabs |
| Ctrl+Shift+PageUp / PageDown | move tab |
| Ctrl+Shift+Enter / X | new pane / close pane |
| Alt+Shift+arrows, Ctrl+Shift+] / [ | switch panes |
| Ctrl+Shift+O | open the last closed tab again, in its folder |
| Ctrl+Shift+Space | copy mode: move, select and copy with the keys of vi |
| Ctrl+Shift+L / Z | next layout / show only this pane |
| Ctrl+Shift+P | all actions |
| Ctrl+Shift+E | open a link by typing its letters |
| Ctrl+Shift+U | type a character by its number |
| Ctrl+Shift+, / . | previous / next prompt |
| Ctrl+Shift+H / G | history / last output in a pager |
| Ctrl+Plus / Minus / 0 | zoom |
| Ctrl+Shift+F | search the scrollback; Tab switches to patterns (regex) |
| Shift+PageUp / PageDown / Home / End | scroll |
| Ctrl+Shift+K | clear the screen and scrollback |
| Ctrl+Shift+Y | preview the next theme |
| Ctrl+, / Ctrl+Shift+R | settings / reload the config |
| F11 | fullscreen |

Mouse: double-click selects a word, triple-click a line, Alt+drag a block. Middle-click pastes the
selection. Ctrl+click (also Cmd+click on macOS) opens a link. When the text of a link hides
where it goes, the bottom line shows it. Hold Shift to select inside programs that use the mouse.

## How it works

| File | Job |
|---|---|
| `src/app.rs`, `src/app/` | window, tabs, panes, events, actions, drawing, mouse, remote control |
| `src/layout.rs`, `src/popup.rs` | where panes and tabs go; search, the action list and other popups |
| `src/text.rs` | text with its colors, prompts and the output of commands |
| `src/pty.rs` | reads program output, separates image commands, moves images with the text |
| `src/gfx.rs`, `src/decode.rs` | the graphics protocol; decoding and scaling on other threads |
| `src/render.rs` | draws only the rows that changed, on the CPU |
| `src/font.rs`, `src/boxdraw.rs` | glyphs, font fallback, emoji, gapless borders |
| `src/guard.rs` | notices commands that would ruin the system |
| `src/fontscan.rs` | finds fonts where fontconfig is missing, as on macOS |
| `src/input.rs` | keys, mouse, paste, link detection |
| `src/config.rs` | settings, themes, key bindings |
| `src/tui.rs`, `src/img.rs` | `wisp config`, `wisp shell` and `wisp img` |

Tests: `cargo test`. `FUZZ=4000 cargo test hostile` sends more random image commands than usual.

Escape sequences and scrollback are handled by the `alacritty_terminal` library.
Kitty's keyboard protocol is supported. Not supported: Sixel images, shaders. X11 by default (works on Wayland through
XWayland); `./install.sh --source --features wayland` builds native Wayland support.

## License

GPL-3.0-or-later: see [LICENSE](LICENSE). You may use, change and share wisp, but versions you
distribute must stay under the same license, with their source code available.
