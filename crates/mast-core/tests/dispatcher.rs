//! golden fixture round-trip 검증 (10단계 계획 0-7).
//!
//! `fixtures/stage10-*.json` 은 프론트(vitest)와 **공유하는 직렬화 계약**이다 —
//! 같은 파일을 cargo test 는 serde round-trip 으로, vitest 는 TS 타입 파싱으로
//! 소비해 양쪽 표류를 막는다. Rust 단독 round-trip 은 계약 검증으로 무효
//! (fixture 파일이 기준).

use mast_core::command::{
    Command, CommandError, CommandOutput, LayoutInfo, NewTab, Placement, ViewerSpec,
};
use mast_core::model::{AppState, PaneId, SplitId, TabId, WorkspaceId};
use mast_core::presentation::{open_viewer, Kind};
use serde::{Deserialize, Serialize};

fn read_fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("fixture {} 읽기 실패: {e}", path.display()))
}

/// `StateSnapshot` 은 borrow 라 Deserialize 가 없다 — 검증용 owned 대응물.
/// 직렬화 형태(camelCase 키)는 동일해야 한다.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct OwnedSnapshot {
    revision: u64,
    state: AppState,
}

#[test]
fn snapshot_fixture_round_trips() {
    let text = read_fixture("stage10-snapshot.json");
    let original: serde_json::Value = serde_json::from_str(&text).unwrap();
    let parsed: OwnedSnapshot = serde_json::from_str(&text).unwrap();

    // fixture → 타입 → JSON 재직렬화가 원본과 일치해야 계약 성립 (키 이름·null
    // 필드·맵 키 문자열화까지 전부 검증된다).
    let reserialized = serde_json::to_value(&parsed).unwrap();
    assert_eq!(original, reserialized);

    // 스냅샷 revision 은 상태 revision 의 복제다.
    assert_eq!(parsed.revision, parsed.state.revision);

    // 대표 상태의 모델 불변식도 성립해야 한다.
    for ws in &parsed.state.workspaces {
        ws.debug_assert_invariants();
    }
}

#[test]
fn empty_snapshot_fixture_round_trips() {
    // 마지막 워크스페이스가 닫힌 도달 가능 상태 — activeWorkspace null 이
    // TS 타입에서 nullable 로 잡히는지 vitest 쪽에서도 같은 파일로 검증한다.
    let text = read_fixture("stage10-snapshot-empty.json");
    let original: serde_json::Value = serde_json::from_str(&text).unwrap();
    let parsed: OwnedSnapshot = serde_json::from_str(&text).unwrap();
    assert_eq!(original, serde_json::to_value(&parsed).unwrap());
    assert!(parsed.state.workspaces.is_empty());
    assert_eq!(parsed.state.active_workspace, None);
}

#[test]
fn outputs_fixture_matches_serialization() {
    // dispatch 응답 표면(dev 훅·MCP 가 물릴 CommandOutput/CommandError JSON)도
    // fixture 로 잠근다. 두 타입은 Serialize 전용이므로 "타입 → JSON == fixture"
    // 단방향만 검증한다 (round-trip 불가).
    let text = read_fixture("stage10-outputs.json");
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();

    // 전 CommandOutput variant 1개씩 (4종) + 뷰어 탭 생성 3종(session null —
    // 21단계) — variant 추가 시 fixture 도 갱신할 것.
    let outputs = vec![
        CommandOutput::WorkspaceCreated {
            workspace: WorkspaceId(1),
            pane: PaneId(2),
            tab: Some(TabId(3)),
            session: Some(11),
        },
        CommandOutput::PaneCreated {
            pane: PaneId(9),
            split: SplitId(12),
            tab: Some(TabId(13)),
            session: Some(11),
        },
        CommandOutput::TabCreated {
            tab: TabId(4),
            session: Some(11),
        },
        CommandOutput::Done,
        CommandOutput::WorkspaceCreated {
            workspace: WorkspaceId(20),
            pane: PaneId(21),
            tab: Some(TabId(22)),
            session: None,
        },
        CommandOutput::PaneCreated {
            pane: PaneId(23),
            split: SplitId(24),
            tab: Some(TabId(25)),
            session: None,
        },
        CommandOutput::TabCreated {
            tab: TabId(26),
            session: None,
        },
        CommandOutput::TabReopened {
            tab: TabId(27),
            session: Some(12),
            resume: Some("codex resume abc".into()),
        },
    ];
    let errors = vec![
        CommandError::UnknownTarget {
            target: "pane 99".to_string(),
        },
        CommandError::LastPane,
        CommandError::SpawnFailed {
            message: "wsl.exe: program not found".to_string(),
        },
        CommandError::InvalidRatio { ratio: 1.5 },
        CommandError::KindMismatch { tab: TabId(7) },
        CommandError::InvalidPath {
            message: "path must be absolute: \"code/mast\"".to_string(),
        },
        CommandError::InvalidScroll { value: -1.0 },
        CommandError::InvalidName {
            message: "workspace name must not be empty or whitespace only".to_string(),
        },
        CommandError::NoClosedTab,
    ];

    let expected = serde_json::json!({ "outputs": outputs, "errors": errors });
    assert_eq!(fixture, expected);
}

