use super::*;

fn close(d: &mut Dispatcher, tab: TabId) {
    d.dispatch(Command::CloseTab { tab }).unwrap();
}

fn reopen(d: &mut Dispatcher) -> (TabId, Option<SessionId>) {
    let CommandOutput::TabReopened {
        tab,
        session,
        resume: None,
    } = d.dispatch(Command::ReopenClosedTab).unwrap()
    else {
        panic!("복구한 탭의 ID와 세션이 필요하다");
    };
    (tab, session)
}

#[test]
fn fresh_shell_keeps_directory_and_position_but_never_reuses_the_old_session() {
    let (mut d, host) = dispatcher();
    let (ws, pane) = create_ws_rooted(&mut d, "one", Some("/work"));
    let (left, _) = create_terminal_tab(&mut d, pane);
    let CommandOutput::TabCreated {
        tab: old,
        session: Some(ended),
    } = d
        .dispatch(Command::CreateTab {
            pane,
            tab: NewTab::Terminal {
                cwd: Some("/work/deep".into()),
            },
        })
        .unwrap()
    else {
        panic!()
    };
    let (right, _) = create_terminal_tab(&mut d, pane);
    close(&mut d, old);
    assert_eq!(host.kills(), [ended]);
    assert_eq!(host.releases(), [(vec![old], None)]);
    assert!(!serde_json::to_string(&d.snapshot())
        .unwrap()
        .contains("/work/deep"));
    create_ws(&mut d, "two");
    assert_eq!(d.closed_terminal_workspace().unwrap().id, ws);
    let (tab, session) = reopen(&mut d);
    assert_ne!(old, tab);
    assert_ne!(ended, session.unwrap());
    let spawn = host.spawns().pop().unwrap();
    assert_eq!(spawn.history_tab, Some(tab.0));
    assert_eq!(spawn.cwd.as_deref(), Some("/work/deep"));
    assert_eq!(d.state().active_workspace, Some(ws));
    let pane = &d.state().workspace(ws).unwrap().panes[&pane];
    assert_eq!(pane.active_tab, Some(tab));
    assert_eq!(
        pane.tabs.iter().map(|t| t.id).collect::<Vec<_>>(),
        [left, tab, right]
    );
    assert_eq!(pane.tabs[1].agent_status, AgentStatus::Idle);
}

#[test]
fn failed_spawn_keeps_the_undo_entry_and_does_not_consume_an_id() {
    let (mut d, host) = dispatcher();
    let (_, pane) = create_ws(&mut d, "one");
    let (tab, _) = create_terminal_tab(&mut d, pane);
    close(&mut d, tab);
    let before = d.state().clone();
    host.set_fail_spawn(true);
    assert!(matches!(
        d.dispatch(Command::ReopenClosedTab),
        Err(CommandError::SpawnFailed { .. })
    ));
    assert_eq!(*d.state(), before);
    host.set_fail_spawn(false);
    assert_eq!(reopen(&mut d).0 .0, before.next_id);
    let revision = d.state().revision;
    assert_eq!(
        d.dispatch(Command::ReopenClosedTab),
        Err(CommandError::NoClosedTab)
    );
    assert_eq!(d.state().revision, revision);
}

#[test]
fn repeated_undo_rebuilds_nested_splits_and_retargets_earlier_siblings() {
    let (mut d, _) = dispatcher();
    let (ws, a) = create_ws(&mut d, "one");
    let (one, _) = create_terminal_tab(&mut d, a);
    let (b, parent) = split_empty(&mut d, a, SplitDirection::Horizontal);
    d.dispatch(Command::ResizeSplit {
        split: parent,
        ratio: 0.37,
    })
    .unwrap();
    let (two, _) = create_terminal_tab(&mut d, b);
    let (three, _) = create_terminal_tab(&mut d, b);
    let (c, _) = split_empty(&mut d, b, SplitDirection::Vertical);
    let (four, _) = create_terminal_tab(&mut d, c);
    for tab in [one, two, three] {
        close(&mut d, tab);
    }
    assert_eq!(d.state().workspace(ws).unwrap().layout.leaves(), [c]);
    let (new_three, _) = reopen(&mut d);
    let (new_two, _) = reopen(&mut d);
    let (new_one, _) = reopen(&mut d);
    let ws = d.state().workspace(ws).unwrap();
    let SplitTree::Split {
        direction: SplitDirection::Horizontal,
        ratio,
        second,
        ..
    } = &ws.layout
    else {
        panic!()
    };
    assert_eq!(*ratio, 0.37);
    assert!(matches!(
        **second,
        SplitTree::Split {
            direction: SplitDirection::Vertical,
            ..
        }
    ));
    let panes = ws.layout.leaves();
    assert!(!panes.contains(&a) && !panes.contains(&b));
    assert_eq!(ws.active_pane, panes[0]);
    assert_eq!(ws.panes[&panes[0]].active_tab, Some(new_one));
    assert_eq!(
        ws.panes[&panes[1]]
            .tabs
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        [new_two, new_three]
    );
    assert_eq!(ws.panes[&c].active_tab, Some(four));
}

