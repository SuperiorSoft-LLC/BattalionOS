// SPDX-License-Identifier: MPL-2.0
//! CM-B4: run one command on the server over a `session` channel (the "Add server" checks and the manager install,
//! CLOUD-MANAGER.md 5.3). Optional stdin is streamed while the output is read, so a large `docker load` cannot stall on
//! a full window. Output is bounded; the whole run has a deadline.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use russh::ChannelMsg;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::{SshConnection, SshError};

/// The bounds of one command. Each is a setting of the caller; the defaults suit the install checks.
#[derive(Debug, Clone)]
pub struct ExecLimits {
    /// Bytes kept of stdout and of stderr each; the rest is dropped and `truncated` is set.
    pub max_output_bytes: usize,
    /// The whole run: open, stdin, output, exit status.
    pub timeout: Duration,
}

impl Default for ExecLimits {
    fn default() -> Self {
        ExecLimits { max_output_bytes: 1024 * 1024, timeout: Duration::from_secs(120) }
    }
}

/// What a command answered.
#[derive(Debug, Clone, Default)]
pub struct ExecOutput {
    /// The exit status; `None` when the server sent none (killed by a signal, channel closed early).
    pub status: Option<u32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    /// Some output was dropped past `max_output_bytes`.
    pub truncated: bool,
}

impl ExecOutput {
    pub fn ok(&self) -> bool {
        self.status == Some(0)
    }

    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).trim().to_string()
    }

    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).trim().to_string()
    }
}

fn keep(buf: &mut Vec<u8>, data: &[u8], max: usize, truncated: &mut bool) {
    let room = max.saturating_sub(buf.len());
    if data.len() > room {
        *truncated = true;
    }
    buf.extend_from_slice(&data[..data.len().min(room)]);
}

/// The stdin of a command, which says when it cannot be read to its end: no EOF is sent then (the command must not take a part for the
/// whole), so nothing would come back from the server either and the run would wait for its deadline.
struct Stdin<R> {
    inner: R,
    broken: Option<tokio::sync::oneshot::Sender<std::io::Error>>,
}

impl<R: AsyncRead + Unpin> AsyncRead for Stdin<R> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, buf: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> {
        let r = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Err(e)) = &r {
            let said = std::io::Error::new(e.kind(), e.to_string());
            if let Some(tx) = self.broken.take() {
                let _ = tx.send(said);
            }
        }
        r
    }
}

/// `stdin`, and a future that ends only when reading it failed.
fn watched<R>(stdin: Option<R>) -> (Option<Stdin<R>>, impl std::future::Future<Output = std::io::Error>) {
    let (tx, rx) = tokio::sync::oneshot::channel();
    let failed = async {
        match rx.await {
            Ok(e) => e,
            Err(_) => std::future::pending().await,
        }
    };
    (stdin.map(|inner| Stdin { inner, broken: Some(tx) }), failed)
}

fn stdin_error(e: std::io::Error) -> SshError {
    SshError::Ssh(format!("reading what is sent failed: {e}"))
}

impl SshConnection {
    /// Run `command` (a shell line, as `ssh host '<command>'` would) with no stdin.
    pub async fn exec(&self, command: &str, limits: &ExecLimits) -> Result<ExecOutput, SshError> {
        self.exec_with_stdin(command, None::<tokio::io::Empty>, limits).await
    }

