//! Answers remote-control requests (see `crate::remote`) on the UI thread.

use std::path::PathBuf;

use alacritty_terminal::grid::Dimensions;

use super::App;
use crate::{
    remote::{PaneInfo, Request, Response},
    terminal::{panes::Direction, session::SessionId},
};

impl App {
    pub(super) fn handle_remote(&mut self, request: Request) -> Response {
        let response = match request {
            Request::Ls => Ok(Response {
                ok: true,
                panes: self.pane_list(),
                ..Response::default()
            }),
            Request::Split {
                pane,
                direction,
                size,
                cwd,
                program,
            } => self.remote_split(pane, &direction, size, cwd, program),
            Request::NewTab { cwd, program } => {
                let directory = directory(cwd).or_else(|| self.inherited_directory());
                let program = (!program.is_empty()).then_some(program);
                self.create_tab_with(directory, program.as_deref())
                    .map(|(_, id)| Response::success(Some(id.get())))
            }
            Request::Focus { pane } => {
                let id = SessionId::from_raw(pane);
                match self.tab_of(id) {
                    Some(tab) if self.activate_pane(tab, id) => Ok(Response::success(Some(pane))),
                    _ => Err(anyhow::anyhow!("pane {pane} does not exist")),
                }
            }
            Request::SendText { pane, text } => {
                let id = pane.map(SessionId::from_raw).or(self.sessions.active_id());
                match id.filter(|id| self.sessions.get(*id).is_some()) {
                    Some(id) => {
                        self.deliver_paste(id, &text);
                        Ok(Response::success(Some(id.get())))
                    }
                    None => Err(anyhow::anyhow!("no such pane")),
                }
            }
            Request::Close { pane } => {
                let id = SessionId::from_raw(pane);
                if self.sessions.get(id).is_some() {
                    self.close_session(id);
                    Ok(Response::success(Some(pane)))
                } else {
                    Err(anyhow::anyhow!("pane {pane} does not exist"))
                }
            }
        };
        self.request_redraw();
        response.unwrap_or_else(|error| Response::failure(format!("{error:#}")))
    }

    fn remote_split(
        &mut self,
        pane: Option<u64>,
        direction: &str,
        size: Option<f32>,
        cwd: Option<String>,
        program: Vec<String>,
    ) -> anyhow::Result<Response> {
        let target = pane
            .map(SessionId::from_raw)
            .or(self.sessions.active_id())
            .ok_or_else(|| anyhow::anyhow!("there is no pane to split"))?;
        let direction = match direction {
            "right" => Direction::Right,
            "left" => Direction::Left,
            "down" => Direction::Down,
            "up" => Direction::Up,
            other => anyhow::bail!("unknown direction {other:?}; use right, left, down or up"),
        };
        let fraction = size.unwrap_or(0.5);
        if !(0.05..=0.95).contains(&fraction) {
            anyhow::bail!("size must be between 0.05 and 0.95");
        }
        let directory = directory(cwd).or_else(|| self.inherited_directory());
        let program = (!program.is_empty()).then_some(program);
        let id = self.split_pane(target, direction, fraction, directory, program.as_deref())?;
        Ok(Response::success(Some(id.get())))
    }

    fn pane_list(&self) -> Vec<PaneInfo> {
        let content = self.content_rect();
        let (cell_width, cell_height) = self.cell_size();
        let active_tab = self.tabs.active_id();
        let mut panes = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            for geometry in tab.panes.geometries(content) {
                let Some(session) = self.sessions.get(geometry.session_id) else {
                    continue;
                };
                let terminal = &session.payload.terminal;
                let (columns, lines) = {
                    let term = terminal.terminal.lock();
                    (term.columns(), term.screen_lines())
                };
                panes.push(PaneInfo {
                    id: geometry.session_id.get(),
                    tab: index + 1,
                    focused: tab.panes.focused() == geometry.session_id,
                    active_tab: active_tab == Some(tab.id),
                    title: session.title.clone(),
                    columns,
                    lines,
                    left: (geometry.rect.x - content.x) / cell_width.max(1),
                    top: (geometry.rect.y - content.y) / cell_height.max(1),
                    cwd: terminal
                        .current_directory()
                        .map(|path| path.display().to_string()),
                    foreground: terminal.foreground_process_name(),
                });
            }
        }
        panes
    }
}

fn directory(cwd: Option<String>) -> Option<PathBuf> {
    cwd.map(PathBuf::from).filter(|path| path.is_dir())
}