#[test]
fn commands_fixture_round_trips() {
    let text = read_fixture("stage10-commands.json");
    let original: serde_json::Value = serde_json::from_str(&text).unwrap();
    let parsed: Vec<Command> = serde_json::from_str(&text).unwrap();

    // 각 Command + 뷰어 NewTab 4종을 실은 createTab 4개
    // (21단계 + 이미지 뷰어) + createWorkspace 의 tab 필드 누락 하위호환 형태 1개 +
    // moveWorkspace 의 before 두 형태 중 나머지 하나(null = 맨 뒤) + moveTab 의 두 형태 —
    // variant 추가 시 fixture 도 갱신할 것 (새 variant 는 뒤에 덧붙인다:
    // 앞에 끼우면 아래 인덱스 단언이 전부 밀린다).
    assert_eq!(parsed.len(), 23);
    assert_eq!(parsed[22], Command::ReopenClosedTab);

    // 뷰어 NewTab 잠금 (21단계): folderBrowser 의 path 는 nullable(= 워크스페이스
    // root_path 상속), textViewer·markdownViewer 는 필수다.
    assert!(
        matches!(
            &parsed[12],
            Command::CreateTab {
                tab: NewTab::FolderBrowser { path: None },
                ..
            }
        ),
        "folderBrowser 엔트리: {:?}",
        parsed[12]
    );
    assert!(
        matches!(
            &parsed[13],
            Command::CreateTab {
                tab: NewTab::TextViewer { .. },
                ..
            }
        ),
        "textViewer 엔트리: {:?}",
        parsed[13]
    );
    assert!(
        matches!(
            &parsed[14],
            Command::CreateTab {
                tab: NewTab::MarkdownViewer { .. },
                ..
            }
        ),
        "markdownViewer 엔트리: {:?}",
        parsed[14]
    );

    // 하위호환 잠금 (계획 13-D1): tab 필드가 없는 JSON 은 tab: None 으로
    // 파싱된다 — 13단계 이전 클라이언트의 createWorkspace 형태.
    assert!(
        matches!(&parsed[15], Command::CreateWorkspace { tab: None, .. }),
        "compat 엔트리가 tab: None 으로 파싱돼야 함: {:?}",
        parsed[15]
    );

    // 이름 변경 (F2 사이드바 인라인 편집) — workspace + name 두 필드뿐이다.
    assert!(
        matches!(
            &parsed[16],
            Command::RenameWorkspace {
                workspace: WorkspaceId(1),
                name,
            } if name == "mast (renamed)"
        ),
        "renameWorkspace 엔트리: {:?}",
        parsed[16]
    );

    // 탭 재배치의 두 형태 — 이웃 앞으로, 그리고 pane 맨 뒤로(before = null).
    assert_eq!(
        parsed[19],
        Command::MoveTab {
            tab: TabId(3),
            pane: PaneId(2),
            before: Some(TabId(4)),
        }
    );
    assert_eq!(
        parsed[20],
        Command::MoveTab {
            tab: TabId(3),
            pane: PaneId(2),
            before: None,
        }
    );

    // 맨 뒤 imageViewer NewTab — path 필수 (textViewer 와 같은 형태).
    assert!(
        matches!(
            &parsed[21],
            Command::CreateTab {
                tab: NewTab::ImageViewer { .. },
                ..
            }
        ),
        "imageViewer 엔트리: {:?}",
        parsed[21]
    );

    // 재직렬화는 None 을 "tab": null 로 명시하므로, 원본의 compat 엔트리에
    // "tab": null 을 보충한 형태와 비교한다 (그 외 전 엔트리는 strict
    // round-trip).
    let mut expected = original.clone();
    expected[15]
        .as_object_mut()
        .unwrap()
        .insert("tab".to_string(), serde_json::Value::Null);
    let reserialized = serde_json::to_value(&parsed).unwrap();
    assert_eq!(expected, reserialized);
}

