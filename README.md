# Rocky Terminal

Rocky is a Linux desktop terminal written in Rust. It uses `winit` for the
window/event loop, `softbuffer` and `fontdue` for CPU-based text rendering,
fontconfig for font discovery, and `alacritty_terminal` for VT processing and
the PTY. Wayland is the
priority platform; Arch Linux and CachyOS are the primary packaging targets.

## Features

- Real processes on a real PTY per pane. Children get `TERM` (configurable,
  default `xterm-256color`), `COLORTERM=truecolor`, `TERM_PROGRAM=rocky`,
  `TERM_PROGRAM_VERSION`, `ROCKY_SESSION_ID`, `ROCKY_SOCKET` and any
  `behavior.env` entries. Closing a pane sends SIGHUP to its process group and
  reaps it; SIGTERM/SIGINT/SIGHUP to Rocky close every session in order.
- Alacritty VT engine with Rocky's own PTY I/O loop, so Kitty graphics
  commands run at their exact position in the output stream.
- Tabs (reorder, close button, `+` button) with nested splits, draggable
  dividers, pane zoom, directional focus, unfocused-pane dimming and close
  confirmation when a program other than the shell is running.
- Integrated preferences window (`Ctrl+,`): theme and background, appearance,
  colors, cursor, terminal, mouse/clipboard, tabs/panes, shortcuts
  (press-to-record) and performance. Saving edits only the changed keys of `rocky.toml` and keeps
  your comments and formatting; a `rocky.toml.bak` copy is written once.
- Fonts by family name or path through fontconfig, real bold/italic/bold-italic
  faces when available (synthetic otherwise), configured fallback fonts and
  automatic per-glyph fallback, plus built-in box drawing, block, shade,
  braille and powerline glyphs that join seamlessly.
- Colour emoji from bitmap colour fonts (Noto Color Emoji and other CBDT/sbix
  fonts), in the terminal and in tab titles, including ZWJ sequences, skin
  tones, flags, keycaps and VS16 presentation drawn as one glyph.
- Optional font ligatures (`typography.ligatures`), shaped with rustybuzz and
  kept on the cell grid; the cell under the cursor is never joined.
- Complex scripts shaped on their cells (Indic, Sinhala, Tibetan, Myanmar,
  Khmer); grapheme cluster mode (DEC 2027) for programs that count graphemes,
  such as Neovim; Hebrew and Arabic rows drawn right to left on the primary
  screen, with joined Arabic, while the grid stays logical.
- Input methods: composition text (preedit) is drawn at the cursor, and the
  input method is told where the cursor is to place its candidate window.
- Damage tracking: only the rows that changed are redrawn and presented.
- Underline styles (single, double, curly, dotted, dashed) with SGR 58 colors,
  strikeout, dim, reverse, hidden, OSC 8 hyperlinks and detected URLs
  (Ctrl+click opens them with `xdg-open`).
- Keyboard: xterm modifier encoding, application cursor/keypad modes,
  Shift+Tab, Ctrl/Alt combinations, F1-F20 and the Kitty keyboard protocol.
  Every shortcut is configurable; `Ctrl+C` always reaches the program.
- Mouse: all reporting modes with SGR/UTF-8 encodings, alternate scroll,
  horizontal wheel, Shift to bypass; word/line/block selection, PRIMARY
  selection and middle-click paste.
- Scrollback with a position indicator, search (`Ctrl+Shift+F`), clear
  scrollback and select all.
- Shell integration (0.5.0): prompt marks (OSC 133) to jump between prompts
  and copy the last command's output, the exit status of each command, and
  a desktop notification when a long command finishes in a hidden pane.
  Loaded automatically for zsh; built into fish 4; one line for bash.
- Command palette (`Ctrl+Shift+P`) with every action and tab, right-click
  context menus for the terminal and the tab bar, tab rename
  (`Ctrl+Shift+R` or double click), "close other tabs", an activity dot on
  tabs that rang the bell or finished a command, automatic tab titles
  (program and directory) and short on-screen status messages.
- Optional session restore: tabs, splits and their proportions, working
  directories, tab names and focus come back when Rocky starts.
- Desktop notifications requested by programs (OSC 9, OSC 777) through
  `notify-send`.
- Kitty Graphics Protocol, including Unicode placeholders (`U=1`), animation
  and relative placements: see below.
  Images scroll with the text.
- Remote control through `rocky ctl` and `rocky browser --split` for
  terminal-browser in a Rocky pane.
- Themes, profiles, backgrounds, live reload, CLI management and diagnostics.

The VT parser is Alacritty's; Rocky does not implement a second one.

## CLI

```sh
rocky --help | --version | --config
rocky config edit              # edit with $VISUAL or $EDITOR
rocky theme --help             # list/set/create/duplicate/import/export/delete
rocky profile --help
rocky doctor                   # read-only environment diagnostics
rocky capabilities             # exactly what is and is not implemented
rocky ctl --help               # control the running window (inside Rocky)
rocky browser [URL] [--split right|left|down|up] [--size 0.2-0.95]
rocky debug render-bench [N]   # measure snapshot/draw time off-screen
rocky shell-integration SHELL  # print the prompt-mark script (bash, zsh, fish)
```

`rocky doctor` never creates or modifies the configuration. `rocky debug
render-bench` uses built-in defaults and does not read or write your file.

### Remote control

Each Rocky process listens on `$XDG_RUNTIME_DIR/rocky/rocky-<pid>.sock`
(directory 0700, socket 0600, peers must have the same user id) and exports the
path as `ROCKY_SOCKET` to its panes. From a pane:

