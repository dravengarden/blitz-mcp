//! Frame protocol between the core and a peer (host or sandbox).
//!
//! Wire: 4-byte big-endian length, then a JSON body. Every frame carries the
//! run generation, the sender's role and an HMAC-SHA256 over the body computed
//! with the secret for that direction. [`Channel`] holds the receiver-side
//! state: call IDs are never reused, chunks are contiguous per call, a call
//! has exactly one terminal transition, and anything late is rejected and
//! counted.

use std::collections::BTreeMap;

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

pub const MAX_FRAME_BYTES: usize = 1 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Role {
    Host,
    Sandbox,
}

/// Message types and which role may send them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Body {
    /// Sandbox → core: call a broker binding.
    Call { call: u64, operation: String },
    /// Host → core: a result chunk of a call.
    Chunk { call: u64, seq: u64, data: Vec<u8> },
    /// Host → core: end of a call with the number of chunks sent.
    End { call: u64, count: u64 },
    /// Host → core: handler failed.
    Fail { call: u64, code: String },
}

impl Body {
    fn allowed_from(&self, role: Role) -> bool {
        matches!(
            (self, role),
            (Body::Call { .. }, Role::Sandbox)
                | (
                    Body::Chunk { .. } | Body::End { .. } | Body::Fail { .. },
                    Role::Host
                )
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub generation: u64,
    pub role: Role,
    pub body: Body,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Oversize,
    BadAuth,
    WrongRole,
    StaleGeneration,
    UnknownCall,
    Late,
    Duplicate,
    OutOfOrder,
    Incomplete,
    IdReuse,
    Capacity,
}

/// Outcome of delivering a frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Accepted,
    /// A call ended completely; its contiguous payload is released.
    Released {
        call: u64,
        data: Vec<u8>,
    },
    Failed {
        call: u64,
        code: String,
    },
}

type HmacSha256 = Hmac<Sha256>;

/// Per-direction secrets of one run.
#[derive(Clone)]
pub struct Secrets {
    pub host: Vec<u8>,
    pub sandbox: Vec<u8>,
}

impl Secrets {
    fn for_role(&self, role: Role) -> &[u8] {
        match role {
            Role::Host => &self.host,
            Role::Sandbox => &self.sandbox,
        }
    }
}

pub fn mac(secret: &[u8], body: &[u8]) -> [u8; 32] {
    let mut m =
        <HmacSha256 as KeyInit>::new_from_slice(secret).expect("hmac accepts any key length");
    m.update(body);
    m.finalize().into_bytes().into()
}

#[derive(Debug)]
enum CallState {
    Open { next_seq: u64, data: Vec<u8> },
    Done,
}

/// Receiver-side state for one run generation.
pub struct Channel {
    generation: u64,
    secrets: Secrets,
    max_inflight: usize,
    next_call: u64,
    calls: BTreeMap<u64, CallState>,
    /// Count of rejected frames that matter for audits (late, stale, unknown).
    pub recorded: u64,
}

impl Channel {
    pub fn new(generation: u64, secrets: Secrets, max_inflight: usize) -> Self {
        Self {
            generation,
            secrets,
            max_inflight,
            next_call: 1,
            calls: BTreeMap::new(),
            recorded: 0,
        }
    }

    /// Check the length prefix before allocating the body.
    pub fn check_length(len: u32) -> Result<usize, Refusal> {
        let len = len as usize;
        if len > MAX_FRAME_BYTES {
            Err(Refusal::Oversize)
        } else {
            Ok(len)
        }
    }

    /// Issue a fresh call id (ids are never reused within this channel).
    pub fn open(&mut self) -> Result<u64, Refusal> {
        let inflight = self
            .calls
            .values()
            .filter(|c| matches!(c, CallState::Open { .. }))
            .count();
        if inflight >= self.max_inflight {
            return Err(Refusal::Capacity);
        }
        let id = self.next_call;
        self.next_call += 1;
        self.calls.insert(
            id,
            CallState::Open {
                next_seq: 0,
                data: Vec::new(),
            },
        );
        Ok(id)
    }

    /// Register a call id proposed by the sandbox; reuse is refused.
    pub fn open_as(&mut self, id: u64) -> Result<(), Refusal> {
        if self.calls.contains_key(&id) || id < self.next_call {
            return Err(Refusal::IdReuse);
        }
        let inflight = self
            .calls
            .values()
            .filter(|c| matches!(c, CallState::Open { .. }))
            .count();
        if inflight >= self.max_inflight {
            return Err(Refusal::Capacity);
        }
        self.next_call = id + 1;
        self.calls.insert(
            id,
            CallState::Open {
                next_seq: 0,
                data: Vec::new(),
            },
        );
        Ok(())
    }

    /// Cancel a call: its terminal transition happens now.
    pub fn cancel(&mut self, call: u64) -> bool {
        match self.calls.get_mut(&call) {
            Some(state @ CallState::Open { .. }) => {
                *state = CallState::Done;
                true
            }
            _ => false,
        }
    }

    /// Peer disconnected: every open call terminates.
    pub fn disconnect(&mut self) {
        for state in self.calls.values_mut() {
            *state = CallState::Done;
        }
    }

    /// Deliver an authenticated frame. `body_bytes` is the exact wire body the
    /// `tag` was computed over.
    pub fn deliver(
        &mut self,
        frame: Frame,
        body_bytes: &[u8],
        tag: &[u8; 32],
    ) -> Result<Event, Refusal> {
        let expected = mac(self.secrets.for_role(frame.role), body_bytes);
        if !constant_time_eq(&expected, tag) {
            return Err(Refusal::BadAuth);
        }
        if !frame.body.allowed_from(frame.role) {
            return Err(Refusal::WrongRole);
        }
        if frame.generation != self.generation {
            self.recorded += 1;
            return Err(Refusal::StaleGeneration);
        }
        match frame.body {
            Body::Call { call, .. } => self.open_as(call).map(|_| Event::Accepted),
            Body::Chunk { call, seq, data } => match self.calls.get_mut(&call) {
                None => self.record(Refusal::UnknownCall),
                Some(CallState::Done) => self.record(Refusal::Late),
                Some(CallState::Open {
                    next_seq,
                    data: buf,
                }) => {
                    if seq < *next_seq {
                        return Err(Refusal::Duplicate);
                    }
                    if seq > *next_seq {
                        return Err(Refusal::OutOfOrder);
                    }
                    *next_seq += 1;
                    buf.extend_from_slice(&data);
                    Ok(Event::Accepted)
                }
            },
            Body::End { call, count } => match self.calls.get_mut(&call) {
                None => self.record(Refusal::UnknownCall),
                Some(CallState::Done) => self.record(Refusal::Late),
                Some(state @ CallState::Open { .. }) => {
                    let CallState::Open { next_seq, data } =
                        std::mem::replace(state, CallState::Done)
                    else {
                        unreachable!()
                    };
                    if next_seq != count {
                        return Err(Refusal::Incomplete);
                    }
                    Ok(Event::Released { call, data })
                }
            },
            Body::Fail { call, code } => match self.calls.get_mut(&call) {
                None => self.record(Refusal::UnknownCall),
                Some(CallState::Done) => self.record(Refusal::Late),
                Some(state) => {
                    *state = CallState::Done;
                    Ok(Event::Failed { call, code })
                }
            },
        }
    }

    fn record(&mut self, r: Refusal) -> Result<Event, Refusal> {
        self.recorded += 1;
        Err(r)
    }
}

/// Constant-time comparison of two MAC tags.
pub fn constant_time_eq(a: &[u8; 32], b: &[u8; 32]) -> bool {
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}
