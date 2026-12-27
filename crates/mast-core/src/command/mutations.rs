//! 구조 변경 명령을 실행한다. revision 증가와 최종 불변식 검사는 dispatch가 맡는다.

use super::events::recompute_agent_summary;
use super::tabs::{path_title, validate_viewer_path, PreparedTab};
use super::{unknown, Command, CommandError, CommandOutput, Dispatcher, Placement, ViewerSpec};
use crate::model::{
    AgentStatus, NotificationState, Pane, PaneId, SplitDirection, SplitId, SplitTree, TabId,
    TabKind, Workspace, WorkspaceId,
};

impl Dispatcher {
    pub(super) fn execute(&mut self, cmd: Command) -> Result<CommandOutput, CommandError> {
        match cmd {
            Command::CreateWorkspace {
                name,
                root_path,
                distro,
                tab,
            } => {
                // 워크스페이스 루트는 WSL 파일시스템이어야 한다. /mnt는 뷰어의 읽기 경로로만 허용한다.
                // 프런트 검사를 우회하는 호출도 이 코어 경계에서 거부한다.
                #[cfg(not(target_os = "macos"))]
                if let Some(path) = root_path.as_deref() {
                    if path == "/mnt" || path.starts_with("/mnt/") {
                        return Err(CommandError::InvalidPath {
                            message: format!(
                                "workspace root cannot live under /mnt (Windows drives are \
                                 data-only): {path}"
                            ),
                        });
                    }
                }
                #[cfg(target_os = "macos")]
                let distro = { let _ = distro; None };
                // 스폰·경로 검증은 모든 상태 변이 전에 끝내 실패 시 상태와 ID를 보존한다.
                // 아직 없는 워크스페이스의 기본값을 넘기고 workspace → pane → tab 순서로 탭 ID를 예측한다.
                let history_tab = self.state.peek_id(2);
                let prepared = match tab {
                    Some(spec) => {
                        Some(self.prepare_tab_with(&root_path, &distro, spec, history_tab)?)
                    }
                    None => None,
                };
                let workspace = WorkspaceId(self.state.alloc_id());
                let pane = PaneId(self.state.alloc_id());
                let tab_id = prepared.as_ref().map(|_| TabId(self.state.alloc_id()));
                if let Some(tab_id) = tab_id {
                    // 할당 순서가 바뀌면 peek 이 어긋난다 — 여기서 즉시 터뜨려
                    // 커플링을 드러낸다 (peek_id rustdoc).
                    debug_assert_eq!(tab_id.0, history_tab, "peek 한 탭 id 와 실제 발급 불일치");
                }
                let session = prepared.as_ref().and_then(PreparedTab::session);
                let mut initial = empty_pane(pane);
                if let (Some(tab_id), Some(prepared)) = (tab_id, prepared) {
                    initial.tabs.push(prepared.into_tab(tab_id));
                    initial.active_tab = Some(tab_id);
                }
                self.state.workspaces.push(Workspace {
                    id: workspace,
                    name,
                    root_path,
                    distro,
                    git_branch: None,
                    git_dirty: None,
                    layout: SplitTree::Leaf { pane },
                    panes: [(pane, initial)].into(),
                    active_pane: pane,
                    viewer_pane: None,
                    agent_status: AgentStatus::Idle,
                    last_agent_message: None,
                });
                self.state.active_workspace = Some(workspace);
                Ok(CommandOutput::WorkspaceCreated {
                    workspace,
                    pane,
                    tab: tab_id,
                    session,
                })
            }

            Command::SwitchWorkspace { workspace } => {
                let ws = self
                    .state
                    .workspace_mut(workspace)
                    .ok_or_else(|| unknown("workspace", workspace.0))?;
                // "가시화 = 읽음": 전환하면 각 pane 의 active_tab 이 곧바로 화면에
                // 드러나므로 그 탭들의 unread 를 내린다 (비활성 탭은 그대로).
                clear_visible_unread(ws);
                self.state.active_workspace = Some(workspace);
                Ok(CommandOutput::Done)
            }

            Command::CloseWorkspace { workspace } => {
                let wi = self
                    .state
                    .workspaces
                    .iter()
                    .position(|ws| ws.id == workspace)
                    .ok_or_else(|| unknown("workspace", workspace.0))?;
                let removed = self.state.workspaces.remove(wi);
                self.closed_tabs.forget(workspace);
                self.retire_tabs(
                    removed.distro.as_deref(),
                    removed.panes.values().flat_map(|pane| &pane.tabs),
                );
                if self.state.active_workspace == Some(workspace) {
                    // 닫은 워크스페이스가 active 였으면 남은 것 중 첫 번째로,
                    // 없으면 None (마지막 워크스페이스 닫기 허용). fallback 으로
                    // 드러나는 워크스페이스에는 SwitchWorkspace 와 같은
                    // "가시화 = 읽음" 규칙을 적용한다.
                    self.state.active_workspace = self.state.workspaces.first().map(|ws| ws.id);
                    if let Some(shown) = self.state.workspaces.first_mut() {
                        clear_visible_unread(shown);
                    }
                }
                Ok(CommandOutput::Done)
            }

            Command::RenameWorkspace { workspace, name } => {
                // 값 검증을 대상 탐색보다 먼저 (ResizeSplit·NavigateFolder 와 같은
                // 순서) — 실패 시 상태·revision 불변.
                if name.trim().is_empty() {
                    return Err(CommandError::InvalidName {
                        message: "workspace name must not be empty or whitespace only".to_owned(),
                    });
                }
                let ws = self
                    .state
                    .workspace_mut(workspace)
                    .ok_or_else(|| unknown("workspace", workspace.0))?;
                // 바꾸는 것은 워크스페이스 이름뿐이다 — 탭 제목(OSC 2 소유)은
                // 건드리지 않는다.
                ws.name = name;
                Ok(CommandOutput::Done)
            }

            Command::MoveWorkspace { workspace, before } => {
                // 검증을 전부 마친 뒤에 옮긴다 — 중간에 실패하면 반쯤 옮겨진
                // 목록이 남는다 ("실패 시 상태 불변" 계약, 모듈 doc).
                let from = self
                    .state
                    .workspaces
                    .iter()
                    .position(|ws| ws.id == workspace)
                    .ok_or_else(|| unknown("workspace", workspace.0))?;
                if let Some(target) = before {
                    if target == workspace {
                        // 자기 앞 = 제자리. 옮길 것이 없다 (variant rustdoc).
                        return Ok(CommandOutput::Done);
                    }
                    if !self.state.workspaces.iter().any(|ws| ws.id == target) {
                        return Err(unknown("workspace", target.0));
                    }
                }

                let moved = self.state.workspaces.remove(from);
                // 삽입 위치는 **뺀 뒤의** 목록에서 다시 찾는다. 빼기 전 인덱스를
                // 그대로 쓰면 뒤로 옮길 때 한 칸씩 어긋난다.
                let at = match before {
                    None => self.state.workspaces.len(),
                    Some(target) => self
                        .state
                        .workspaces
                        .iter()
                        .position(|ws| ws.id == target)
                        .expect("위에서 존재를 확인했고 그 뒤로 목록은 remove 뿐이다"),
                };
                self.state.workspaces.insert(at, moved);
                Ok(CommandOutput::Done)
            }

            Command::FocusPane { pane } => {
                let wi = self.ws_index_of_pane(pane)?;
                self.state.workspaces[wi].active_pane = pane;
                Ok(CommandOutput::Done)
            }

            Command::SplitPane {
                pane,
                direction,
                tab,
            } => {
                let wi = self.ws_index_of_pane(pane)?;
                // 스폰·경로 검증은 트리 변이 전에 끝낸다. pane → split → tab 할당 순서로 탭 ID를 예측한다.
                let history_tab = self.state.peek_id(2);
                let prepared = match tab {
                    Some(spec) => Some(self.prepare_tab(wi, spec, history_tab)?),
                    None => None,
                };
                let new_pane = PaneId(self.state.alloc_id());
                let split_id = SplitId(self.state.alloc_id());
                let tab_id = prepared.as_ref().map(|_| TabId(self.state.alloc_id()));
                if let Some(tab_id) = tab_id {
                    debug_assert_eq!(tab_id.0, history_tab, "peek 한 탭 id 와 실제 발급 불일치");
                }
                let session = prepared.as_ref().and_then(PreparedTab::session);
                let ws = &mut self.state.workspaces[wi];
                let split_ok = ws.layout.split(pane, direction, new_pane, split_id);
                debug_assert!(split_ok, "불변식: panes 의 pane 은 layout leaf 로 존재");
                let mut created = empty_pane(new_pane);
                if let (Some(tab_id), Some(prepared)) = (tab_id, prepared) {
                    created.tabs.push(prepared.into_tab(tab_id));
                    created.active_tab = Some(tab_id);
                }
                ws.panes.insert(new_pane, created);
                ws.active_pane = new_pane;
                Ok(CommandOutput::PaneCreated {
                    pane: new_pane,
                    split: split_id,
                    tab: tab_id,
                    session,
                })
            }

            Command::ResizeSplit { split, ratio } => {
                if !(ratio.is_finite() && 0.0 < ratio && ratio < 1.0) {
                    return Err(CommandError::InvalidRatio { ratio });
                }
                // split id 도 전 워크스페이스 범위 탐색 (안정 ID 전역 유일).
                let found = self
                    .state
                    .workspaces
                    .iter_mut()
                    .any(|ws| ws.layout.set_ratio(split, ratio));
                if !found {
                    return Err(unknown("split", split.0));
                }
                Ok(CommandOutput::Done)
            }

            Command::ClosePane { pane } => {
                let wi = self.ws_index_of_pane(pane)?;
                if self.state.workspaces[wi].panes.len() <= 1 {
                    return Err(CommandError::LastPane);
                }
                let removed = collapse_pane(&mut self.state.workspaces[wi], pane);
                recompute_agent_summary(&mut self.state.workspaces[wi]);
                let distro = self.state.workspaces[wi].distro.clone();
                self.retire_tabs(distro.as_deref(), removed.tabs.iter());
                Ok(CommandOutput::Done)
            }

            Command::CreateTab { pane, tab } => {
                let wi = self.ws_index_of_pane(pane)?;
                // 원자성: 준비 단계(spawn·경로 검증) 실패 시 상태(탭·next_id)가
                // 변하지 않도록 준비를 먼저 마친다.
                //
                // history_tab: 이 핸들러는 탭 id 만 발급하므로 peek offset 0.
                let history_tab = self.state.peek_id(0);
                let prepared = self.prepare_tab(wi, tab, history_tab)?;
                let session = prepared.session();
                let tab_id = TabId(self.state.alloc_id());
                debug_assert_eq!(tab_id.0, history_tab, "peek 한 탭 id 와 실제 발급 불일치");
                let pane_ref = self.state.workspaces[wi]
                    .panes
                    .get_mut(&pane)
                    .expect("ws_index_of_pane 이 존재를 보장");
                pane_ref.tabs.push(prepared.into_tab(tab_id));
                pane_ref.active_tab = Some(tab_id);
                Ok(CommandOutput::TabCreated {
                    tab: tab_id,
                    session,
                })
            }

            Command::ActivateTab { tab } => {
                let (wi, pane, ti) = self.locate_tab(tab)?;
                let pane_ref = self.state.workspaces[wi]
                    .panes
                    .get_mut(&pane)
                    .expect("locate_tab 이 존재를 보장");
                pane_ref.active_tab = Some(tab);
                // "가시화 = 읽음" — 활성화된 탭의 unread 는 여기서 내려간다.
                pane_ref.tabs[ti].notification = NotificationState::None;
                Ok(CommandOutput::Done)
            }

            Command::CloseTab { tab } => {
                let (wi, pane, ti) = self.locate_tab(tab)?;
                let ws = &mut self.state.workspaces[wi];
                let pane_ref = ws.panes.get_mut(&pane).expect("locate_tab 이 존재를 보장");
                let removed = pane_ref.tabs.remove(ti);
                if pane_ref.active_tab == Some(tab) {
                    // 직전 탭으로 조정. 첫 탭이었으면 (제거 후 index 0 에 온) 다음
                    // 탭, 마지막 남은 탭이었으면 None.
                    pane_ref.active_tab = if pane_ref.tabs.is_empty() {
                        None
                    } else {
                        Some(pane_ref.tabs[ti.saturating_sub(1)].id)
                    };
                    // 승격도 가시화다: 이 워크스페이스가
                    // 보이는 중이면 화면에 드러난 승격 탭의 unread 를 내린다.
                    if self.state.active_workspace == Some(ws.id) {
                        if let Some(promoted) = pane_ref.active_tab {
                            if let Some(t) = pane_ref.tabs.iter_mut().find(|t| t.id == promoted) {
                                t.notification = NotificationState::None;
                            }
                        }
                    }
                }
                // auto-collapse: 마지막 탭이 닫혀 pane 이 비면 pane 자체
                // 를 collapse 한다 — 단 워크스페이스의 마지막 pane 은 예외로 빈
                // pane 으로 남긴다 (variant rustdoc 의 규칙 명세 참조).
                let collapse = pane_ref.tabs.is_empty() && ws.panes.len() > 1;
                self.closed_tabs.remember(ws, pane, ti, removed, self.host.as_ref());
                if collapse {
                    let collapsed = collapse_pane(ws, pane);
                    debug_assert!(collapsed.tabs.is_empty(), "빈 pane 만 collapse 대상");
                }
                recompute_agent_summary(ws);
                Ok(CommandOutput::Done)
            }

            Command::ReopenClosedTab => self.reopen_closed_tab(),

            Command::MoveTab { tab, pane, before } => {
                if before == Some(tab) {
                    return Ok(CommandOutput::Done);
                }
                // 검증을 전부 마친 뒤에 옮긴다 ("실패 시 상태 불변" 계약, 모듈 doc).
                let (wi, from, ti) = self.locate_tab(tab)?;
                let visible = self.state.active_workspace == Some(self.state.workspaces[wi].id);
                let ws = &mut self.state.workspaces[wi];
                let target = ws.panes.get(&pane).ok_or_else(|| unknown("pane", pane.0))?;
                if let Some(b) = before {
                    if !target.tabs.iter().any(|t| t.id == b) {
                        return Err(unknown("tab", b.0));
                    }
                }

                let source = ws.panes.get_mut(&from).expect("locate_tab 이 존재를 보장");
                let mut moved = source.tabs.remove(ti);
                if from != pane && source.active_tab == Some(tab) {
                    source.active_tab = source.tabs.get(ti.saturating_sub(1)).map(|t| t.id);
                    if visible {
                        if let Some(promoted) = source.active_tab {
                            if let Some(t) = source.tabs.iter_mut().find(|t| t.id == promoted) {
                                t.notification = NotificationState::None;
                            }
                        }
                    }
                }
                let source_empty = source.tabs.is_empty();

                if from != pane {
                    if visible {
                        moved.notification = NotificationState::None;
                    }
                    ws.active_pane = pane;
                }
                let target = ws.panes.get_mut(&pane).expect("위에서 존재를 확인했다");
                // 삽입 위치는 **뺀 뒤의** 목록에서 다시 찾는다 (MoveWorkspace 와 같은 이유).
                let at = match before {
                    None => target.tabs.len(),
                    Some(b) => target
                        .tabs
                        .iter()
                        .position(|t| t.id == b)
                        .expect("위에서 존재를 확인했고 그 뒤로 목록은 remove 뿐이다"),
                };
                target.tabs.insert(at, moved);
                if from != pane {
                    target.active_tab = Some(tab);
                    // 대상 pane 이 같은 워크스페이스에 있으므로 원래 pane 은 마지막 pane 이 아니다.
                    if source_empty {
                        let collapsed = collapse_pane(ws, from);
                        debug_assert!(collapsed.tabs.is_empty(), "빈 pane 만 collapse 대상");
                    }
                }
                Ok(CommandOutput::Done)
            }

            Command::NavigateFolder { tab, path } => {
                // 값 검증을 대상 탐색보다 먼저 (ResizeSplit 과 같은 순서).
                validate_viewer_path(&path)?;
                let title = path_title(&path);
                let (wi, pane, ti) = self.locate_tab(tab)?;
                let tab_ref = &mut self.state.workspaces[wi]
                    .panes
                    .get_mut(&pane)
                    .expect("locate_tab 이 존재를 보장")
                    .tabs[ti];
                let TabKind::FolderBrowser { path: current } = &mut tab_ref.kind else {
                    return Err(CommandError::KindMismatch { tab });
                };
                *current = path;
                // 제목도 새 경로의 basename 으로 따라간다 (탭 스트립 표시).
                tab_ref.title = title;
                Ok(CommandOutput::Done)
            }

            Command::SetViewerScroll { tab, scroll_top } => {
                if !(scroll_top.is_finite() && scroll_top >= 0.0) {
                    return Err(CommandError::InvalidScroll { value: scroll_top });
                }
                let (wi, pane, ti) = self.locate_tab(tab)?;
                let tab_ref = &mut self.state.workspaces[wi]
                    .panes
                    .get_mut(&pane)
                    .expect("locate_tab 이 존재를 보장")
                    .tabs[ti];
                // folderBrowser·terminal 은 모델에 스크롤 위치가 없다 — 조용한
                // no-op 대신 KindMismatch 로 드러낸다. 값의 단위는 종류마다
                // 다르지만(byte offset vs px) 코어는 f64 를 그대로 보관한다.
                let (TabKind::TextViewer {
                    scroll_top: current,
                    ..
                }
                | TabKind::MarkdownViewer {
                    scroll_top: current,
                    ..
                }) = &mut tab_ref.kind
                else {
                    return Err(CommandError::KindMismatch { tab });
                };
                *current = scroll_top;
                Ok(CommandOutput::Done)
            }

            Command::PresentViewer {
                source,
                viewer,
                placement,
            } => self.present_viewer(source, viewer, placement),
        }
    }

