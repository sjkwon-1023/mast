use super::*;
use crate::command::{Command, CommandOutput, NewTab, SessionEvent, SessionHost, ShellSpawnReq};
use std::sync::atomic::{AtomicU32, Ordering};

const ID: &str = "123abc456def";

struct Host(AtomicU32);

impl SessionHost for Host {
    fn spawn_shell(&self, _: ShellSpawnReq) -> anyhow::Result<SessionId> {
        Ok(self.0.fetch_add(1, Ordering::Relaxed))
    }
    fn kill(&self, _: SessionId) {}
}

fn fixture() -> Mutex<Dispatcher> {
    let mut d = Dispatcher::new(Box::new(Host(AtomicU32::new(1))));
    for count in [3, 1] {
        let CommandOutput::WorkspaceCreated { pane, .. } = d
            .dispatch(Command::CreateWorkspace {
                name: "test".into(),
                root_path: None,
                distro: None,
                tab: None,
            })
            .unwrap()
        else {
            panic!()
        };
        for _ in 0..count {
            d.dispatch(Command::CreateTab {
                pane,
                tab: NewTab::Terminal { cwd: None },
            })
            .unwrap();
        }
    }
    Mutex::new(d)
}

fn send(id: &str, target: &str) -> Request {
    Request::Send {
        id: id.into(),
        target: target.into(),
        text: "리뷰 부탁해요".into(),
    }
}

fn ack(reply: &str) -> Request {
    Request::Ack {
        id: ID.into(),
        reply: reply.into(),
    }
}

fn query() -> Request {
    Request::Receipt {
        id: Some(ID.to_owned()),
    }
}

fn no_write(d: &Mutex<Dispatcher>, session: SessionId, req: Request) -> Result<Value, Failure> {
    execute(d, session, req, |_, _, _| panic!("터미널에 입력하면 안 됨"))
}

#[test]
fn receipt_is_not_an_ack_and_never_publishes_the_request_or_reply() {
    let d = fixture();
    let before = serde_json::to_value(d.lock().unwrap().snapshot()).unwrap();
    let sent = execute(&d, 1, send(ID, "#4"), |from, to, body| {
        assert_eq!((from.session, to.session), (1, 2));
        let body = std::str::from_utf8(body).unwrap();
        assert!(body.contains("mast ack 123abc456def"));
        assert!(body.ends_with("리뷰 부탁해요"));
        assert!(!body.chars().any(char::is_control));
        assert_eq!(no_write(&d, 1, query()).unwrap()["delivery"], "sending");
        assert_eq!(no_write(&d, 2, ack("premature")).unwrap_err().0, "busy");
        assert_eq!(
            no_write(&d, 3, send("aaaaaaaaaaaa", "#4")).unwrap_err().0,
            "busy"
        );
        Ok(())
    })
    .unwrap();
    assert_eq!(
        sent,
        json!({"id":ID, "from":3, "to":4, "delivery":"written", "acknowledged":false, "reply":null})
    );
    assert_eq!(no_write(&d, 1, query()).unwrap(), sent);
    assert_eq!(no_write(&d, 2, query()).unwrap(), sent);
    assert_eq!(no_write(&d, 1, send(ID, "#4")).unwrap_err().0, "duplicate");
    for session in [1, 3, 4] {
        assert_eq!(no_write(&d, session, ack("other")).unwrap_err(), NOT_FOUND);
    }
    let later = no_write(&d, 2, ack("검토 완료")).unwrap();
    assert_eq!(later["acknowledged"], true);
    assert_eq!(later["reply"], "검토 완료");
    assert_eq!(no_write(&d, 2, ack("검토 완료")).unwrap(), later);
    assert_eq!(
        no_write(&d, 2, ack("overwrite")).unwrap_err().0,
        "already_acknowledged"
    );
    assert_eq!(no_write(&d, 1, query()).unwrap(), later);
    assert_eq!(
        no_write(&d, 1, Request::Receipt { id: None }).unwrap(),
        json!({"receipts":[later]})
    );
    assert_eq!(
        serde_json::to_value(d.lock().unwrap().snapshot()).unwrap(),
        before
    );
}

