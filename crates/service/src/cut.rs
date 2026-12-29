//! A connection the daemon can end itself.
//!
//! Stopping a jsonrpsee connection is graceful: it stays open until every call on it has answered,
//! and it takes calls that have already arrived first. So a client whose access is gone could keep
//! it, and the subscriptions on it, with a call that never answers (input to a program that does
//! not read), or by never pausing. [`Cut`] ends the stream under it instead.

use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio_util::sync::{CancellationToken, WaitForCancellationFutureOwned};

/// `stream` until the token is cancelled; from then on reads are at the end and writes fail.
pub(crate) struct Cut<S> {
    stream: S,
    // One each: a read and a write may wait in different tasks, and a future wakes only the last.
    read: Pin<Box<WaitForCancellationFutureOwned>>,
    write: Pin<Box<WaitForCancellationFutureOwned>>,
}

impl<S> Cut<S> {
    pub(crate) fn new(stream: S, token: &CancellationToken) -> Self {
        Self {
            stream,
            read: Box::pin(token.clone().cancelled_owned()),
            write: Box::pin(token.clone().cancelled_owned()),
        }
    }

    fn write_is_cut(&mut self, cx: &mut Context<'_>) -> bool {
        self.write.as_mut().poll(cx).is_ready()
    }
}

fn cut() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "the connection was cut")
}

impl<S: AsyncRead + Unpin> AsyncRead for Cut<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.read.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.stream).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Cut<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if self.write_is_cut(cx) {
            return Poll::Ready(Err(cut()));
        }
        Pin::new(&mut self.stream).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.write_is_cut(cx) {
            return Poll::Ready(Err(cut()));
        }
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.write_is_cut(cx) {
            return Poll::Ready(Err(cut()));
        }
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        if self.write_is_cut(cx) {
            return Poll::Ready(Err(cut()));
        }
        Pin::new(&mut self.stream).poll_write_vectored(cx, bufs)
    }

    fn is_write_vectored(&self) -> bool {
        self.stream.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    #[tokio::test]
    async fn a_cut_ends_a_waiting_read_and_a_waiting_write() -> anyhow::Result<()> {
        let token = CancellationToken::new();
        let (near, mut far) = tokio::io::duplex(4);
        let (mut read, mut write) = tokio::io::split(Cut::new(near, &token));
        far.write_all(b"hi").await?;
        let mut two = [0; 2];
        read.read_exact(&mut two).await?;
        assert_eq!(&two, b"hi");

        // Nothing more to read, and more to write than the far end takes.
        let reading = tokio::spawn(async move { read.read(&mut [0; 8]).await });
        let writing = tokio::spawn(async move { write.write_all(&[0; 64]).await });
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        assert!(!reading.is_finished() && !writing.is_finished());
        token.cancel();
        assert_eq!(reading.await??, 0);
        assert!(writing.await?.is_err());
        Ok(())
    }
}