    /// [`Command::PresentViewer`] 본체. 소스·경로·대상 검사를 모두 마친 뒤에만 id 를 발급하고
    /// 트리·탭을 바꾼다. 그래서 어느 실패에서도 nextId·revision·상태가 그대로다.
    fn present_viewer(
        &mut self,
        source: TabId,
        viewer: ViewerSpec,
        placement: Placement,
    ) -> Result<CommandOutput, CommandError> {
        let (wi, source_pane, source_index) = self.locate_tab(source)?;
        if !matches!(
            self.state.workspaces[wi].panes[&source_pane].tabs[source_index].kind,
            TabKind::Terminal { .. }
        ) {
            return Err(CommandError::KindMismatch { tab: source });
        }
        // 뷰어는 스폰하지 않으므로 history id 예약은 필요 없다.
        let prepared = self.prepare_tab(wi, viewer.into_new_tab(), self.state.peek_id(0))?;

        let ws = &self.state.workspaces[wi];
        let site = match placement {
            Placement::Default => match ws.viewer_pane {
                Some(pane) => ViewerSite::Existing(pane),
                None => ViewerSite::Split {
                    anchor: source_pane,
                    direction: SplitDirection::Horizontal,
                },
            },
            Placement::Pane { pane } => ViewerSite::Existing(pane),
            Placement::Split { pane, direction } => ViewerSite::Split {
                anchor: pane,
                direction,
            },
        };
        // 다른 워크스페이스의 pane 과 사라진 pane 은 같은 UnknownTarget 이다.
        let anchor = match site {
            ViewerSite::Existing(pane) | ViewerSite::Split { anchor: pane, .. } => pane,
        };
        if !ws.panes.contains_key(&anchor) {
            return Err(unknown("pane", anchor.0));
        }

        match site {
            ViewerSite::Existing(pane) => {
                let tab = TabId(self.state.alloc_id());
                let ws = &mut self.state.workspaces[wi];
                let workspace = ws.id;
                // 사용자가 보고 있는 활성 pane 의 활성 탭은 가리지 않고 새 탭을 뒤에 쌓는다.
                let keep_active_tab =
                    ws.active_pane == pane && ws.panes[&pane].active_tab.is_some();
                let target = ws.panes.get_mut(&pane).expect("위에서 존재를 확인했다");
                target.tabs.push(prepared.into_tab(tab));
                if !keep_active_tab {
                    target.active_tab = Some(tab);
                }
                Ok(CommandOutput::ViewerPresented {
                    workspace,
                    pane,
                    tab,
                    active: !keep_active_tab,
                })
            }
            ViewerSite::Split { anchor, direction } => {
                let new_pane = PaneId(self.state.alloc_id());
                let split_id = SplitId(self.state.alloc_id());
                let tab = TabId(self.state.alloc_id());
                let ws = &mut self.state.workspaces[wi];
                let split_ok = ws.layout.split(anchor, direction, new_pane, split_id);
                debug_assert!(split_ok, "불변식: panes 의 pane 은 layout leaf 로 존재");
                let mut created = empty_pane(new_pane);
                created.tabs.push(prepared.into_tab(tab));
                created.active_tab = Some(tab);
                ws.panes.insert(new_pane, created);
                // 자리는 옵션 없는 호출만 정한다. 명시한 split 은 자리를 바꾸지 않는다.
                if matches!(placement, Placement::Default) {
                    ws.viewer_pane = Some(new_pane);
                }
                Ok(CommandOutput::ViewerPresented {
                    workspace: ws.id,
                    pane: new_pane,
                    tab,
                    active: true,
                })
            }
        }
    }
}