#[test]
fn requester_target_and_read_access_are_local_to_the_exact_sessions() {
    let d = fixture();
    for target in ["#3", "#8", "#999"] {
        assert_eq!(no_write(&d, 1, send(ID, target)).unwrap_err(), NO_MATCH);
    }
    assert_eq!(
        no_write(&d, 1, send(ID, "term")).unwrap_err().0,
        "ambiguous"
    );
    assert_eq!(no_write(&d, 77, send(ID, "#4")).unwrap_err(), NO_MATCH);
    execute(&d, 1, send(ID, "#4"), |_, _, _| Ok(())).unwrap();
    for unrelated in [3, 4] {
        assert_eq!(no_write(&d, unrelated, query()).unwrap_err(), NOT_FOUND);
        assert_eq!(
            no_write(&d, unrelated, Request::Receipt { id: None }).unwrap(),
            json!({"receipts":[]})
        );
    }
    let restarted = {
        let mut d = d.lock().unwrap();
        d.apply_event(SessionEvent::SessionExited {
            session: 2,
            code: Some(0),
            ended_at_ms: 1,
        });
        d.respawn_tab(TabId(4)).unwrap()
    };
    assert_eq!(no_write(&d, 2, ack("stale")).unwrap_err(), NO_MATCH);
    assert_eq!(no_write(&d, restarted, ack("new")).unwrap_err(), NOT_FOUND);
    assert_eq!(no_write(&d, restarted, query()).unwrap_err(), NOT_FOUND);
    assert_eq!(no_write(&d, 1, query()).unwrap()["acknowledged"], false);
}

#[test]
fn a_task_never_started_has_no_receipt_and_a_dead_sender_cannot_receive_replies() {
    let d = fixture();
    assert_eq!(
        execute(&d, 1, send(ID, "#4"), |_, _, _| Err(NO_MATCH)).unwrap_err(),
        NO_MATCH
    );
    assert_eq!(no_write(&d, 1, query()).unwrap_err(), NOT_FOUND);
    execute(&d, 1, send(ID, "#4"), |_, _, _| Ok(())).unwrap();
    let new_sender = {
        let mut d = d.lock().unwrap();
        d.apply_event(SessionEvent::SessionExited {
            session: 1,
            code: None,
            ended_at_ms: 2,
        });
        d.respawn_tab(TabId(3)).unwrap()
    };
    assert_eq!(
        no_write(&d, 2, ack("reply")).unwrap_err().0,
        "sender_closed"
    );
    assert_eq!(no_write(&d, new_sender, query()).unwrap_err(), NOT_FOUND);
}

#[test]
fn uncertain_submission_is_visible_but_does_not_claim_delivery_or_retry() {
    let d = fixture();
    assert_eq!(
        execute(&d, 1, send(ID, "#4"), |_, _, _| Err(UNCONFIRMED)).unwrap_err(),
        UNCONFIRMED
    );
    let status = no_write(&d, 1, query()).unwrap();
    assert_eq!(status["delivery"], "unconfirmed");
    assert_eq!(status["acknowledged"], false);
    assert_eq!(no_write(&d, 1, send(ID, "#4")).unwrap_err().0, "duplicate");
    let explicit = no_write(&d, 2, ack("")).unwrap();
    assert_eq!(explicit["acknowledged"], true);
    assert_eq!(explicit["delivery"], "unconfirmed");
}

#[test]
fn invalid_payloads_are_rejected_before_writing() {
    let d = fixture();
    for target in ["", " ", "#", "#4x", "t;bad", "\u{1b}"] {
        assert_eq!(no_write(&d, 1, send(ID, target)).unwrap_err(), INVALID);
    }
    for id in ["", "xyz", "abc00011122;", "1234567890ab1"] {
        assert_eq!(no_write(&d, 1, send(id, "#4")).unwrap_err(), INVALID);
    }
    for text in [
        " ".into(),
        "a\rwhoami".into(),
        "x\nnext".into(),
        "x".repeat(24577),
    ] {
        let req = Request::Send {
            id: ID.into(),
            target: "#4".into(),
            text,
        };
        assert_eq!(no_write(&d, 1, req).unwrap_err(), INVALID);
    }
    for reply in ["\x1b[2J", &"가".repeat(342)] {
        assert_eq!(no_write(&d, 2, ack(reply)).unwrap_err(), INVALID);
    }
    let manager = SessionManager::new();
    for payload in ["not base64", "e30="] {
        let result: Value =
            serde_json::from_str(&answer(&d, &manager, 1, payload, Instant::now())).unwrap();
        assert_eq!(result["error"]["code"], "invalid_params");
    }
}

#[test]
fn old_entries_expire_and_capacity_never_evicts_a_pending_write() {
    let d = fixture();
    execute(&d, 1, send(ID, "#4"), |_, _, _| {
        for i in 0..=CAPACITY {
            execute(&d, 1, send(&format!("{i:012x}"), "#5"), |_, _, _| Ok(())).unwrap();
        }
        Ok(())
    })
    .unwrap();
    let items = no_write(&d, 1, Request::Receipt { id: None }).unwrap();
    let list = items["receipts"].as_array().unwrap();
    assert_eq!(list.len(), CAPACITY);
    assert_eq!(list.last().unwrap()["id"], ID);
    assert_eq!(list[0]["id"], format!("{CAPACITY:012x}"));
    d.lock().unwrap().receipts.0.front_mut().unwrap().created -= LIFETIME;
    assert_eq!(no_write(&d, 1, query()).unwrap_err(), NOT_FOUND);
}
