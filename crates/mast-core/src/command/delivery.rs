//! 선택한 전송만 PTY 쓰기와 대상 세션의 명시적 회신을 따로 기록한다.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{Dispatcher, TabId, WorkspaceId};
use crate::model::{TabKind, TerminalStatus};
use crate::send::{decode_send_text, SendTargetError};
use crate::session::{SessionId, SessionManager};

#[cfg(test)]
mod tests;

const CAPACITY: usize = 128;
const LIFETIME: Duration = Duration::from_secs(24 * 60 * 60);
const SEND_BUDGET: Duration = Duration::from_secs(5);
const SUBMIT_DELAY: Duration = Duration::from_millis(200);

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase", deny_unknown_fields)]
enum Request {
    Send {
        id: String,
        target: String,
        text: String,
    },
    Receipt {
        id: Option<String>,
    },
    Ack {
        id: String,
        reply: String,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Endpoint {
    workspace: WorkspaceId,
    tab: TabId,
    session: SessionId,
}

#[derive(PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
enum Delivery {
    Sending,
    Written,
    Unconfirmed,
}

struct Entry {
    id: String,
    from: Endpoint,
    to: Endpoint,
    created: Instant,
    delivery: Delivery,
    reply: Option<String>,
}

impl Entry {
    fn result(&self) -> Value {
        json!({
            "id": self.id, "from": self.from.tab, "to": self.to.tab,
            "delivery": self.delivery, "acknowledged": self.reply.is_some(), "reply": self.reply
        })
    }
}

#[derive(Default)]
pub(super) struct Receipts(VecDeque<Entry>);

type Failure = (&'static str, &'static str);
const NO_MATCH: Failure = ("no_match", "No matching running terminal in this workspace");
const NOT_FOUND: Failure = ("not_found", "No such request for this terminal session");
const INVALID: Failure = ("invalid_params", "Invalid delivery request");
const UNCONFIRMED: Failure = (
    "unconfirmed",
    "Input or Enter could not be confirmed. Check the target before resending",
);

fn endpoint(d: &Dispatcher, session: SessionId) -> Option<Endpoint> {
    let (wi, pane, index) = d.locate_session(session)?;
    let ws = &d.state().workspaces[wi];
    let tab = &ws.panes[&pane].tabs[index];
    if !matches!(
        tab.kind,
        TabKind::Terminal {
            status: TerminalStatus::Running,
            ..
        }
    ) {
        return None;
    }
    Some(Endpoint {
        workspace: ws.id,
        tab: tab.id,
        session,
    })
}

fn validate_id(id: &str) -> Result<(), Failure> {
    if id.len() == 12
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        Ok(())
    } else {
        Err(INVALID)
    }
}

impl Receipts {
    fn prune(&mut self) {
        self.0
            .retain(|r| r.delivery == Delivery::Sending || r.created.elapsed() < LIFETIME);
    }

    fn reserve(&mut self, id: &str, from: Endpoint, to: Endpoint) -> Result<(), Failure> {
        if self.0.iter().any(|r| r.id == id) {
            return Err(("duplicate", "This request ID was already used"));
        }
        if self
            .0
            .iter()
            .any(|r| r.to == to && r.delivery == Delivery::Sending)
        {
            return Err(("busy", "Another request is being written to this session"));
        }
        if self.0.len() == CAPACITY {
            let index = self
                .0
                .iter()
                .position(|r| r.delivery != Delivery::Sending)
                .ok_or(("busy", "All delivery slots are busy"))?;
            self.0.remove(index);
        }
        self.0.push_back(Entry {
            id: id.to_owned(),
            from,
            to,
            created: Instant::now(),
            delivery: Delivery::Sending,
            reply: None,
        });
        Ok(())
    }

