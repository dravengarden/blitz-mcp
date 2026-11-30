//! Executable runners for spec/vectors/frames/v1.json.

use blitz_core::frame::{Body, Channel, Event, Frame, Refusal, Role, Secrets, mac};

fn secrets() -> Secrets {
    Secrets {
        host: b"host-secret".to_vec(),
        sandbox: b"sandbox-secret".to_vec(),
    }
}

fn send(ch: &mut Channel, generation: u64, role: Role, body: Body) -> Result<Event, Refusal> {
    send_with(ch, generation, role, body, None)
}

fn send_with(
    ch: &mut Channel,
    generation: u64,
    role: Role,
    body: Body,
    key: Option<&[u8]>,
) -> Result<Event, Refusal> {
    let wire = format!("{generation}:{role:?}:{body:?}").into_bytes();
    let s = secrets();
    let k = key.unwrap_or(match role {
        Role::Host => &s.host,
        Role::Sandbox => &s.sandbox,
    });
    let tag = mac(k, &wire);
    ch.deliver(
        Frame {
            generation,
            role,
            body,
        },
        &wire,
        &tag,
    )
}

fn chunk(call: u64, seq: u64) -> Body {
    Body::Chunk {
        call,
        seq,
        data: vec![seq as u8],
    }
}

fn channel() -> (Channel, u64) {
    let mut ch = Channel::new(7, secrets(), 4);
    let id = ch.open().unwrap();
    (ch, id)
}

const COVERED: &[&str] = &[
    "ok",
    "missing-chunk",
    "dup-chunk",
    "late-after-cancel",
    "late-after-disconnect",
    "id-reuse",
    "stale-generation",
    "wrong-direction-secret",
    "unknown-call",
    "double-terminal",
    "oversize-length",
    "inflight-limit",
    "sandbox-sends-host-message",
    "terminal-wins-once",
];

#[test]
fn every_frame_vector_has_a_runner() {
    let doc: serde_json::Value =
        serde_json::from_str(include_str!("../../../spec/vectors/frames/v1.json")).unwrap();
    let mut ids: Vec<&str> = doc["vectors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    ids.sort();
    let mut covered = COVERED.to_vec();
    covered.sort();
    assert_eq!(ids, covered);
}

#[test]
fn ok() {
    let (mut ch, c) = channel();
    for s in 0..3 {
        assert_eq!(
            send(&mut ch, 7, Role::Host, chunk(c, s)),
            Ok(Event::Accepted)
        );
    }
    assert_eq!(
        send(&mut ch, 7, Role::Host, Body::End { call: c, count: 3 }),
        Ok(Event::Released {
            call: c,
            data: vec![0, 1, 2]
        })
    );
}

#[test]
fn missing_chunk() {
    let (mut ch, c) = channel();
    send(&mut ch, 7, Role::Host, chunk(c, 0)).unwrap();
    assert_eq!(
        send(&mut ch, 7, Role::Host, chunk(c, 2)),
        Err(Refusal::OutOfOrder)
    );
    assert_eq!(
        send(&mut ch, 7, Role::Host, Body::End { call: c, count: 3 }),
        Err(Refusal::Incomplete)
    );
}

#[test]
fn dup_chunk() {
    let (mut ch, c) = channel();
    send(&mut ch, 7, Role::Host, chunk(c, 0)).unwrap();
    send(&mut ch, 7, Role::Host, chunk(c, 1)).unwrap();
    assert_eq!(
        send(&mut ch, 7, Role::Host, chunk(c, 1)),
        Err(Refusal::Duplicate)
    );
}

#[test]
fn late_after_cancel() {
    let (mut ch, c) = channel();
    assert!(ch.cancel(c));
    assert_eq!(
        send(&mut ch, 7, Role::Host, chunk(c, 0)),
        Err(Refusal::Late)
    );
    assert_eq!(ch.recorded, 1);
}

#[test]
fn late_after_disconnect() {
    let (mut ch, c) = channel();
    ch.disconnect();
    assert_eq!(
        send(&mut ch, 7, Role::Host, Body::End { call: c, count: 0 }),
        Err(Refusal::Late)
    );
    assert_eq!(ch.recorded, 1);
}

#[test]
fn id_reuse() {
    let (mut ch, c) = channel();
    assert_eq!(
        send(
            &mut ch,
            7,
            Role::Sandbox,
            Body::Call {
                call: c,
                operation: "x.y".into()
            }
        ),
        Err(Refusal::IdReuse)
    );
    ch.cancel(c);
    assert_eq!(ch.open_as(c), Err(Refusal::IdReuse));
}

#[test]
fn stale_generation() {
    let (mut ch, c) = channel();
    assert_eq!(
        send(&mut ch, 6, Role::Host, chunk(c, 0)),
        Err(Refusal::StaleGeneration)
    );
    assert_eq!(ch.recorded, 1);
}

#[test]
fn wrong_direction_secret() {
    let (mut ch, c) = channel();
    let sandbox_key = secrets().sandbox;
    assert_eq!(
        send_with(&mut ch, 7, Role::Host, chunk(c, 0), Some(&sandbox_key)),
        Err(Refusal::BadAuth)
    );
}

#[test]
fn unknown_call() {
    let (mut ch, _) = channel();
    assert_eq!(
        send(&mut ch, 7, Role::Host, chunk(99, 0)),
        Err(Refusal::UnknownCall)
    );
    assert_eq!(ch.recorded, 1);
}

#[test]
fn double_terminal() {
    let (mut ch, c) = channel();
    send(&mut ch, 7, Role::Host, Body::End { call: c, count: 0 }).unwrap();
    assert_eq!(
        send(&mut ch, 7, Role::Host, Body::End { call: c, count: 0 }),
        Err(Refusal::Late)
    );
}

#[test]
fn oversize_length() {
    assert_eq!(Channel::check_length(u32::MAX), Err(Refusal::Oversize));
    assert!(Channel::check_length(1024).is_ok());
}

#[test]
fn inflight_limit() {
    let mut ch = Channel::new(7, secrets(), 2);
    ch.open().unwrap();
    ch.open().unwrap();
    assert_eq!(ch.open(), Err(Refusal::Capacity));
}

#[test]
fn sandbox_sends_host_message() {
    let (mut ch, c) = channel();
    assert_eq!(
        send(&mut ch, 7, Role::Sandbox, chunk(c, 0)),
        Err(Refusal::WrongRole)
    );
    assert_eq!(
        send(
            &mut ch,
            7,
            Role::Host,
            Body::Call {
                call: 50,
                operation: "x.y".into()
            }
        ),
        Err(Refusal::WrongRole)
    );
}

#[test]
fn terminal_wins_once() {
    let (mut ch, c) = channel();
    send(&mut ch, 7, Role::Host, chunk(c, 0)).unwrap();
    assert!(ch.cancel(c));
    assert_eq!(
        send(&mut ch, 7, Role::Host, Body::End { call: c, count: 1 }),
        Err(Refusal::Late)
    );
    assert!(!ch.cancel(c));
}
