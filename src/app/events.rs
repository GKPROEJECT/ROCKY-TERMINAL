//! winit event handling.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use alacritty_terminal::{event::Event, event::WindowSize, vte::ansi::Rgb};
use softbuffer::{Context, Surface};
use winit::{
    application::ApplicationHandler,
    event::{Ime, WindowEvent},
    event_loop::{ActiveEventLoop, ControlFlow},
    window::{Window, WindowId},
};

use super::{App, PendingClose};
use crate::{
    clipboard::{self, ClipboardKind},
    config::RockyConfig,
    terminal::{panes::grid_dimensions, pty::RockyEvent, screen},
};

const BELL_DURATION: Duration = Duration::from_millis(150);

impl ApplicationHandler<RockyEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let attributes = Window::default_attributes()
            .with_title(self.config.window_title.clone())
            .with_inner_size(winit::dpi::LogicalSize::new(
                self.config.window_width,
                self.config.window_height,
            ))
            .with_min_inner_size(winit::dpi::LogicalSize::new(320, 200))
            .with_window_icon(Some(window_icon()));
        #[cfg(target_os = "linux")]
        let attributes = {
            use winit::platform::wayland::WindowAttributesExtWayland;
            WindowAttributesExtWayland::with_name(attributes, "rocky", "rocky")
        };
        let window = match event_loop.create_window(attributes) {
            Ok(window) => Arc::new(window),
            Err(error) => {
                eprintln!("Window creation failed: {error}");
                event_loop.exit();
                return;
            }
        };
        window.set_ime_allowed(true);
        let context = match Context::new(window.clone()) {
            Ok(context) => context,
            Err(error) => {
                eprintln!("Graphics context failed: {error}");
                event_loop.exit();
                return;
            }
        };
        let surface = match Surface::new(&context, window.clone()) {
            Ok(surface) => surface,
            Err(error) => {
                eprintln!("Graphics surface failed: {error}");
                event_loop.exit();
                return;
            }
        };
        self.window = Some(window);
        self._context = Some(context);
        self.surface = Some(surface);
        match self.load_text_renderer() {
            Ok(renderer) => self.renderer = Some(renderer),
            Err(error) => {
                eprintln!("No usable monospaced font was found: {error:#}");
                event_loop.exit();
                return;
            }
        }
        if !self.restore_session()
            && let Err(error) = self.create_tab()
        {
            eprintln!("Terminal initialization failed: {error:#}");
            event_loop.exit();
        }
    }

    fn user_event(&mut self, _event_loop: &ActiveEventLoop, event: RockyEvent) {
        match event {
            RockyEvent::Terminal { session_id, event } => self.terminal_event(session_id, event),
            RockyEvent::ClipboardText { session_id, result } => match result {
                Ok(text) => self.deliver_paste(session_id, &text),
                Err(error) => eprintln!("Clipboard paste failed: {error}"),
            },
            RockyEvent::Redraw => self.request_redraw(),
            RockyEvent::Quit => {
                eprintln!("Rocky: termination signal received; closing sessions.");
                self.exit_requested = true;
            }
            RockyEvent::ImageChosen(result) => {
                self.choosing_image = false;
                // Take the keyboard back from the closed dialog.
                if let Some(window) = &self.window {
                    window.focus_window();
                }
                if let super::Overlay::Preferences(preferences) = &mut self.overlay {
                    let outcome = preferences.image_chosen(result);
                    self.apply_preferences_outcome(outcome);
                }
            }
            RockyEvent::Shell { session_id, event } => self.shell_event(session_id, event),
            RockyEvent::Remote(pending) => {
                let response = self.handle_remote(pending.request);
                let _ = pending.reply.send(response);
            }
        }
    }

    fn window_event(&mut self, _event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => self.request_close(PendingClose::Window),
            WindowEvent::KeyboardInput { event, .. } => self.handle_key(&event),
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
                self.update_hovered_link();
            }
            WindowEvent::Ime(ime) => match ime {
                Ime::Preedit(text, cursor) => {
                    self.ime_preedit =
                        (!text.is_empty()).then_some(super::Preedit { text, cursor });
                    self.request_redraw();
                }
                Ime::Commit(text) => {
                    self.handle_ime_commit(&text);
                    self.request_redraw();
                }
                Ime::Enabled => {
                    self.ime_preedit = None;
                    // Enabling text input resets its state in the compositor
                    // (zwp_text_input_v3), and winit does not resend the
                    // cursor area: forget it so the next frame sends it.
                    self.render_state.resend_ime_area();
                    self.request_redraw();
                }
                Ime::Disabled => {
                    self.ime_preedit = None;
                    self.request_redraw();
                }
            },
            WindowEvent::CursorMoved { position, .. } => {
                self.handle_cursor_moved((position.x, position.y))
            }
            WindowEvent::CursorLeft { .. } => {
                if self.mouse.hovered_link.take().is_some() {
                    self.request_redraw();
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.handle_mouse_button(state, button)
            }
            WindowEvent::MouseWheel { delta, .. } => self.handle_wheel(delta),
            WindowEvent::Focused(focused) => {
                self.focused = focused;
                if focused
                    && let Some(tab_id) = self.tabs.active_id()
                    && let Some(tab) = self.tabs.get_mut(tab_id)
                {
                    tab.attention = false;
                }
                self.mouse.dragging_divider = None;
                self.send_focus_event(self.sessions.active_id(), focused);
                self.reset_cursor_blink();
                self.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                self.redraw_requested = false;
                self.last_frame = Instant::now();
                self.render();
            }
            WindowEvent::Resized(_) => self.layout(),
            WindowEvent::ScaleFactorChanged { .. } => self.reload_font(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if self.exit_requested {
            event_loop.exit();
            return;
        }
        let now = Instant::now();
        if now >= self.next_config_check {
            self.refresh_automatic_titles();
        }
        self.check_config_reload(now);
        if now >= self.next_session_save {
            self.save_session();
        }
        let blink_interval = Duration::from_millis(self.config.cursor.interval_ms);
        let should_blink = self.cursor_should_blink();
        if self.cursor_blink.update(now, blink_interval, should_blink) {
            self.request_redraw();
        }
        let mut deadline = self.next_config_check;
        if self.config.behavior.restore_session {
            deadline = deadline.min(self.next_session_save);
        }
        if should_blink && let Some(blink) = self.cursor_blink.deadline() {
            deadline = deadline.min(blink);
        }
        // Expire visual bells.
        let mut bell_active = false;
        for pane in self.visible_panes() {
            if let Some(session) = self.sessions.get_mut(pane.session_id)
                && let Some(until) = session.payload.bell_until
            {
                if until <= now {
                    session.payload.bell_until = None;
                    self.redraw_requested = true;
                } else {
                    bell_active = true;
                    deadline = deadline.min(until);
                }
            }
        }
        let _ = bell_active;
        // A background image scaled quickly during a resize is redone
        // properly once the resize stops.
        if let Some(at) = self.background_renderer.refine_deadline() {
            if at <= now {
                self.render_state.invalidate();
                self.redraw_requested = true;
            } else {
                deadline = deadline.min(at);
            }
        }
        if let Some(toast) = &self.toast {
            if toast.until <= now {
                self.toast = None;
                self.redraw_requested = true;
            } else {
                deadline = deadline.min(toast.until);
            }
        }
        // Kitty animations: advance visible ones and wake up for the next frame.
        let mut animated = false;
        for pane in self.visible_panes() {
            let Some(session) = self.sessions.get(pane.session_id) else {
                continue;
            };
            let mut graphics = session
                .payload
                .terminal
                .graphics
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (changed, due) = graphics.advance_animations(now);
            animated |= changed;
            if let Some(due) = due {
                deadline = deadline.min(due);
            }
        }
        if animated {
            self.redraw_requested = true;
        }
        if self.redraw_requested {
            let frame = Duration::from_secs(1) / self.config.behavior.max_fps.max(1);
            let next_frame = self.last_frame + frame;
            if now >= next_frame {
                if let Some(window) = &self.window {
                    window.request_redraw();
                }
            } else {
                deadline = deadline.min(next_frame);
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(deadline));
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        self.save_session();
        // Drop every session explicitly: each sends SIGHUP to its child and
        // joins its I/O thread before the window goes away.
        let ids = self
            .tabs
            .iter()
            .flat_map(|tab| tab.panes.session_ids())
            .collect::<Vec<_>>();
        for id in ids {
            drop(self.sessions.remove(id));
        }
    }
}

impl App {
    fn terminal_event(&mut self, session_id: crate::terminal::session::SessionId, event: Event) {
        if self.sessions.get(session_id).is_none() {
            return;
        }
        let visible = self.session_visible(session_id);
        match event {
            Event::Wakeup | Event::MouseCursorDirty => {
                if visible {
                    self.request_redraw();
                }
            }
            Event::CursorBlinkingChange => {
                if self.sessions.active_id() == Some(session_id) {
                    self.reset_cursor_blink();
                    self.request_redraw();
                }
            }
            Event::Title(title) => {
                if let Some(session) = self.sessions.get_mut(session_id) {
                    session.title = sanitize_title(&title);
                }
                self.update_titles();
            }
            Event::ResetTitle => {
                if let Some(session) = self.sessions.get_mut(session_id) {
                    session.title.clone_from(&self.config.window_title);
                }
                self.update_titles();
            }
            Event::ClipboardStore(kind, text) => {
                let kind = match kind {
                    alacritty_terminal::term::ClipboardType::Selection => ClipboardKind::Primary,
                    alacritty_terminal::term::ClipboardType::Clipboard => ClipboardKind::Clipboard,
                };
                std::thread::spawn(move || {
                    if let Err(error) = clipboard::set_text(kind, &text) {
                        eprintln!("Terminal clipboard write failed: {error:#}");
                    }
                });
            }
            Event::ClipboardLoad(kind, formatter) => {
                if !self.config.behavior.osc52_read {
                    return;
                }
                let kind = match kind {
                    alacritty_terminal::term::ClipboardType::Selection => ClipboardKind::Primary,
                    alacritty_terminal::term::ClipboardType::Clipboard => ClipboardKind::Clipboard,
                };
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let response = clipboard::get_text(kind)
                        .map(|text| formatter(&text))
                        .unwrap_or_else(|_| formatter(""));
                    let _ = proxy.send_event(RockyEvent::Terminal {
                        session_id,
                        event: Event::PtyWrite(response),
                    });
                });
            }
            Event::ColorRequest(index, formatter) => {
                if let Some(terminal) = self.terminal_for(session_id) {
                    let packed = {
                        let term = terminal.terminal.lock();
                        screen::resolve_color_index(index, term.colors(), &self.config)
                    };
                    let color = Rgb {
                        r: (packed >> 16) as u8,
                        g: (packed >> 8) as u8,
                        b: packed as u8,
                    };
                    if let Err(error) = terminal.write(formatter(color).as_bytes()) {
                        eprintln!("Terminal color response failed: {error:#}");
                    }
                }
            }
            Event::PtyWrite(text) => {
                let text = primary_device_attributes(text);
                if let Some(terminal) = self.terminal_for(session_id)
                    && let Err(error) = terminal.write(text.as_bytes())
                {
                    eprintln!("Terminal response write failed: {error:#}");
                }
            }
            Event::TextAreaSizeRequest(formatter) => {
                let cell = self.cell_size();
                if let Some(session) = self.sessions.get(session_id) {
                    let (columns, lines) = grid_dimensions(session.payload.rect, cell);
                    let response = formatter(WindowSize {
                        num_lines: lines.min(u16::MAX as usize) as u16,
                        num_cols: columns.min(u16::MAX as usize) as u16,
                        cell_width: cell.0.min(u32::from(u16::MAX)) as u16,
                        cell_height: cell.1.min(u32::from(u16::MAX)) as u16,
                    });
                    if let Err(error) = session.payload.terminal.write(response.as_bytes()) {
                        eprintln!("Terminal size response failed: {error:#}");
                    }
                }
            }
            Event::Bell => {
                self.mark_attention(session_id);
                if self.config.behavior.visual_bell
                    && let Some(session) = self.sessions.get_mut(session_id)
                {
                    session.payload.bell_until = Some(Instant::now() + BELL_DURATION);
                    self.request_redraw();
                }
                if !self.focused
                    && let Some(window) = &self.window
                {
                    window.request_user_attention(Some(
                        winit::window::UserAttentionType::Informational,
                    ));
                }
            }
            Event::ChildExit(status) => {
                let text = match status.code() {
                    Some(code) => format!("exited with {code}"),
                    None => "terminated".to_owned(),
                };
                if let Some(session) = self.sessions.get_mut(session_id) {
                    session.payload.exited = Some(text);
                }
            }
            Event::Exit => {
                if self.config.behavior.close_on_exit {
                    self.close_session(session_id);
                } else {
                    if let Some(session) = self.sessions.get_mut(session_id)
                        && session.payload.exited.is_none()
                    {
                        session.payload.exited = Some("exited".to_owned());
                    }
                    self.update_titles();
                }
            }
        }
    }

    fn check_config_reload(&mut self, now: Instant) {
        if now < self.next_config_check {
            return;
        }
        self.next_config_check = now + Duration::from_secs(1);
        let Some(path) = self.config_path.clone() else {
            return;
        };
        let Some(fingerprint) = crate::config::file_fingerprint(&path) else {
            return;
        };
        if self.config_fingerprint == Some(fingerprint) {
            return;
        }
        self.config_fingerprint = Some(fingerprint);
        match RockyConfig::load_for_reload(&path) {
            Ok(config) => self.apply_config(config),
            Err(error) => eprintln!("Ignoring invalid configuration update: {error:#}"),
        }
    }

    /// Applies a new configuration to the running window and sessions.
    pub(super) fn apply_config(&mut self, mut updated: RockyConfig) {
        self.look_before_preview = None;
        self.render_state.invalidate();
        let previous = std::mem::replace(&mut self.config, updated.clone());
        match self.load_text_renderer() {
            Ok(renderer) => self.renderer = Some(renderer),
            Err(error) => {
                eprintln!("Ignoring font change: {error:#}");
                updated.font.clone_from(&previous.font);
                updated.font_size = previous.font_size;
                updated.typography.clone_from(&previous.typography);
                self.config = updated.clone();
            }
        }
        if let Err(error) = self.background_renderer.update(&updated.background) {
            let message = format!("Background image not shown: {error:#}");
            if let super::Overlay::Preferences(preferences) = &mut self.overlay {
                preferences.set_status(message.clone());
            }
            self.show_toast(message);
            // Keep drawing what was shown before (the renderer is unchanged).
            updated.background.clone_from(&previous.background);
            self.config = updated.clone();
        }
        if let Some(window) = &self.window
            && (updated.window_width != previous.window_width
                || updated.window_height != previous.window_height)
        {
            let _ = window.request_inner_size(winit::dpi::LogicalSize::new(
                updated.window_width,
                updated.window_height,
            ));
        }
        self.bindings = super::actions::compile_bindings(&self.config.keybindings);
        let options = self.term_options();
        let ids = self
            .tabs
            .iter()
            .flat_map(|tab| tab.panes.session_ids())
            .collect::<Vec<_>>();
        for id in ids {
            if let Some(terminal) = self.terminal_for(id) {
                terminal.terminal.lock().set_options(options.clone());
            }
        }
        self.layout();
        self.update_titles();
        self.reset_cursor_blink();
    }
}