    fn lookup(&self, caller: Endpoint, id: Option<&str>) -> Result<Value, Failure> {
        let mut own = self
            .0
            .iter()
            .rev()
            .filter(|r| r.from == caller || r.to == caller);
        if let Some(id) = id {
            validate_id(id)?;
            return own.find(|r| r.id == id).map(Entry::result).ok_or(NOT_FOUND);
        }
        Ok(json!({"receipts": own.map(Entry::result).collect::<Vec<_>>()}))
    }
}

impl Dispatcher {
    fn acknowledge(&mut self, caller: Endpoint, id: &str, reply: String) -> Result<Value, Failure> {
        validate_id(id)?;
        if reply.len() > 1024 || reply.chars().any(char::is_control) {
            return Err(INVALID);
        }
        let index = self
            .receipts
            .0
            .iter()
            .position(|r| r.id == id && r.to == caller)
            .ok_or(NOT_FOUND)?;
        let sender = self.receipts.0[index].from;
        if endpoint(self, sender.session) != Some(sender) {
            return Err(("sender_closed", "The requesting terminal session ended"));
        }
        let entry = &mut self.receipts.0[index];
        if entry.delivery == Delivery::Sending {
            return Err(("busy", "The request is still being written"));
        }
        if let Some(previous) = &entry.reply {
            if *previous != reply {
                return Err((
                    "already_acknowledged",
                    "This request already has a different reply",
                ));
            }
        } else {
            entry.reply = Some(reply);
        }
        Ok(entry.result())
    }
}

fn execute(
    dispatcher: &Mutex<Dispatcher>,
    requester: SessionId,
    request: Request,
    submit: impl FnOnce(Endpoint, Endpoint, &[u8]) -> Result<(), Failure>,
) -> Result<Value, Failure> {
    let mut d = dispatcher.lock().unwrap();
    let from = endpoint(&d, requester).ok_or(NO_MATCH)?;
    d.receipts.prune();
    let (id, target, text) = match request {
        Request::Receipt { id } => return d.receipts.lookup(from, id.as_deref()),
        Request::Ack { id, reply } => return d.acknowledge(from, &id, reply),
        Request::Send { id, target, text } => (id, target, text),
    };
    validate_id(&id)?;
    if target.trim().is_empty()
        || target.chars().any(char::is_control)
        || target.contains(';')
        || (target.starts_with('#') && super::queries::parse_tab_id_target(&target).is_none())
        || text.trim().is_empty()
        || text.len() > 24 * 1024
        || text.chars().any(char::is_control)
    {
        return Err(INVALID);
    }
    let session = d
        .resolve_send_target(requester, &target)
        .map_err(|error| match error {
            SendTargetError::NoMatch => NO_MATCH,
            SendTargetError::Ambiguous { .. } => {
                ("ambiguous", "More than one tab matches. Use a tab ID")
            }
        })?;
    let to = endpoint(&d, session).ok_or(NO_MATCH)?;
    d.receipts.reserve(&id, from, to)?;
    drop(d);

    // 안내는 같은 줄의 일반 텍스트다. 회신이나 재전송을 자동으로 입력하지 않는다.
    let message = format!("[mast request {id} from tab {}. Reply with mast ack {id} followed by an optional result] {text}", from.tab.0);
    let result = submit(from, to, message.as_bytes());
    let mut d = dispatcher.lock().unwrap();
    // 쓰기 전에 대상이 사라지거나 기한이 끝난 경우 회신을 기다릴 요청 자체가 없다.
    if let Err(error) = result {
        if error != UNCONFIRMED {
            d.receipts.0.retain(|r| r.id != id);
            return Err(error);
        }
    }
    let entry = d
        .receipts
        .0
        .iter_mut()
        .find(|r| r.id == id)
        .expect("전송 중인 항목은 제거하지 않는다");
    entry.delivery = if result.is_ok() {
        Delivery::Written
    } else {
        Delivery::Unconfirmed
    };
    result.map(|()| entry.result())
}

pub fn answer(
    dispatcher: &Mutex<Dispatcher>,
    sessions: &SessionManager,
    requester: SessionId,
    payload: &str,
    received: Instant,
) -> String {
    let request = decode_send_text(payload)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or(INVALID);
    let result = request.and_then(|request| {
        execute(dispatcher, requester, request, |from, to, body| {
            let session = sessions.get(to.session).ok_or(NO_MATCH)?;
            if received.elapsed() >= SEND_BUDGET {
                return Err(("timeout", "The request expired before delivery"));
            }
            let sequence = session.write_after(body, None).map_err(|_| UNCONFIRMED)?;
            // 터미널이 붙여넣기와 Enter를 구분하는 기존 send의 간격을 유지한다.
            std::thread::sleep(SUBMIT_DELAY);
            {
                let d = dispatcher.lock().unwrap();
                if received.elapsed() >= SEND_BUDGET
                    || endpoint(&d, from.session) != Some(from)
                    || endpoint(&d, to.session) != Some(to)
                {
                    return Err(UNCONFIRMED);
                }
            }
            session
                .write_after(b"\r", Some(sequence))
                .map(|_| ())
                .map_err(|_| UNCONFIRMED)
        })
    });
    match result {
        Ok(value) => json!({"result":value}),
        Err((code, message)) => json!({"error":{"code":code,"message":message}}),
    }
    .to_string()
}