```sh
rocky ctl ls                                   # panes, sizes, cwd, titles
rocky ctl split --direction down --size 0.3 -- htop
rocky ctl new-tab -- nvim notes.md
rocky ctl send-text --pane 2 'make test'
rocky ctl focus 2
rocky ctl close 3
```

## Themes and profiles

The built-in theme names are `rocky-dark`, `rocky-light`, `nord`, `dracula`,
`tokyo-night`, `catppuccin-mocha`, `gruvbox-dark`, `monokai`, `solarized-dark`,
and `solarized-light`. These are Rocky palette definitions, not bundled upstream
theme files or official ports. Names indicate their color style; their
respective projects retain their names and marks. See upstream projects and
licensing information: [Nord](https://github.com/nordtheme/nord),
[Dracula](https://github.com/dracula/dracula-theme),
[Tokyo Night](https://github.com/enkia/tokyo-night-vscode-theme),
[Catppuccin](https://github.com/catppuccin/catppuccin),
[Gruvbox](https://github.com/morhetz/gruvbox),
[Solarized](https://github.com/altercation/solarized), and
[Monokai](https://monokai.pro/). Rocky ships its own configuration values only;
it does not copy upstream theme assets or source files.

Themes and profiles live in `~/.config/rocky/rocky.toml`. On first run Rocky
creates this file only if it does not already exist. Existing files are never
replaced: the preferences window and the `rocky theme`/`rocky profile`
commands merge their changes into the file with `toml_edit`, preserving
comments, and keep a one-time `rocky.toml.bak`. A concise example is in
[rocky.example.toml](./data/rocky.example.toml).

List built-in and custom themes or profiles:

```sh
rocky themes
rocky profiles
```

Select one:

```sh
rocky theme set nord
rocky profile use development
rocky profile use default
```

Duplicate, import, export, and delete custom entries:

```sh
rocky theme duplicate nord my-nord
rocky theme export my-nord "$HOME/my-nord.toml"
rocky theme import my-imported-theme "$HOME/my-nord.toml"
rocky theme delete my-imported-theme

rocky profile duplicate default development
rocky profile export development "$HOME/development.toml"
rocky profile import workstation "$HOME/development.toml"
rocky profile delete workstation
```

Export and example destinations are created exclusively; Rocky will not
overwrite an existing file. Built-in themes and the `default` profile cannot be
deleted. A theme referenced by any profile also cannot be deleted. Edit theme
colors and profile settings directly in TOML; save the file to apply supported
changes to a running instance.

Each theme can define foreground, background, cursor, selection and selected
text colors, its 16 ANSI colors, and optionally all 256 xterm colors. Without a
256-entry override, indices 16-255 use the xterm palette. Theme records also
may set `scrollbar_thumb` for the scrollback position indicator; `extra`
color keys are kept but unused.

### Example configuration

```toml
active_profile = "default"

[profiles.default]
font = "/usr/share/fonts/TTF/DejaVuSansMono.ttf"
font_size = 14.0
theme = "rocky-dark"
window_width = 1100
window_height = 700
window_title = "Rocky Terminal"
scrollback_lines = 10000
# shell = "/usr/bin/fish"
# shell_args = ["--login"]
# working_directory = "/home/user/projects"

[profiles.default.cursor]
style = "terminal" # terminal, block, block_blink, beam, underline
blink = true
interval_ms = 530
hide_when_unfocused = true

[profiles.default.background]
# image = "/home/user/Pictures/terminal.webp"
enabled = true        # false hides the image but keeps the path
fit = "cover"         # cover, contain, stretch, center, tile
opacity = 0.25
intensity = 0.6
readable_text = true  # tone the image down where text would be hard to read

[profiles.default.typography]
font_weight = "normal" # normal or bold
# bold_font = "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf"
horizontal_spacing = 0.0
vertical_spacing = 0.0
# line_height = 18.0
alignment = "top" # top, center, bottom
antialiasing = true

[profiles.default.keybindings]
copy = "Ctrl+Shift+C"
paste = "Ctrl+Shift+V"
split_horizontal = "Ctrl+Shift+O"
split_vertical = "Ctrl+Shift+E"
focus_next_pane = "Ctrl+Alt+N"
close_pane = "Ctrl+Shift+W"

[profiles.default.behavior]
mouse_reporting = true
wheel_scrollback = true
select_on_drag = true
copy_on_select = false
bracketed_paste = true
```

To define a theme, add a table such as `[themes.my-night]` with `foreground`,
`background`, `cursor`, `selection`, `selection_text`, and a 16-entry `palette`.
An optional `palette_256` must contain exactly 256 `#RRGGBB` entries. Then set
`theme = "my-night"` in a profile. Use
`[profiles.development.background]` and the other profile subsections to keep
settings independent.

Invalid TOML updates are reported and ignored while the last valid settings
remain active. Invalid individual values fall back to safe defaults.

## Cursor behavior

The default `style = "terminal"` follows the shape requested by applications;
explicit styles override it. `blink = false` keeps the cursor steady.
Unfocused windows and panes show a hollow block (or hide it with
`hide_when_unfocused`). Blinking is deadline driven; the event loop sleeps
between transitions instead of polling.

## Images, transparency and fonts

Backgrounds: PNG, JPEG and WebP (up to 64 MiB / 16 megapixels) with cover,
contain, stretch, center and tile fitting, opacity and intensity.

The **Theme** section of the preferences (`Ctrl+,`, first section) has two
parts:

- *Themes*: every theme with its colours; `●` marks the one in use. Choosing
  one (Enter or a click) shows it at once on the terminal and in the preview.
- *Custom background*: turn the image on or off (the path is kept), choose
  it with the desktop's file chooser (zenity, qarma, yad or kdialog; the path
  can also be typed), remove it, opacity and brightness sliders (drag or ←/→),
  fit and *Keep text readable*. The preview shows the image as the terminal
  will, with sample text, a selection and the cursor.

Changes show immediately while the window is open; `Ctrl+S` saves them and
`Esc` (twice) puts back what was saved. Theme and image are independent:
changing the theme keeps the image and turning the image off keeps the theme.

The image is drawn behind the terminal: text, cursor, selection and the
interface stay fully opaque on top of it, and opacity only changes the image.
With *Keep text readable* (on by default) every pixel of the image that would
leave less than 4.5:1 contrast (WCAG AA) with the theme's text colour, or less
than the theme itself has, is moved towards the theme's background colour
just enough to reach it. This works the same for light and dark themes; with
a low-contrast light theme the image ends up very faint. While the window is
being resized the image is composed at half resolution and redrawn at full
quality once the resize stops (`rocky debug render-bench --background
IMAGE` measures both).

Window transparency is **not** supported, on purpose: softbuffer 0.4.8, which
presents Rocky's frames, creates Wayland buffers as `XRGB8888` (alpha ignored)
and accepts only X11 visuals without an alpha channel. A transparent window
would need a different presentation path (an ARGB Wayland buffer or a 32-bit
X11 visual), so Rocky does not offer an option that could not work.

`font` accepts a family name (`"JetBrains Mono"`) or a file path. Bold and
italic faces are looked up in the same family unless `bold_font`,
`italic_font` or `bold_italic_font` are set. `fallback_fonts` lists extra
fonts tried in order; with `automatic_fallback` Rocky asks fontconfig for a
font covering any missing character on a background thread and redraws when it
is loaded, so rendering never blocks.

Colour emoji: fonts made of PNG bitmaps (CBDT/sbix, e.g. `noto-fonts-emoji`)
are decoded and scaled to the character's cells. Characters that are emoji by
default (double-width emoji and symbols) prefer a colour font even when
fontconfig ranks an outline font first.

Emoji sequences (ZWJ sequences such as 👩‍💻, skin tones, flags including
subdivision flags, keycaps, `❤️` with VS16) are shaped with the colour font's
substitution tables and drawn as one glyph at the start of the cells the
sequence occupies. The cell widths do not change: they are what programs
computed with `wcwidth` (a ZWJ sequence of two emoji keeps its four cells, the
cells after the glyph stay empty), so cursor positions and TUI layouts stay
correct. Sequences a font has no glyph for are drawn as their parts.
Variation selectors, ZWJ and tags are never drawn as visible marks. Not
supported: vector colour fonts (COLR/CPAL), see
[docs/typography.md](docs/typography.md). In grapheme cluster mode (below)
a whole sequence sits in one two-cell character instead.

**Grapheme cluster mode (DEC mode 2027, 0.4.4).** By default every code point
keeps its own width, as `wcwidth`, readline and the shell count. Programs
that segment text into grapheme clusters ask for mode 2027 (`CSI ? 2027 $ p`)
and enable it (`CSI ? 2027 h`); Neovim 0.11+ does so. While it is set, a
cluster (UAX #29 extended grapheme cluster, including Indic conjuncts) is one
character: the code points that continue it are attached to its first cell,
and it is as wide as its first code point, two cells with a spacing vowel
sign (`कि`) or VS16 after an emoji (`❤️`), and two cells for emoji from
U+1F000 (flags, skin-toned and ZWJ sequences): the rules Neovim uses, checked
against Neovim 0.13's own output. The mode is answered by DECRQM, reset by
RIS and kept per pane; the VT engine itself is unchanged (Rocky's parser
handler attaches the code points, see `src/terminal/graphemes.rs`).

Ligatures (`[typography] ligatures = true`, off by default; also in the
preferences window): runs of text are shaped with rustybuzz using the face's
`liga`/`calt` features and every glyph is placed on the cell of its
character, so fonts such as JetBrains Mono or Fira Code show `→ ≠ ≤ ⇒` without
moving any column. Runs stop at spaces, style changes, wide characters,
procedural box drawing and the cursor cell, so the cursor never sits inside a
ligature (also during blinking). A glyph spanning several cells is drawn in
the colour of each cell it covers (selection, cursor and colour changes show
inside it).

Complex scripts (0.4.3, always on): runs of Devanagari, Bengali, Gurmukhi,
Gujarati, Oriya, Tamil, Telugu, Kannada, Malayalam, Sinhala, Tibetan, Myanmar
and Khmer are shaped with rustybuzz using the font that covers them, so
conjuncts (`क्ष`), vowel signs drawn before their consonant (`कि`) and
positioned marks come out right. Each cluster is centred in the cells its
characters occupy; cell widths do not change. Neovim counts a conjunct
(`स्ते`) as one cell where `wcwidth` counts two; since 0.4.4 it gets the
widths it expects through mode 2027 (above), so Devanagari no longer loses
vowel signs or shifts the rest of the line in nvim. Vim does not use mode
2027 and counts like `wcwidth`, which is what Rocky does without it. See
[docs/typography.md](docs/typography.md).

**Bidirectional text (0.4.4, `[typography] bidi = true` by default).** On
the primary screen a row containing Hebrew, Arabic or other right-to-left
text is drawn in visual order with the Unicode Bidirectional Algorithm (UAX
#9, implicit levels, left-to-right paragraphs, as VTE's implicit mode):
right-to-left runs read right to left, numbers and Latin words inside them
keep their order, brackets in right-to-left runs are mirrored, and Arabic
runs are shaped into joined forms (lam-alef ligatures over their two cells)
with the font that covers them. Only the drawing changes: the grid,
programs' cursor movement, erasing, selections, copying and mouse reports
stay in logical columns. The cursor is drawn on the visual position of its
cell and a click is mapped back to the logical cell under the pointer, so
selecting a word selects that word. The alternate screen (nvim, tmux, less
and every full-screen program, which lay out their own text) and rows with
Kitty image placeholders are never reordered. Limits: the paragraph
direction is always left to right (a line that starts with Hebrew still
starts at the left margin), explicit bidi controls inside a line are honoured
but there is no per-application control sequence for bidi modes, and a
Hebrew or Arabic line being edited in the shell shows the cursor moving in
visual order while readline moves it logically, as in other implicit-bidi
terminals.

Input methods (IBus, Fcitx5 and others through winit): the text being
composed is drawn over the cursor, highlighted and underlined, with a bar at
the composition cursor and shifted left near the right edge; keys are not
sent to the program while composing. The cursor cell is reported to the input
method for its candidate window, and reported again whenever text input is
re-enabled (0.4.3: before, focusing the window again left the compositor
without a cursor area). On Wayland this was verified through the real
protocol path (zwp_input_method_v2 → compositor → text-input-v3 → Rocky),
first with a minimal test input method (0.4.3) and in 0.4.4 with Fcitx5
5.1.25 itself (isolated, in a nested Hyprland): its candidate window opens
at Rocky's cursor cell and its commits reach the program. IBus was not
tested.

## Performance

Rendering is single-threaded on the CPU, into a persistent back buffer. Each
frame Rocky hashes every visible row (characters, colours, attributes,
selection, links, cursor) and redraws only rows whose hash changed; window
chrome (tabs, dividers, overlays), resizes, theme or font changes and newly
loaded fallback fonts redraw everything. Only the damaged rectangles are
copied to the window buffer when it still holds the previous frame (buffer
age 1) and they are presented with `present_with_damage`. Glyphs are clipped
to their own row, so a partial frame is pixel-identical to a full one; a test
and the benchmark check this. `ROCKY_DEBUG_DAMAGE=1` logs the damage per frame.

`rocky debug render-bench` (1920x1080, 213x63 cells filled with coloured,
styled, CJK and box-drawing text; times include the snapshot, drawing and
copying the frame, but not the compositor) on the development machine:

| Scenario | Full redraw (0.4.4 / 0.4.3) | Partial redraw (0.4.4 / 0.4.3) | Area redrawn |
|---|---|---|---|
| Typing, one character per frame | 2.96 / 2.96 ms | 0.51 / 0.48 ms | 1.6 % |
| Cursor blink | 2.98 / 2.87 ms | 0.50 / 0.48 ms | 1.6 % |
| Output scrolling one line per frame | 3.00 / 2.85 ms | 3.15 / 3.10 ms | 100 % |

Medians of three interleaved rounds of 300 frames, 0.4.4 against the 0.4.3
package binary, both built with the package's flags (`-C target-cpu=native`
from makepkg; a plain `cargo build --release` is a few percent slower, so
compare like with like). 0.4.4 is 0–7 % slower per frame: about 0.02 ms of it
is the bidi check (one pass over the screen looking for right-to-left
characters; rows without them are not touched). With JetBrains Mono and
`--ligatures` (`rocky debug render-bench --font FILE --ligatures`; this adds a
line of ligatures, emoji sequences, Devanagari, Hebrew and Arabic) partial
frames stay identical to full ones. Parsing throughput (2,000,000 coloured
lines) is unchanged within 1–2 % CPU time.

When most of a pane changes (scrolling output), Rocky redraws the pane whole;
row hashing then costs a few percent more than a plain full redraw. Frames are only
drawn when something changed and are paced by `behavior.max_fps`. A GPU
renderer was evaluated and not adopted for now: these numbers leave ample
headroom at 120 Hz, and wgpu would add a large dependency tree.

## Live reload

Rocky checks the configuration once per second. Valid changes to theme, fonts,
cursor, background, keybindings and behavior apply immediately to all panes;
shell, arguments, directory and `TERM` apply to new panes. Invalid TOML is
reported and the running configuration stays active.

## Keyboard and mouse

Defaults (all configurable in the preferences window or under
`[profiles.NAME.keybindings]`; use `"None"` to disable, commas for
alternatives):

| Action | Default |
|---|---|
| Copy / paste / paste selection | `Ctrl+Shift+C` / `Ctrl+Shift+V` / `Shift+Insert` |
| New tab / close tab | `Ctrl+Shift+T` / `Ctrl+Shift+Q` |
| Next / previous tab | `Ctrl+Tab`, `Ctrl+PageDown` / `Ctrl+Shift+Tab`, `Ctrl+PageUp` |
| Move tab left / right | `Ctrl+Shift+PageUp` / `Ctrl+Shift+PageDown` |
| Select tab 1-8 / last | `Ctrl+1`..`Ctrl+8` / `Ctrl+9` |
| Split top/bottom / left/right | `Ctrl+Shift+O` / `Ctrl+Shift+E` |
| Focus next / previous pane | `Ctrl+Alt+N` / `Ctrl+Alt+P` |
| Focus pane by direction | `Ctrl+Alt+Arrow` |
| Close pane / zoom pane | `Ctrl+Shift+W` / `Ctrl+Shift+Z` |
| Scroll page / line / top / bottom | `Shift+PageUp/Down` / `Ctrl+Shift+Up/Down` / `Shift+Home` / `Shift+End` |
| Clear scrollback / select all / search | `Ctrl+Shift+K` / `Ctrl+Shift+A` / `Ctrl+Shift+F` |
| Font size + / - / reset | `Ctrl+Shift+Plus` / `Ctrl+Shift+Minus` / `Ctrl+Shift+Backspace` |
| Preferences / new window / fullscreen | `Ctrl+,` / `Ctrl+Shift+N` / `F11` |
| Command palette / rename tab | `Ctrl+Shift+P` / `Ctrl+Shift+R` |
| Previous / next prompt (shell integration) | `Alt+Shift+Up` / `Alt+Shift+Down` |
| Copy the last command's output | `Ctrl+Shift+G` |

Mouse: drag selects (double click: word, triple: line, Alt: block, Shift:
extend or bypass application mouse mode); middle click pastes PRIMARY;
Ctrl+click opens links; the wheel scrolls history or is sent to applications
that request it. Clipboard access uses `wl-copy`/`wl-paste` on Wayland and
`arboard` on X11, always off the UI thread.

Right click opens a context menu (copy, paste, open or copy the link under
the pointer, splits, tabs, search, palette, preferences); over a tab it
offers rename, move, close and close others. Programs that use the mouse
still get the right click: hold Shift to open the menu over them.
`behavior.right_click = "paste"` pastes instead, `"none"` does nothing.

## Shell integration

Shells that mark their prompts with OSC 133 (`A` prompt, `B` command line,
`C` output, `D;status` finished) let Rocky know where each command and its
output are:

- `Alt+Shift+Up` / `Alt+Shift+Down` scroll so the previous / next prompt
  is at the top of the pane (on the primary screen; full-screen programs
  keep those keys).
- `Ctrl+Shift+G` selects the output of the last finished command and copies
  it to the clipboard.
- When a command that ran for at least `behavior.notify_command_seconds`
  (default 10, 0 = never) finishes while its pane is hidden or the window is
  unfocused, Rocky shows a desktop notification with the command, its exit
  status and duration, marks the tab with a dot and sets the window's
  urgency hint.

Setup per shell:

- **zsh**: nothing to do. With `behavior.shell_integration = true`
  (default) Rocky starts zsh with `ZDOTDIR` pointing to a small loader in
  `$XDG_RUNTIME_DIR/rocky/shell-integration/zsh`, which restores your own
  `ZDOTDIR`, sources your `.zshenv` and adds two hooks (`precmd`,
  `preexec`); your files are never modified. Prompt themes that rebuild
  `PS1` (powerlevel10k, starship) keep working.
- **fish 4 and newer**: built in, fish sends the marks itself.
- **bash** (and fish 3): add to `~/.bashrc`
  `[[ "$TERM_PROGRAM" == rocky ]] && eval "$(rocky shell-integration bash)"`
  (the package also installs the scripts in
  `/usr/share/rocky/shell-integration/`).

The marks live in the grid, like Kitty image anchors: the first character
printed after a mark carries a private hyperlink that is never drawn or
opened. They scroll into the history with the text, follow reflow, survive
the shell redrawing its prompt or command line (syntax highlighting,
transient prompts) and disappear when the text is erased. Inside ssh the
remote shell needs the script too.

Programs can also ask for a desktop notification with `OSC 9 ; text ST` or
`OSC 777 ; notify ; title ; body ST` (at most one per second per pane;
`behavior.desktop_notifications = false` turns them off). Notifications use
`notify-send` (libnotify); without it only the tab dot and urgency hint
remain.

## Sessions

With `behavior.restore_session = true` (off by default; Preferences > Tabs &
Panes), Rocky writes its tabs, splits and proportions, each pane's working
directory, tab names and the focused tab and pane to
`$XDG_STATE_HOME/rocky/session.toml` (`~/.local/state/rocky/`, mode 0600)
every 30 seconds when something changed and when the window closes, and
reopens them when it starts while no other Rocky window is open (new windows
start empty). Each pane gets a new shell in its directory: programs are not
started again. Closing the last tab instead of the window forgets the
session. Tabs without a name of their own show the foreground program and the
directory (`nvim — ~/src`) until the program sets a title.

## Kitty Graphics Protocol and terminal-browser

Implemented: transmit (`a=t`), transmit and display (`a=T`), place (`a=p`),
delete (`a=d` with every target: a, i, n, c, p, q, x, y, z, r, f, and
uppercase variants that free data), query (`a=q`, including `e=T` feature
detection), **animation** and **relative placements** (below). Formats `f=24`, `f=32`, `f=100` (PNG; JPEG
and WebP are also decoded). Media: direct (`t=d`, chunked with `m=1`), file
(`t=f`), temporary file (`t=t`, deleted only if it is in a temp directory and
its name contains `tty-graphics-protocol`) and POSIX shared memory (`t=s`,
unlinked after reading). zlib compression (`o=z`), image ids and numbers
(`i`, `I`), placement ids (`p`), crop (`x,y,w,h`), cell offsets (`X,Y`),
scaling to `c` columns / `r` rows, z-index above or below text, `C=1`, quiet
modes and protocol responses. On the primary screen images are anchored to a
cell, so they scroll with the text into the scrollback and disappear when the
text is erased; alternate-screen images are dropped on exit. Limits: 128 MiB of
resident images (oldest unplaced images are evicted), 64 MiB per transfer,
16 megapixels per image.

**Unicode placeholders (`U=1`)**, as specified by kitty: `a=p,U=1` and
`a=T,U=1` create virtual placements (with `c`/`r` in cells), and the image is
drawn wherever the program prints U+10EEEE cells. The image id comes from the
foreground colour (256-colour index or 24-bit RGB) plus the optional third
diacritic as its most significant byte, the placement id from the underline
colour; row, column and MSB diacritics use kitty's 297-entry table and are
inferred from the cell to the left when omitted. The image keeps its aspect
ratio and is centred in the placement's cells. Because the placeholders are
text, they scroll, enter the scrollback, survive resizes and reflow, and work
in any pane or tab independently; deleting with `d=i/I`, `d=n/N` or `d=r/R`
removes virtual placements too, and images referenced by them are not evicted.
`a=q` with `U=1` reports `U=1` support. Verified with `kitten icat
--unicode-placeholder` (image shown, scrolled with the text) and unit tests.

**Animation.** Images have frames (frame 1 is the root frame).
`a=f` loads frame data: with `r` it edits frame `r`, without it it appends a
frame that starts as a copy of frame `c` or is filled with the RGBA colour `Y`;
`x`,`y` position the data, `X=1` replaces instead of blending, and `z` sets the
frame's gap in milliseconds (negative: gapless; default 40 ms). `a=c` composes
the `w`x`h` rectangle at `X,Y` of frame `r` onto frame `c` at `x,y` (`C=1`
replaces; 0.4.2 read these two positions the other way round);
overlapping rectangles in one frame and out-of-bounds rectangles are
`EINVAL`. `a=a` controls playback: `s=1` stop, `s=2` run and wait on the last
frame for more frames (loading), `s=3` run and loop; `c` shows a frame, `r`
with `z` changes a gap, `v=1` loops forever and `v=n` loops n-1 times.
`a=d,d=f` deletes frame `r` (the last remaining frame is kept; `d=F` then
deletes the image). Animations start stopped. Rocky advances them from its
event loop with deadlines (no polling) only while their pane is visible; a
frame change redraws only that pane. Frames count towards the 128 MiB image
memory limit (at most 4096 frames per image). Verified with `kitten icat` on
an animated GIF, both directly and with `--unicode-placeholder`.

**Relative placements.** `P` (parent image id) and `Q` (parent placement id)
with `H`/`V` (offset in cells, may be negative) place an image relative to
another placement; it follows the parent wherever it goes (scrolling,
scrollback), never moves the cursor, and is deleted with its parent. Errors:
`ENOPARENT` (no such parent), `ECYCLE` (a placement cannot be its own
ancestor), `ETOODEEP` (chains longer than 8), `EINVAL` (missing `P`/`Q`).

A relative placement can also hang from a virtual (`U=1`) placement (0.4.3).
Its parent's position is the top-left corner of the placeholder images: the
minimum row and the minimum column over all of them, as the specification
defines it. Every placeholder cell encodes its own image row and column, so
one visible cell is enough; since 0.4.4 Rocky also looks up to a screen above
the view for parents scrolled out of it, so a child still on screen stays
drawn, and it is drawn again when the placeholders come back into view.
Position-based deletes (`d=c/p/q/x/y/z`) reach those children too (0.4.4;
before, they could not). A virtual placement cannot itself be relative
(`EINVAL`). When a cascade deletes the last placement of an image, the image
is deleted too, as the specification requires.

As in kitty (checked against its source in 0.4.4): new data for an existing
image id deletes all its placements, virtual ones included, and so the
placements hanging from them; `a=p` with an existing image and placement id
moves that placement (no second copy); a placement with both `c` and `r`
fills exactly that area (only a missing dimension follows the aspect ratio;
yazi tiles previews cell by cell and relies on it), while Unicode
placeholders keep their aspect ratio; and Rocky no longer answers commands
kitty does not answer (`a=d`, a successful `a=a`, unknown actions), which
inside tmux reached the shell as typed text. `CSI 16 t` reports the cell
size in pixels (0.4.4).

terminal-browser was run inside Rocky (Xvfb, isolated profile): it detects
shared-memory support and draws pages with `a=T,f=32,t=s,...,C=1`. Use
`rocky browser URL` for the current pane or `rocky browser URL --split right
--size 0.5` to have Rocky open it in a new pane. terminal-browser's own
`--split` option does not know Rocky (its terminal adapters are built in), so
Rocky performs the split itself.

## Compatibility testing

Checked in Rocky 0.4.1, 0.4.2, 0.4.3 and 0.4.4 under Xvfb (X11) with an
isolated configuration (results of scripted runs and screenshots):

| Program | Result |
|---|---|
| `kitten icat` (direct and `--unicode-placeholder`) | image displayed; placeholder image scrolls with text. Required fixing the DA1 reply (see below) and accepting unpadded base64. |
| `kitten icat` on an animated GIF (0.4.2) | frames load with `a=f`/`a=a` (`s=2` while loading, then `s=3`) and change every 500 ms, directly and with `U=1` placeholders |
| emoji sequences (0.4.2) | ZWJ, skin tones, flags, subdivision flags, keycaps and VS16 drawn as single colour glyphs; VS15 keeps the text form |
| JetBrains Mono with `ligatures = true` (0.4.2) | ligatures in the shell and nvim, not under the cursor; nvim mouse, selection, btop, tabs and splits unchanged |
| `kitten show-key -m kitty` | press/release events with modifiers via the Kitty keyboard protocol |
| terminal-browser | page rendered over shared memory (25 `a=T` frames), with damage tracking active |
| nvim, vim (`mouse=a`) | mouse click moves the cursor to the clicked cell; visual block mode |
| btop, ncdu, nano, less | full-screen UI, truecolor, search |
| Python query script | DA1, DA2, DSR, OSC 10/11/4 colour queries, Kitty keyboard flags push/pop/query, DSR 5, DECRQM 2026/2004/1004/25, XTWINOPS 14t/18t, Kitty graphics and `U=1` queries, XTVERSION and XTGETTCAP all answered (0.4.2) |
| `kitten query-terminal` | exits normally with no output: it only asks kitty's private `kitty-query-*` names through XTGETTCAP; Rocky answers each as unknown, as XTGETTCAP requires (before 0.4.2 Rocky ignored XTGETTCAP) |
| SGR mouse | press/release/right/wheel reported at the right cells |
| Devanagari in the shell and nvim (0.4.3) | conjuncts and reordered vowel signs drawn on the cells of their characters; nvim lost spacing vowel signs until 0.4.4 |
| Devanagari, emoji sequences and flags in nvim 0.13 (0.4.4) | nvim enables mode 2027; `नमस्ते हिन्दी`, `👍🏽`, `👨‍👩‍👧`, `🇪🇸` at the columns nvim expects, cursor and mouse on the right clusters; the shell keeps `wcwidth` widths |
| Hebrew and Arabic (0.4.4) | shell output drawn right to left with joined Arabic and lam-alef; numbers keep their order; double-click selects the word under the pointer; nvim (alternate screen) not reordered |
| closing a pane whose shell ignores SIGHUP (0.4.3) | the window stays responsive; before 0.4.3 Rocky froze (see "Process lifecycle") |
| 2,000,000 lines of coloured output (0.4.3) | about 600 MB in under 15 s; RSS 51 → 80 MB (10,000-line scrollback full), threads and descriptors constant, idle CPU afterwards ~0 |
| 30 tabs/splits opened and closed in three rounds (0.4.3, again in 0.4.4) | threads, descriptors and child processes back to the initial count each round; RSS stable at ~55 MB |

**Applications (0.4.4).** Official Arch packages were downloaded, their
checksums verified against the repository databases and extracted into a
scratch directory (nothing installed); each ran with its own HOME and
configuration:

| Program | Result |
|---|---|
| tmux 3.8a | vertical and horizontal splits, mouse focus, copy mode with scrollback, resize of the Rocky window, truecolor and attributes; `kitten icat` (direct and an animated GIF with `--unicode-placeholder`) through `allow-passthrough on`. Found and fixed: OK replies to animation commands reached the shell as text |
| htop 3.5.3 | F6 sort menu, mouse click, resize |
| mc 4.8.33 | panels, F9 menu, F3 viewer, mouse, resize |
| ranger 1.9.4 | navigation and preview |
| yazi 26.9.1 | image preview through the Kitty protocol (cell-tiled placements). Found and fixed: images with `c` and `r` were letterboxed, leaving gaps between tiles |
| chafa 1.18.3 | automatic detection picks Kitty graphics; `-f kitty` and `-f symbols` |
| viu 1.6.1 | image through the Kitty protocol |
| nvim 0.13, vim 9 | splits, mouse, help, resize; Unicode file (see above) |
| btop | full UI; too-small message when shrunk below its minimum |
| weston 15 (headless, pixman) | Rocky runs as a native Wayland client under a second compositor; at output scale 2 the buffer is 2000x1200 with text at physical resolution (weston headless has no input devices) |
| Fcitx5 5.1.25 (Unicode input) | real input method in a nested Hyprland: candidate window at the cursor cell, commit delivered |

Not tested: timg (only in the AUR, not built), IBus, Fcitx5 with a
dictionary-based engine (anthy needs `/etc/anthy-conf`, which an extracted
package cannot provide without touching the system), GNOME and KDE Plasma
(not available here), a physical HiDPI monitor.

**Native Wayland (0.4.3).** Rocky ran as a native Wayland client (Xwayland
disabled) in a nested Hyprland 0.57.2 with an isolated configuration, on a
virtual 1280x800 output:

| Check | Result |
|---|---|
| HiDPI scale 2, 1.6, 1.25, 1 | text rendered at physical resolution (crisp, no compositor scaling); a 600x400 logical window gave 70x22, 68x21, 67x21 and 66x21 cells; the PTY reports the matching pixel size |
| Window resizing (900x300, 420x640, 1000x700 at scale 1.25) | cells and pixel size update every time and match the physical size |
| Keyboard (compositor-generated key events) | `a`, `B`, Ctrl+C, Alt+X, Up, F5, Enter, Escape, Ctrl+Left, Tab and Shift+Tab produce the expected bytes |
| Clipboard | text from `wl-copy` pasted with Ctrl+Shift+V as bracketed paste (UTF-8 intact); OSC 52 from a program reaches `wl-paste` |
| IME (minimal zwp_input_method_v2 client) | preedit `にほん` drawn highlighted at the cursor, commit `日本` delivered to the program; the candidate popup is placed at the cursor cell (after the fix above) |

**tmux.** tmux does not track directly placed Kitty images; with
`set -g allow-passthrough on` the commands reach Rocky unwrapped. Unicode
placeholders (kitten's `--unicode-placeholder`, used automatically by some
programs) are text that tmux scrolls and moves between panes, so they follow
tmux's layout; directly placed images do not follow tmux's own scrolling or
pane switches, which is a limit of tmux, not of the protocol. Tested with
tmux 3.8a in 0.4.4 (table above).

Rocky answers XTVERSION (`CSI > q`) with `DCS > | Rocky(VERSION) ST` and
XTGETTCAP (`DCS + q`) for `TN`/`name` (the session's `TERM`) and `Co`/`colors`
(256); every other name, including kitty's private ones, gets the "unknown"
reply rather than a guessed value, and programs fall back to terminfo.

Rocky answers Primary Device Attributes with `CSI ? 62 ; 22 c` (VT220 class
with ANSI colour). alacritty_terminal's own reply (`CSI ? 6 c`) is not
recognised by kitten, which then timed out waiting for the terminal.

## Process lifecycle

Each pane owns a PTY and its child process. Closing a pane, a tab or the
window hangs up the terminal: Rocky closes its side of the PTY, which makes
the kernel send SIGHUP to the session and fail its reads, and reaps the child.
A shell that ignores SIGHUP (`trap '' HUP`) still exits, because its terminal
is gone. A process that neither exits nor reads within 250 ms is left
running, is never killed, and is reaped by a background thread when it ends;
the window does not wait for it. (Before 0.4.3, Rocky waited for such a child
with the terminal still open, which froze the whole window.)

## Dependencies

Build dependencies: Rust/Cargo, a C toolchain, and the Wayland/X11 development
libraries used by `winit` and `softbuffer`. Runtime: a monospaced font (the
package depends on `ttf-dejavu`) and `fontconfig` (`fc-match`) for font names
and fallback. Optional: `wl-clipboard` (Wayland clipboard), `xdg-utils`
(opening links), `noto-fonts-emoji` (colour emoji), `noto-fonts-cjk`,
`terminal-browser`.

0.4.1 declares `ttf-parser` and `unicode-width` directly. Both were already
compiled into Rocky as dependencies of fontdue and alacritty_terminal (same
versions, no new crates in `Cargo.lock`); Rocky now uses them to read colour
emoji bitmaps and to measure character widths exactly like the VT engine.

0.4.4 declares `unicode-segmentation` 1.13.3 (grapheme boundaries for mode
2027) and `unicode-bidi-mirroring` 0.4.0 (mirrored brackets), both already in
the tree through winit and rustybuzz, and adds `unicode-bidi` 0.3.18, the
Unicode Bidirectional Algorithm used by Servo and Firefox, with no
dependencies of its own: implementing UAX #9's tables and rules by hand would
be error-prone.

0.4.2 adds `rustybuzz` 0.20.1 (HarfBuzz's shaping algorithm in pure Rust,
built on the same `ttf-parser` 0.25). Emoji sequences are ligatures in the
colour font's GSUB tables, so drawing them as one glyph needs a shaper; the
same shaper provides the optional ligatures. It brings four small pure-Rust
Unicode data crates (`unicode-script`, `unicode-ccc`,
`unicode-bidi-mirroring`, `unicode-properties`) and no C code.

Source layout: `src/app` (window, input, actions, rendering, remote-control
handler), `src/terminal` (PTY loop, sessions, tabs, pane tree, snapshots),
`src/renderer` (text, fonts, box drawing, pane drawing, damage tracking,
Kitty graphics, emoji sequences and ligature runs), `src/terminal/placeholder.rs`
(Kitty `U=1` decoding), `src/terminal/queries.rs` (XTVERSION, XTGETTCAP),
`src/terminal/graphemes.rs` (mode 2027), `src/terminal/bidi.rs`
(bidirectional display),
`src/input` (keyboard/mouse encoding, shortcut parsing), `src/ui`
(preferences), `src/config` (TOML, themes, profiles, CLI), `src/remote.rs`
(control socket and `rocky ctl`), `src/debug.rs` (benchmarks).

## Build and run

```sh
cargo build --release --locked
./target/release/rocky
```

Run automated checks:

```sh
cargo fmt --all -- --check
cargo check --locked
cargo test --locked
cargo build --release --locked
```

`cargo run --locked --example clipboard_test` performs a clipboard round-trip
and restores the previous text when readable.

Graphical smoke tests were run under Xvfb with `xdotool` and screenshots
(isolated `XDG_CONFIG_HOME`): typing into bash and fish, TERM/COLORTERM,
attributes and colors, box drawing and CJK, splits (keyboard and `rocky ctl`),
tabs, preferences window, nvim, window resize with matching `stty size`,
Kitty PNG from a file, double-click selection with copy/paste and
middle-click PRIMARY paste on X11, Ctrl+C interrupting `sleep` (status 130),
terminal-browser in a split pane, and SIGTERM shutdown without leftover
processes or socket. Not verified automatically: native Wayland sessions
(Wayland clipboard, IME, fractional scaling), tmux and htop (not installed on
the test machine), and HiDPI.

Manual checklist for a native Wayland session: copy/paste with other apps
(CLIPBOARD and PRIMARY), IME input (e.g. fcitx5), fractional scaling and
moving the window between monitors, `htop`/`btop`/`tmux` with mouse, Kitty
images in `yazi` or `kitten icat`, and closing the window with running jobs
(the confirmation dialog appears; nothing is left running afterwards).

## Arch Linux / CachyOS package

Build a package from the current source:

```sh
./packaging/build-arch-package.sh
sudo pacman -U dist/rocky-0.4.4-1-x86_64.pkg.tar.zst
```

The package installs `/usr/bin/rocky`, its desktop entry and icon. It does not
install or replace any file under a user's home directory. Remove it with:

```sh
sudo pacman -Rns rocky
```

To update, rebuild from the updated source and install the new package with
`pacman -U`. The package script builds from locked Cargo dependencies.