#[test]
fn agent_file_open_fixture_round_trips() {
    // 뷰어 표시 계약(PresentViewer·ViewerSpec·Placement·응답·layout)을 잠근다.
    // 명령·자리·뷰어 명세·layout 은 역직렬화 후 같은 JSON 이 나와야 한다. 응답
    // (CommandOutput)은 Serialize 전용이라 만든 값의 직렬화를 fixture 와 비교한다.
    let text = read_fixture("agent-file-open.json");
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();

    let command: Command = serde_json::from_value(fixture["presentViewer"].clone()).unwrap();
    assert!(matches!(
        command,
        Command::PresentViewer {
            placement: Placement::Default,
            ..
        }
    ));
    assert_eq!(serde_json::to_value(&command).unwrap(), fixture["presentViewer"]);

    let placements: Vec<Placement> = serde_json::from_value(fixture["placements"].clone()).unwrap();
    assert_eq!(placements.len(), 3);
    assert_eq!(serde_json::to_value(&placements).unwrap(), fixture["placements"]);

    let viewers: Vec<ViewerSpec> = serde_json::from_value(fixture["viewers"].clone()).unwrap();
    assert_eq!(viewers.len(), 5);
    assert_eq!(serde_json::to_value(&viewers).unwrap(), fixture["viewers"]);

    let presented = CommandOutput::ViewerPresented {
        workspace: WorkspaceId(1),
        pane: PaneId(9),
        tab: TabId(16),
        active: true,
    };
    assert_eq!(serde_json::to_value(&presented).unwrap(), fixture["viewerPresented"]);

    let layout: LayoutInfo = serde_json::from_value(fixture["layout"].clone()).unwrap();
    assert_eq!(serde_json::to_value(&layout).unwrap(), fixture["layout"]);
    assert_eq!(layout.focused, Some(PaneId(3)));
    assert_ne!(Some(layout.self_pane), layout.focused);
}

#[test]
fn image_branch_fixture_matches_open_viewer() {
    // 확장자 분기표는 TypeScript 의 `viewerTabForPath` 테스트와 **같은 표**를 읽는다.
    // `open` 은 `mast open`(Rust)의 기대, `folder` 는 폴더 뷰(TypeScript)의 기대다 —
    // `.markdown` 은 두 진입점의 의도된 차이다 (mast open 은 text).
    let text = read_fixture("agent-file-open.json");
    let fixture: serde_json::Value = serde_json::from_str(&text).unwrap();
    let cases = fixture["imageBranch"].as_array().unwrap();
    assert!(cases.len() >= 15);

    for case in cases {
        let path = case["path"].as_str().unwrap();
        let kind = match case["kind"].as_str().unwrap() {
            "file" => Kind::File,
            "directory" => Kind::Directory,
            other => panic!("unknown kind {other}"),
        };
        let expected = case["open"].as_str().unwrap();
        let viewer = open_viewer(path, kind).unwrap();
        assert_eq!(
            serde_json::to_value(&viewer).unwrap()["type"],
            serde_json::Value::String(expected.into()),
            "{path}"
        );
    }
}
