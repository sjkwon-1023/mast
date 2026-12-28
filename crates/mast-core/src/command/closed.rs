use std::sync::mpsc::Receiver;

use super::mutations::{clear_visible_unread, empty_pane};
use super::{CommandError, CommandOutput, Dispatcher, NewTab, SessionHost};
use crate::model::{
    PaneId, SplitDirection, SplitId, SplitTree, Tab, TabId, TabKind, Workspace, WorkspaceId,
};

const HISTORY_LIMIT: usize = 10;

// AppState와 분리해 스냅샷, 원격 상태, 디스크에 닫은 탭 정보가 남지 않게 한다.
#[derive(Default)]
pub(super) struct ClosedTabs {
    recent: Vec<ClosedTab>,
    reopened_hint: Option<Receiver<String>>,
}

struct ClosedTab {
    workspace: WorkspaceId,
    pane: PaneId,
    index: usize,
    spec: NewTab,
    scroll: f64,
    split: Option<ClosedSplit>,
    hint: Option<Receiver<String>>,
}

struct ClosedSplit {
    id: SplitId,
    sibling: u64,
    first: bool,
    direction: SplitDirection,
    ratio: f64,
    viewer: bool,
}

impl ClosedTabs {
    pub(super) fn remember(
        &mut self,
        ws: &Workspace,
        pane: PaneId,
        index: usize,
        tab: Tab,
        host: &dyn SessionHost,
    ) {
        let mut scroll = 0.0;
        let mut hint = None;
        let spec = match tab.kind {
            TabKind::Terminal {
                cwd, pty_session, ..
            } => {
                if let Some(session) = pty_session {
                    host.kill(session);
                }
                hint = host.release_closed_tab(tab.id, ws.distro.as_deref());
                NewTab::Terminal { cwd }
            }
            TabKind::Browser { url } => NewTab::Browser { url },
            TabKind::FolderBrowser { path } => NewTab::FolderBrowser { path: Some(path) },
            TabKind::ChangesViewer { path } => NewTab::ChangesViewer { path: Some(path) },
            TabKind::ImageViewer { path } => NewTab::ImageViewer { path },
            TabKind::TextViewer { path, scroll_top } => {
                scroll = scroll_top;
                NewTab::TextViewer { path }
            }
            TabKind::MarkdownViewer { path, scroll_top } => {
                scroll = scroll_top;
                NewTab::MarkdownViewer { path }
            }
        };
        let split = if ws.panes[&pane].tabs.is_empty() {
            closed_split(&ws.layout, pane, ws.viewer_pane == Some(pane))
        } else {
            None
        };
        if self.recent.len() == HISTORY_LIMIT {
            self.recent.remove(0);
        }
        self.recent.push(ClosedTab {
            workspace: ws.id,
            pane,
            index,
            spec,
            scroll,
            split,
            hint,
        });
    }

    pub(super) fn forget(&mut self, workspace: WorkspaceId) {
        self.recent.retain(|t| t.workspace != workspace);
    }
}

impl Dispatcher {
    pub fn closed_terminal_workspace(&self) -> Option<&Workspace> {
        let last = self.closed_tabs.recent.last()?;
        if !matches!(last.spec, NewTab::Terminal { .. }) {
            return None;
        }
        self.state.workspace(last.workspace)
    }

    /// 탭 정리 스레드의 결과는 디스패처 잠금을 해제하고 기다린다.
    pub fn take_reopened_hint(&mut self) -> Option<Receiver<String>> {
        self.closed_tabs.reopened_hint.take()
    }

