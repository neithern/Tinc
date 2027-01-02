//! 客户端连接抽象（Unix Domain Socket / stdio 管道非阻塞帧读写与发送队列）。

#![allow(unsafe_code)]

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;

use winc_pty::protocol::{Decoder as PtyDecoder, FromHelper, IDLE_BUFFER, Message as PtyMessage};

use crate::protocol::{
    AttachRole, CtrlResponse, FrameDecoder, encode_ctrl_response, encode_pty_message,
};

enum ClientStream {
    Unix(UnixStream),
    Stdio,
}

/// 单个客户端待发送队列的字节上限；慢读客户端触发后断开，保护整个 daemon 不被 OOM 连带。
const MAX_CLIENT_OUTBOX_BYTES: usize = 64 << 20;

fn outbox_exceeds_limit(pending: usize) -> bool {
    pending > MAX_CLIENT_OUTBOX_BYTES
}

pub(super) struct ClientConn {
    stream: ClientStream,
    pub(super) decoder: FrameDecoder,
    pub(super) pty_decoder: PtyDecoder,
    outbox: Vec<u8>,
    out_offset: usize,
    pub(super) closed: bool,
    pub(super) default_role: AttachRole,
}

impl ClientConn {
    fn with_stream(stream: ClientStream) -> Self {
        Self {
            stream,
            decoder: FrameDecoder::default(),
            pty_decoder: PtyDecoder::default(),
            outbox: Vec::new(),
            out_offset: 0,
            closed: false,
            default_role: AttachRole::Desktop,
        }
    }

    pub(super) fn new(stream: UnixStream) -> Self {
        Self::with_stream(ClientStream::Unix(stream))
    }

    pub(super) fn new_stdio() -> Self {
        Self::with_stream(ClientStream::Stdio)
    }

    pub(super) fn is_stdio(&self) -> bool {
        matches!(self.stream, ClientStream::Stdio)
    }

    pub(super) fn read_fd(&self) -> RawFd {
        match &self.stream {
            ClientStream::Unix(s) => s.as_raw_fd(),
            ClientStream::Stdio => libc::STDIN_FILENO,
        }
    }

    pub(super) fn has_pending_write(&self) -> bool {
        self.out_offset < self.outbox.len()
    }

    pub(super) fn read_into(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.stream {
            ClientStream::Unix(s) => s.read(buf),
            ClientStream::Stdio => {
                // SAFETY: `STDIN_FILENO` 为标准输入管道，`buf` 为有效可写切片。
                let n = unsafe {
                    libc::read(libc::STDIN_FILENO, buf.as_mut_ptr().cast(), buf.len())
                };
                if n >= 0 {
                    Ok(n as usize)
                } else {
                    Err(io::Error::last_os_error())
                }
            }
        }
    }

    fn enforce_outbox_limit(&mut self) {
        if outbox_exceeds_limit(self.outbox.len().saturating_sub(self.out_offset)) {
            self.closed = true;
            self.outbox.clear();
            self.out_offset = 0;
        }
    }

    pub(super) fn queue_pty(&mut self, msg: &FromHelper) {
        if self.closed {
            return;
        }
        if self.is_stdio() {
            msg.encode(&mut self.outbox);
        } else {
            let _ = encode_pty_message(msg, &mut self.outbox);
        }
        self.enforce_outbox_limit();
    }

    pub(super) fn queue_ctrl(&mut self, resp: &CtrlResponse) {
        if self.closed || self.is_stdio() {
            return;
        }
        let _ = encode_ctrl_response(resp, &mut self.outbox);
        self.enforce_outbox_limit();
    }

    pub(super) fn flush_writes(&mut self) {
        while self.out_offset < self.outbox.len() && !self.closed {
            let slice = &self.outbox[self.out_offset..];
            let res = match &mut self.stream {
                ClientStream::Unix(s) => s.write(slice),
                ClientStream::Stdio => {
                    // SAFETY: `STDOUT_FILENO` 为标准输出管道，`slice` 为有效可读切片。
                    let n = unsafe {
                        libc::write(libc::STDOUT_FILENO, slice.as_ptr().cast(), slice.len())
                    };
                    if n >= 0 {
                        Ok(n as usize)
                    } else {
                        Err(io::Error::last_os_error())
                    }
                }
            };
            match res {
                Ok(0) => {
                    self.closed = true;
                    break;
                }
                Ok(n) => self.out_offset += n,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
                Err(err) if err.kind() == io::ErrorKind::WouldBlock => break,
                Err(_) => {
                    self.closed = true;
                    break;
                }
            }
        }
        if self.out_offset == self.outbox.len() {
            self.outbox.clear();
            self.out_offset = 0;
            if self.outbox.capacity() > IDLE_BUFFER {
                self.outbox.shrink_to(IDLE_BUFFER);
            }
        } else if self.out_offset > self.outbox.len() / 2 {
            self.outbox.drain(..self.out_offset);
            self.out_offset = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbox_limit_gate_rejects_only_beyond_capacity() {
        assert!(!outbox_exceeds_limit(0));
        assert!(!outbox_exceeds_limit(MAX_CLIENT_OUTBOX_BYTES));
        assert!(outbox_exceeds_limit(MAX_CLIENT_OUTBOX_BYTES + 1));
    }
}
