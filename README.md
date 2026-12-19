# Rocky

### A modern, native terminal application for Linux, built with Rust.

Rocky is a native Linux terminal application designed to deliver a powerful, customizable, and reliable command-line experience. Built with Rust, it runs real shells, commands, processes, and Linux applications through PTY, combining advanced terminal functionality with a modern interface and extensive customization options.

Rocky aims to become a fully featured everyday terminal for Linux users, bringing together performance, productivity, flexibility, and compatibility with the tools and workflows that make up the Linux ecosystem.

---

## ✨ Features

### 🖥️ Native Terminal Experience
- Runs real Linux shells, commands, processes, and applications through PTY.
- UTF-8 and Unicode text support.
- 16-color, 256-color, and True Color support.
- Configurable terminal environment and shell integration.
- Support for modern terminal communication protocols.
- Terminal queries and compatibility responses.

### 🗂️ Tabs and Split Panes
- Multiple independent terminal sessions.
- Horizontal and vertical split panes.
- Nested split layouts.
- Independent shell processes for each pane.
- Navigate between panes using keyboard shortcuts.
- Resize and manage split layouts.
- Reorder, rename, and manage tabs.
- Zoom individual panes.
- Restore tabs, pane layouts, working directories, and session focus.

### 🎨 Themes and Customization
- Multiple built-in color themes.
- Custom user-defined themes.
- Live theme previews.
- Custom background images.
- Image opacity and brightness controls.
- Background image scaling modes: cover, contain, and stretch.
- Optional text readability protection.
- Configurable fonts and typography.
- Customizable keyboard shortcuts.
- Persistent preferences.

Rocky allows users to choose between a traditional theme-based appearance or a personalized terminal background image, while keeping these settings independent.

### 🐚 Shell Integration
- Integration with Zsh, Fish, and Bash.
- Command lifecycle tracking through OSC 133.
- Command exit-code tracking.
- Navigate between command prompts.
- Select and copy the output of the last command.
- Detect long-running commands.
- Desktop notifications when commands finish in inactive tabs.
- Automatic shell integration where supported.

### ⚡ Productivity and Command Management
- Fuzzy-search command palette.
- Keyboard-driven application actions.
- Context menus for terminal content and tabs.
- Rename tabs and identify running applications.
- Search through terminal history.
- Configurable keyboard shortcuts.
- Command and session management.

### 🖼️ Graphics and Image Support
- Kitty Graphics Protocol support.
- PNG, RGB, and RGBA image data.
- Image placements, cropping, scaling, and deletion.
- Animated image support.
- Relative image placements.
- Unicode placeholder support.
- Image rendering inside compatible terminal applications.
- Support for tools such as `kitten icat`, `yazi`, `chafa`, and `viu`.

### 🔤 Advanced Text Rendering
- Unicode and grapheme cluster handling.
- Emoji, skin tones, flags, and ZWJ sequences.
- Complex text shaping for several Indic scripts.
- Bidirectional text rendering for Arabic and Hebrew.
- Arabic character joining and ligatures.
- Optional font ligatures.
- DEC 2027 grapheme cluster support.
- Font fallback and bold/italic font handling.

### 🖱️ Input and Interaction
- Keyboard and mouse input.
- Mouse reporting for terminal applications.
- Text selection and clipboard integration.
- Word, line, and block selection.
- Link detection and Ctrl-click interaction.
- IME preedit support.
- Kitty keyboard protocol support.
- Configurable keyboard shortcuts.

### 🔌 Remote Control
- Control Rocky through its local control interface.
- Create tabs and split panes.
- Change pane focus.
- Send text to terminal sessions.
- List and manage terminal sessions.
- User-owned control socket with restricted permissions.

### ⚙️ Configuration and Diagnostics
- TOML-based configuration.
- Persistent user preferences.
- Theme and profile management.
- Command-line interface.
- `rocky doctor` for environment and configuration diagnostics.
- `rocky capabilities` for terminal capability information.
- Debugging and rendering benchmarks.

---

## 🛠️ Technology

Rocky is built using Rust and a collection of libraries and technologies focused on native Linux desktop applications and terminal functionality.

Core technologies include:

- **Rust** — Main programming language.
- **PTY** — Real shell and process execution.
- **winit** — Window and input handling.
- **softbuffer** — Window rendering.
- **fontdue** — Font rasterization.
- **alacritty_terminal** — Terminal emulation engine.
- **rustybuzz** — Advanced text shaping.
- **Unicode libraries** — Grapheme handling, bidirectional text, and text rendering.

---

## 📦 Installation

Rocky currently provides an Arch Linux package.

Download the latest `.pkg.tar.zst` package from the project's releases or build artifacts.

Install it using:

```bash
sudo pacman -U rocky-VERSION-x86_64.pkg.tar.zst
```

Replace `VERSION` with the actual package version.

> Package availability and installation instructions for other Linux distributions may be added as support expands.

---

## 🚀 Getting Started

Launch Rocky from your application menu or terminal:

```bash
rocky
```

Useful commands:

```bash
rocky --version
rocky --help
rocky doctor
rocky capabilities
```

Open the preferences window using:

```text
Ctrl + ,
```

Open the command palette using:

```text
Ctrl + Shift + P
```

---

## 🧩 Compatibility

Rocky is designed for Linux desktop environments and aims to support both Wayland and X11.

Development and testing have included:

- CachyOS / Arch Linux.
- Wayland environments.
- X11 and virtual display environments.
- Hyprland and Weston.
- Zsh, Bash, and Fish integration.
- Neovim, Vim, tmux, htop, btop, yazi, ranger, and other terminal applications.

Compatibility may vary depending on the desktop environment, shell, system configuration, and application.

---

## 🗺️ Development Roadmap

Rocky is actively evolving toward a complete everyday Linux terminal.

Current development priorities include:

- Improving terminal compatibility and standards support.
- Expanding Unicode, text shaping, and bidirectional text support.
- Improving shell integration and productivity workflows.
- Enhancing Wayland and X11 compatibility.
- Improving performance, stability, and resource management.
- Expanding support for Linux distributions and desktop environments.
- Refining the user interface and customization experience.

---

## 🤝 Contributing

Contributions, bug reports, ideas, and suggestions are welcome.

If you encounter an issue or have an idea for improving Rocky, feel free to open an issue or submit a pull request.

Please include relevant system information, reproduction steps, and logs whenever reporting a bug.

---

## 📄 License

Rocky is distributed under the **GNU General Public License v3.0 (GPL-3.0)**.

You are free to use, study, modify, and redistribute Rocky under the terms of this license.

See the [LICENSE](LICENSE) file for the complete license text.

---

## 🎯 Project Vision

Rocky is built around a simple idea: a terminal should be more than a place to execute commands.

It should be a fast, reliable, flexible, and comfortable environment where Linux users can work with their tools, manage their sessions, customize their workspace, and interact with their system without limitations.

**Rocky — Your terminal. Your workflow. Your Linux.**