/// Removes control characters from titles set by programs.
fn sanitize_title(title: &str) -> String {
    title
        .chars()
        .filter(|character| !character.is_control())
        .take(256)
        .collect()
}

fn window_icon() -> winit::window::Icon {
    const SIZE: usize = 32;
    let mut rgba = vec![0u8; SIZE * SIZE * 4];
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.copy_from_slice(&[21, 26, 34, 255]);
    }
    let glyph = [
        "11110", "10001", "10001", "11110", "10100", "10010", "10001",
    ];
    for (row, bits) in glyph.iter().enumerate() {
        for (column, bit) in bits.bytes().enumerate() {
            if bit == b'1' {
                for dy in 0..3 {
                    for dx in 0..3 {
                        let x = 8 + column * 3 + dx;
                        let y = 5 + row * 3 + dy;
                        let offset = (y * SIZE + x) * 4;
                        rgba[offset..offset + 4].copy_from_slice(&[86, 182, 194, 255]);
                    }
                }
            }
        }
    }
    winit::window::Icon::from_rgba(rgba, SIZE as u32, SIZE as u32)
        .expect("generated icon dimensions are valid")
}

#[cfg(test)]
mod tests {
    use super::sanitize_title;

    #[test]
    fn titles_lose_control_characters() {
        assert_eq!(sanitize_title("vim\x1b[31m\u{7}"), "vim[31m");
    }
}

/// alacritty_terminal answers Primary Device Attributes (`CSI c`) with
/// `CSI ? 6 c`, a form some programs do not parse: kitten icat waits for a
/// `CSI ? <class> ; ... c` reply and times out. Rocky reports what it
/// implements in the form xterm, kitty and foot use: VT220 class (62) with
/// ANSI colour (22).
fn primary_device_attributes(text: String) -> String {
    if text == "\x1b[?6c" {
        "\x1b[?62;22c".to_owned()
    } else {
        text
    }
}

#[cfg(test)]
mod device_attribute_tests {
    use super::primary_device_attributes;

    #[test]
    fn primary_device_attributes_use_the_common_form() {
        assert_eq!(primary_device_attributes("\x1b[?6c".into()), "\x1b[?62;22c");
        // Everything else, secondary attributes included, passes unchanged.
        assert_eq!(
            primary_device_attributes("\x1b[>0;2600;1c".into()),
            "\x1b[>0;2600;1c"
        );
        assert_eq!(primary_device_attributes("\x1b[3;1R".into()), "\x1b[3;1R");
    }
}
