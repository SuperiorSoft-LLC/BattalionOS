// SPDX-License-Identifier: MPL-2.0
//! Reading a TCP socket with a short time limit and looking around in between, as every loop does that also has something to send (a
//! pairing link, its streams, the gateway's sockets, an app's calls). They all read through here.
//!
//! SESSION-END-2: a plain read with a limit (`SO_RCVTIMEO`) is not safe for that on Windows. When bytes arrive at the moment the limit
//! passes, the read can end with `WSA_IO_PENDING` (997) although it **took** the bytes: they are gone. A busy PC does it every few
//! minutes; links dropped ("that computer is offline") and, read on as a time-out, a page came with a piece missing. So the wait is a
//! peek, which takes nothing, and the read comes only when there is something to read, so it never waits.

use std::io::{self, Read, Write};
use std::net::TcpStream;

/// Windows' "still waiting".
#[cfg(windows)]
const WSA_IO_PENDING: i32 = 997;

/// The time limit passed, nothing was read, and the connection is as good as before.
pub fn timed_out(e: &io::Error) -> bool {
    matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)
}

/// Read what there is, waiting at most the socket's read time-out for it ([`timed_out`] then). No byte is ever lost to the limit.
/// One reader per connection: a second one could take the bytes this one saw.
pub fn read(sock: &TcpStream, buf: &mut [u8]) -> io::Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    sock.peek(&mut [0u8; 1]).map_err(waited)?;
    (&*sock).read(buf)
}

/// A peek that ran out of time, under either of its names.
fn waited(e: io::Error) -> io::Error {
    #[cfg(windows)]
    if e.raw_os_error() == Some(WSA_IO_PENDING) {
        return io::ErrorKind::TimedOut.into();
    }
    e
}

/// A socket whose reads are [`read`], for what takes a stream (a WebSocket, TLS).
pub struct Polled(pub TcpStream);

impl Read for Polled {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        read(&self.0, buf)
    }
}

impl Write for Polled {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::time::Duration;

    fn pair() -> (TcpStream, TcpStream) {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        (a, l.accept().unwrap().0)
    }

    #[test]
    fn a_passed_limit_is_a_time_out_and_a_broken_connection_is_not() {
        #[cfg(windows)]
        assert!(timed_out(&waited(io::Error::from_raw_os_error(WSA_IO_PENDING))));
        for broken in [io::ErrorKind::ConnectionReset, io::ErrorKind::BrokenPipe, io::ErrorKind::UnexpectedEof] {
            assert!(!timed_out(&waited(broken.into())), "{broken}");
        }
        let (a, mut b) = pair();
        a.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
        let mut buf = [0u8; 8];
        assert!(timed_out(&read(&a, &mut buf).unwrap_err()));
        b.write_all(b"hello").unwrap();
        drop(b);
        let mut all = Vec::new();
        Polled(a).read_to_end(&mut all).unwrap();
        assert_eq!(all, b"hello", "what came, then the end");
    }

    /// Bytes that arrive right when the limit passes, on a busy machine: every one is read.
    #[test]
    fn no_byte_is_lost_when_the_limit_passes_as_it_arrives() {
        const PIECES: usize = 150;
        const READERS: usize = 24;
        let run = |n: usize| {
            let (a, mut b) = pair();
            b.set_nodelay(true).unwrap();
            a.set_read_timeout(Some(Duration::from_millis(5))).unwrap();
            let writer = std::thread::spawn(move || {
                for i in 0..PIECES {
                    b.write_all(&[i as u8; 64]).unwrap();
                    std::thread::sleep(Duration::from_micros(4_000 + (i * 97 + n * 31) as u64 % 3_000));
                }
            });
            let (mut got, mut buf) = (Vec::new(), [0u8; 4096]);
            loop {
                match read(&a, &mut buf) {
                    Ok(0) => break,
                    Ok(k) => got.extend_from_slice(&buf[..k]),
                    Err(e) => assert!(timed_out(&e), "{e}"),
                }
            }
            writer.join().unwrap();
            let sent: Vec<u8> = (0..PIECES).flat_map(|i| [i as u8; 64]).collect();
            assert!(got == sent, "reader {n}: {} of {} bytes", got.len(), sent.len());
        };
        std::thread::scope(|s| {
            for n in 0..READERS {
                let run = &run;
                s.spawn(move || run(n));
            }
        });
    }
}