    /// Run `command`, streaming `stdin` to it (then EOF).
    pub async fn exec_with_stdin<R>(&self, command: &str, stdin: Option<R>, limits: &ExecLimits) -> Result<ExecOutput, SshError>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let run = async {
            let channel = self.handle().channel_open_session().await.map_err(|e| SshError::Channel(format!("session: {e}")))?;
            channel.exec(true, command).await?;
            let (mut read, write) = channel.split();
            let (stdin, broken) = watched(stdin);
            tokio::pin!(broken);
            let writer = tokio::spawn(async move {
                if let Some(input) = stdin {
                    write.data(input).await?;
                }
                write.eof().await?;
                Ok::<_, russh::Error>(write)
            });
            let mut out = ExecOutput::default();
            while let Some(msg) = tokio::select! {
                e = &mut broken => return Err(stdin_error(e)),
                msg = read.wait() => msg,
            } {
                match msg {
                    ChannelMsg::Data { data } => keep(&mut out.stdout, &data, limits.max_output_bytes, &mut out.truncated),
                    ChannelMsg::ExtendedData { data, ext: 1 } => keep(&mut out.stderr, &data, limits.max_output_bytes, &mut out.truncated),
                    ChannelMsg::ExitStatus { exit_status } => out.status = Some(exit_status),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            // A command that exits without reading all of its stdin closes the channel under the writer; the exit
            // status is what counts then.
            if let Ok(Err(e)) = writer.await {
                if out.status.is_none() {
                    return Err(SshError::from(e));
                }
            }
            Ok(out)
        };
        tokio::time::timeout(limits.timeout, run).await.map_err(|_| SshError::Timeout("ssh exec"))?
    }

    /// OS-CAPS-2: run `command`, streaming `stdin` to it and its stdout into `sink` (a file, never memory), at most
    /// `max_stdout` bytes. Stderr is kept bounded by `limits.max_output_bytes` as in [`SshConnection::exec_with_stdin`]. Past
    /// `max_stdout` the run stops (the channel is closed) and the answer has `truncated` set. `out.stdout` stays empty; the
    /// byte count is [`StreamedOutput::stdout_bytes`]. The sink is flushed before this returns.
    pub async fn exec_streamed<R, W>(&self, command: &str, stdin: Option<R>, sink: &mut W, max_stdout: u64, limits: &ExecLimits) -> Result<StreamedOutput, SshError>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send,
    {
        let run = async {
            let channel = self.handle().channel_open_session().await.map_err(|e| SshError::Channel(format!("session: {e}")))?;
            channel.exec(true, command).await?;
            let (mut read, write) = channel.split();
            let (stdin, broken) = watched(stdin);
            tokio::pin!(broken);
            let writer = tokio::spawn(async move {
                if let Some(input) = stdin {
                    write.data(input).await?;
                }
                write.eof().await?;
                Ok::<_, russh::Error>(write)
            });
            let mut out = StreamedOutput::default();
            while let Some(msg) = tokio::select! {
                e = &mut broken => return Err(stdin_error(e)),
                msg = read.wait() => msg,
            } {
                match msg {
                    ChannelMsg::Data { data } => {
                        let room = max_stdout.saturating_sub(out.stdout_bytes);
                        if data.len() as u64 > room {
                            out.output.truncated = true;
                            sink.write_all(&data[..room as usize]).await.map_err(sink_error)?;
                            out.stdout_bytes += room;
                            // The caller drops the connection; the writer half goes with the task.
                            writer.abort();
                            break;
                        }
                        sink.write_all(&data).await.map_err(sink_error)?;
                        out.stdout_bytes += data.len() as u64;
                    }
                    ChannelMsg::ExtendedData { data, ext: 1 } => keep(&mut out.output.stderr, &data, limits.max_output_bytes, &mut out.output.truncated),
                    ChannelMsg::ExitStatus { exit_status } => out.output.status = Some(exit_status),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            sink.flush().await.map_err(sink_error)?;
            if !out.output.truncated {
                if let Ok(Err(e)) = writer.await {
                    if out.output.status.is_none() {
                        return Err(SshError::from(e));
                    }
                }
            }
            Ok(out)
        };
        tokio::time::timeout(limits.timeout, run).await.map_err(|_| SshError::Timeout("ssh exec"))?
    }
}

fn sink_error(e: std::io::Error) -> SshError {
    SshError::Ssh(format!("writing the command's output failed: {e}"))
}

/// What [`SshConnection::exec_streamed`] answered: the status and stderr (stdout went to the sink) and how many stdout bytes.
#[derive(Debug, Clone, Default)]
pub struct StreamedOutput {
    pub output: ExecOutput,
    pub stdout_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_is_bounded() {
        let (mut buf, mut t) = (Vec::new(), false);
        keep(&mut buf, b"abc", 4, &mut t);
        assert!(!t);
        keep(&mut buf, b"def", 4, &mut t);
        assert_eq!((buf.as_slice(), t), (&b"abcd"[..], true));
    }
}