    pub(super) fn reopen_closed_tab(&mut self) -> Result<CommandOutput, CommandError> {
        let last = self
            .closed_tabs
            .recent
            .last()
            .ok_or(CommandError::NoClosedTab)?;
        let wi = self
            .state
            .workspaces
            .iter()
            .position(|ws| ws.id == last.workspace)
            .ok_or(CommandError::NoClosedTab)?;
        // 새 셸이나 뷰어를 준비하지 못하면 ID와 복구 순서를 모두 유지한다.
        let prepared = self.prepare_tab(wi, last.spec.clone(), self.state.peek_id(0))?;
        let last = self.closed_tabs.recent.pop().expect("방금 확인한 탭");
        let tab = TabId(self.state.alloc_id());
        let session = prepared.session();
        let mut content = prepared.into_tab(tab);
        if let TabKind::TextViewer { scroll_top, .. } | TabKind::MarkdownViewer { scroll_top, .. } =
            &mut content.kind
        {
            *scroll_top = last.scroll;
        }

        let pane = self.restore_pane(wi, &last);
        let ws = &mut self.state.workspaces[wi];
        let target = ws.panes.get_mut(&pane).expect("복구할 패널");
        target
            .tabs
            .insert(last.index.min(target.tabs.len()), content);
        target.active_tab = Some(tab);
        ws.active_pane = pane;
        self.state.active_workspace = Some(ws.id);
        clear_visible_unread(ws);
        self.closed_tabs.reopened_hint = last.hint;
        Ok(CommandOutput::TabReopened {
            tab,
            session,
            resume: None,
        })
    }

    fn restore_pane(&mut self, wi: usize, last: &ClosedTab) -> PaneId {
        let ws = &self.state.workspaces[wi];
        if ws.panes.contains_key(&last.pane) {
            return last.pane;
        }
        let Some(slot) = &last.split else {
            return ws.active_pane;
        };
        let pane = PaneId(self.state.peek_id(0));
        let split = SplitId(self.state.peek_id(1));
        let ws = &mut self.state.workspaces[wi];
        // 닫은 뒤 이웃까지 없어진 경우 현재 배치를 덮어쓰지 않는다.
        let Some(anchor) = find_node(&mut ws.layout, slot.sibling) else {
            return ws.active_pane;
        };
        let leaf = SplitTree::Leaf { pane };
        let other = std::mem::replace(anchor, leaf.clone());
        let (first, second) = if slot.first {
            (leaf, other)
        } else {
            (other, leaf)
        };
        *anchor = SplitTree::Split {
            id: split,
            direction: slot.direction,
            ratio: slot.ratio,
            first: Box::new(first),
            second: Box::new(second),
        };
        ws.panes.insert(pane, empty_pane(pane));
        if slot.viewer && ws.viewer_pane.is_none() {
            ws.viewer_pane = Some(pane);
        }
        self.state.alloc_id();
        self.state.alloc_id();
        // 같은 패널의 탭 또는 중첩 분할을 연달아 되살릴 때 새 ID를 따라간다.
        for prior in &mut self.closed_tabs.recent {
            if prior.pane == last.pane {
                prior.pane = pane;
            }
            if let Some(prior) = &mut prior.split {
                if prior.sibling == last.pane.0 {
                    prior.sibling = pane.0;
                } else if prior.sibling == slot.id.0 {
                    prior.sibling = split.0;
                }
            }
        }
        pane
    }
}

fn node_id(node: &SplitTree) -> u64 {
    match node {
        SplitTree::Leaf { pane } => pane.0,
        SplitTree::Split { id, .. } => id.0,
    }
}

fn find_node(node: &mut SplitTree, id: u64) -> Option<&mut SplitTree> {
    if node_id(node) == id {
        return Some(node);
    }
    let SplitTree::Split { first, second, .. } = node else {
        return None;
    };
    find_node(first, id).or_else(|| find_node(second, id))
}

fn closed_split(node: &SplitTree, pane: PaneId, viewer: bool) -> Option<ClosedSplit> {
    let SplitTree::Split {
        id,
        direction,
        ratio,
        first,
        second,
    } = node
    else {
        return None;
    };
    let (sibling, was_first) = if node_id(first) == pane.0 {
        (node_id(second), true)
    } else if node_id(second) == pane.0 {
        (node_id(first), false)
    } else {
        return closed_split(first, pane, viewer).or_else(|| closed_split(second, pane, viewer));
    };
    Some(ClosedSplit {
        id: *id,
        sibling,
        first: was_first,
        direction: *direction,
        ratio: *ratio,
        viewer,
    })
}
