//! Messages between the keeper and the first process inside, over a socket.
use rustix::net::{
    RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, SendAncillaryBuffer,
    SendAncillaryMessage, SendFlags, recvmsg, sendmsg,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    io::{self, IoSlice, IoSliceMut, Read, Write},
    mem::MaybeUninit,
    os::{
        fd::{BorrowedFd, OwnedFd},
        unix::net::UnixStream,
    },
};

use crate::spec::Output;

/// No honest message comes close to this.
const MAX_MESSAGE: usize = 16 << 20;

#[derive(Serialize, Deserialize)]
pub enum ToInit {
    /// Comes with two descriptors: `cgroup.procs` and the command text.
    Start {
        id: String,
    },
    Peek {
        id: String,
    },
}

#[derive(Serialize, Deserialize)]
pub enum FromInit {
    Ready(Facts),
    NotStarted {
        id: String,
        reason: String,
    },
    Peeked {
        id: String,
        output: Output,
    },
    Ended {
        id: String,
        exit: i32,
        output: Output,
    },
}

/// What the first process found about its own containment.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    /// Lines of `/proc/self/status`.
    pub seccomp: String,
    pub no_new_privileges: String,
    pub capabilities: Vec<String>,
    pub interfaces: Vec<String>,
    pub process: u32,
}

impl Facts {
    pub fn contained(&self) -> bool {
        let none = |set: &String| !set.is_empty() && set.bytes().all(|digit| digit == b'0');
        self.seccomp == "2"
            && self.no_new_privileges == "1"
            && self.capabilities.iter().all(none)
            && self.process == 1
            && self.interfaces == ["lo"]
    }
}

pub fn send(mut to: &UnixStream, message: &impl Serialize, fds: &[BorrowedFd]) -> io::Result<()> {
    let body = serde_json::to_vec(message)?;
    let length = u32::try_from(body.len()).map_err(io::Error::other)?;
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(fds)) {
        return Err(io::Error::other("too many descriptors"));
    }
    let header = length.to_be_bytes();
    let sent = sendmsg(
        to,
        &[IoSlice::new(&header)],
        &mut control,
        SendFlags::NOSIGNAL,
    )?;
    to.write_all(&header[sent..])?;
    to.write_all(&body)
}

pub fn receive<T: DeserializeOwned>(mut from: &UnixStream) -> io::Result<(T, Vec<OwnedFd>)> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(2))];
    let mut control = RecvAncillaryBuffer::new(&mut space);
    let mut header = [0; 4];
    let got = recvmsg(
        from,
        &mut [IoSliceMut::new(&mut header)],
        &mut control,
        RecvFlags::CMSG_CLOEXEC,
    )?
    .bytes;
    if got == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut fds = Vec::new();
    for message in control.drain() {
        if let RecvAncillaryMessage::ScmRights(received) = message {
            fds.extend(received);
        }
    }
    from.read_exact(&mut header[got..])?;
    let length = u32::from_be_bytes(header) as usize;
    if length > MAX_MESSAGE {
        return Err(io::Error::other("message too long"));
    }
    let mut body = vec![0; length];
    from.read_exact(&mut body)?;
    Ok((serde_json::from_slice(&body)?, fds))
}