#[test]
fn missing_neighbor_uses_the_remaining_pane_without_replacing_newer_layout() {
    let (mut d, _) = dispatcher();
    let (ws, a) = create_ws(&mut d, "one");
    let (b, _) = split_empty(&mut d, a, SplitDirection::Vertical);
    let (tab, _) = create_terminal_tab(&mut d, b);
    close(&mut d, tab);
    let (c, _) = split_empty(&mut d, a, SplitDirection::Horizontal);
    d.dispatch(Command::ClosePane { pane: a }).unwrap();
    let (new, _) = reopen(&mut d);
    let ws = d.state().workspace(ws).unwrap();
    assert_eq!(ws.layout.leaves(), [c]);
    assert_eq!(ws.panes[&c].active_tab, Some(new));
}

#[test]
fn viewers_reopen_without_pty_and_keep_their_last_location() {
    let (mut d, host) = dispatcher();
    let (ws, pane) = create_ws(&mut d, "one");
    for spec in [
        NewTab::MarkdownViewer {
            path: "/work/a.md".into(),
        },
        NewTab::TextViewer {
            path: "/work/a.rs".into(),
        },
        NewTab::ChangesViewer {
            path: Some("/work".into()),
        },
        NewTab::FolderBrowser {
            path: Some("/work".into()),
        },
        NewTab::ImageViewer {
            path: "/work/a.png".into(),
        },
        NewTab::Browser {
            url: "https://example.com/a#b".into(),
        },
    ] {
        let scroll = matches!(
            spec,
            NewTab::MarkdownViewer { .. } | NewTab::TextViewer { .. }
        );
        let tab = create_viewer_tab(&mut d, pane, spec);
        if scroll {
            d.dispatch(Command::SetViewerScroll {
                tab,
                scroll_top: 90.5,
            })
            .unwrap();
        }
        let old = d.state().workspace(ws).unwrap().panes[&pane]
            .tabs
            .last()
            .unwrap()
            .kind
            .clone();
        close(&mut d, tab);
        assert!(d.closed_terminal_workspace().is_none());
        assert_eq!(reopen(&mut d).1, None);
        assert_eq!(
            d.state().workspace(ws).unwrap().panes[&pane]
                .tabs
                .last()
                .unwrap()
                .kind,
            old
        );
    }
    assert!(host.spawns().is_empty());
    assert!(host.releases().is_empty());
}

#[test]
fn history_is_bounded_in_memory_and_drops_closed_workspaces() {
    let (mut d, host) = dispatcher();
    let (ws, pane) = create_ws(&mut d, "one");
    for i in 0..12 {
        let tab = create_viewer_tab(
            &mut d,
            pane,
            NewTab::TextViewer {
                path: format!("/work/{i}"),
            },
        );
        close(&mut d, tab);
    }
    let (other, second) = create_ws(&mut d, "two");
    let (tab, _) = create_terminal_tab(&mut d, second);
    close(&mut d, tab);
    d.dispatch(Command::CloseWorkspace { workspace: other })
        .unwrap();
    let mut restored = Dispatcher::adopt(d.state().clone(), Box::new(host));
    assert_eq!(
        restored.dispatch(Command::ReopenClosedTab),
        Err(CommandError::NoClosedTab)
    );
    for i in (3..12).rev() {
        let (_, session) = reopen(&mut d);
        assert!(session.is_none());
        assert_eq!(
            d.state().workspace(ws).unwrap().panes[&pane].tabs[0].title,
            i.to_string()
        );
    }
    assert_eq!(
        d.dispatch(Command::ReopenClosedTab),
        Err(CommandError::NoClosedTab)
    );
}