/// 뷰어 탭이 놓일 자리 — 기존 pane 에 더할지, 어느 pane 을 어느 방향으로 나눌지.
enum ViewerSite {
    Existing(PaneId),
    Split {
        anchor: PaneId,
        direction: SplitDirection,
    },
}

pub(super) fn empty_pane(id: PaneId) -> Pane {
    Pane {
        id,
        tabs: Vec::new(),
        active_tab: None,
    }
}

/// pane 제거·트리 collapse·active_pane 보정·뷰어 자리 해제를 수행한다. 새 활성 pane은 leaf 순서의 첫 pane이다.
/// 호출자는 pane의 존재와 마지막 pane이 아님을 보장하고, 반환된 탭들의 세션을 종료해야 한다.
fn collapse_pane(ws: &mut Workspace, pane: PaneId) -> Pane {
    let removed = ws.panes.remove(&pane).expect("호출자가 pane 존재를 보장");
    let collapse_ok = ws.layout.remove(pane);
    debug_assert!(collapse_ok, "불변식: panes 의 pane 은 layout leaf 로 존재");
    if ws.active_pane == pane {
        ws.active_pane = ws.layout.leaves()[0];
    }
    if ws.viewer_pane == Some(pane) {
        ws.viewer_pane = None;
    }
    removed
}

/// "가시화 = 읽음" 의 워크스페이스 단위 적용 — 이 워크스페이스가 화면에 드러나는
/// 순간(SwitchWorkspace·CloseWorkspace fallback) 각 pane 의 active_tab unread 를
/// 내린다 (비활성 탭은 그대로). 탭 단위 짝은 ActivateTab·CloseTab 승격이다.
pub(super) fn clear_visible_unread(ws: &mut Workspace) {
    for pane in ws.panes.values_mut() {
        let Some(active) = pane.active_tab else {
            continue;
        };
        if let Some(tab) = pane.tabs.iter_mut().find(|t| t.id == active) {
            tab.notification = NotificationState::None;
        }
    }
}
