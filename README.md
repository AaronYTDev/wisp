# wisp

A lightweight, fast, easily customizable terminal for Linux.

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

To uninstall, delete `~/.local/bin/wisp`, `~/.local/bin/whish`, `~/.config/whish`, `~/.local/share/applications/wisp.desktop` and `~/.config/wisp`.

## Customizing

Press **Ctrl+,** or run `wisp config`. Every change is saved and applied at once; `u` undoes it.
The theme list previews each theme as you move through it.

| Settings | Themes |
|---|---|
| ![The settings editor](docs/settings.png) | ![Choosing a theme with a live preview](docs/themes.png) |

The editor changes `~/.config/wisp/config.toml` and keeps your comments. You can also edit that file
yourself (`e` in the editor opens it): changes apply when you save, and every setting is explained
there. Mistakes show a message and never stop wisp from starting.

Try a setting without editing anything: `wisp -o theme=nord -o font.size=14 -o window.opacity=0.85`

**Your own theme:** copy a file from `themes/` to `~/.config/wisp/themes/NAME.toml`, edit it, and set `theme = "NAME"`.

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
```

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
running has to be repeated (`confirm_close` in the config turns that off).

## Default keys

| Keys | Action |
|---|---|
| Ctrl+Shift+C / V, Shift+Insert | copy / paste, paste selection |
| Ctrl+Shift+T / W / N | new tab / close tab / new window |
| Ctrl+Tab, Ctrl+Shift+Tab, Alt+1..9 | switch tabs |
| Ctrl+Shift+PageUp / PageDown | move tab |
| Ctrl+Plus / Minus / 0 | zoom |
| Ctrl+Shift+F | search the scrollback |
| Shift+PageUp / PageDown / Home / End | scroll |
| Ctrl+Shift+K | clear the screen and scrollback |
| Ctrl+Shift+Y | preview the next theme |
| Ctrl+, / Ctrl+Shift+R | settings / reload the config |
| F11 | fullscreen |

Mouse: double-click selects a word, triple-click a line, Alt+drag a block. Middle-click pastes the
selection. Ctrl+click opens a link. Hold Shift to select inside programs that use the mouse.

## How it works

| File | Job |
|---|---|
| `src/app.rs` | window, tabs, events |
| `src/pty.rs` | reads program output, separates image commands, moves images with the text |
| `src/gfx.rs`, `src/decode.rs` | the graphics protocol; decoding and scaling on other threads |
| `src/render.rs` | draws only the rows that changed, on the CPU |
| `src/font.rs`, `src/boxdraw.rs` | glyphs, font fallback, emoji, gapless borders |
| `src/input.rs` | keys, mouse, paste, link detection |
| `src/config.rs` | settings, themes, key bindings |
| `src/tui.rs`, `src/img.rs` | `wisp config`, `wisp shell` and `wisp img` |

Tests: `cargo test`. `FUZZ=4000 cargo test hostile` sends more random image commands than usual.

Escape sequences and scrollback are handled by the `alacritty_terminal` library.
Kitty's keyboard protocol is supported. Not supported: ligatures, split panes, Sixel images. X11 by default (works on Wayland through
XWayland); `./install.sh --source --features wayland` builds native Wayland support.

## License

GPL-3.0-or-later: see [LICENSE](LICENSE). You may use, change and share wisp, but versions you
distribute must stay under the same license, with their source code available.
