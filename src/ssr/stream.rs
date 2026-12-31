// Copyright 2015-2015 breakwa11. Rust adaptation: soo contributors.
// Licensed under Apache-2.0; see LICENSE.
use super::crypto;
use crate::{Error, wire::BoxIo};
use chacha20::{
    ChaCha20,
    cipher::{KeyIvInit, StreamCipher},
};
use rand::RngCore;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};

pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "ssr_frame_invalid")
}
fn invalid_stage(stage: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, stage)
}

/// Stateful exact reads: cancellation of an outer read future does not discard
/// partially consumed network bytes.
pub(super) fn fill(
    inner: &mut BoxIo,
    cx: &mut Context<'_>,
    bytes: &mut [u8],
    used: &mut usize,
    allow_eof: bool,
) -> Poll<io::Result<bool>> {
    while *used < bytes.len() {
        let mut buffer = ReadBuf::new(&mut bytes[*used..]);
        ready!(Pin::new(&mut *inner).poll_read(cx, &mut buffer))?;
        let size = buffer.filled().len();
        if size == 0 {
            return if allow_eof && *used == 0 {
                Poll::Ready(Ok(false))
            } else {
                Poll::Ready(Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "ssr_frame_truncated",
                )))
            };
        }
        *used += size;
    }
    Poll::Ready(Ok(true))
}

#[derive(Default)]
pub(super) struct Pending {
    pub(super) bytes: Vec<u8>,
    position: usize,
}
impl Pending {
    pub(super) fn drain(
        &mut self,
        inner: &mut BoxIo,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        while self.position < self.bytes.len() {
            let count = ready!(Pin::new(&mut *inner).poll_write(cx, &self.bytes[self.position..]))?;
            if count == 0 {
                return Poll::Ready(Err(io::ErrorKind::WriteZero.into()));
            }
            self.position += count;
        }
        self.bytes.clear();
        self.position = 0;
        Poll::Ready(Ok(()))
    }
}

pub(super) struct CipherStream {
    inner: BoxIo,
    reader: ChaCha20,
    writer: ChaCha20,
    iv: Option<[u8; 12]>,
    output: Pending,
}
impl CipherStream {
    pub(super) fn new(inner: BoxIo, key: &[u8; 32], read_iv: &[u8; 12]) -> Self {
        let mut iv = [0; 12];
        rand::rng().fill_bytes(&mut iv);
        Self {
            inner,
            reader: ChaCha20::new(key.into(), read_iv.into()),
            writer: ChaCha20::new(key.into(), (&iv).into()),
            iv: Some(iv),
            output: Pending::default(),
        }
    }
}
impl AsyncRead for CipherStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        // The inner read writes directly into the caller's spare space. Keep its
        // cursor separate until the newly read bytes have been processed.
        let limit = out.remaining().min(16_384);
        let mut buffer = ReadBuf::new(out.initialize_unfilled_to(limit));
        ready!(Pin::new(&mut this.inner).poll_read(cx, &mut buffer))?;
        let size = buffer.filled().len();
        this.reader
            .try_apply_keystream(buffer.filled_mut())
            .map_err(|_| invalid())?;
        out.advance(size);
        Poll::Ready(Ok(()))
    }
}
impl AsyncWrite for CipherStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.output.drain(&mut this.inner, cx))?;
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let size = bytes.len().min(16_384);
        let output = &mut this.output.bytes;
        debug_assert!(output.is_empty());
        output.reserve_exact(size + this.iv.as_ref().map_or(0, |iv| iv.len()));
        if let Some(iv) = &this.iv {
            output.extend_from_slice(iv);
        }
        let start = output.len();
        output.extend_from_slice(&bytes[..size]);
        if this
            .writer
            .try_apply_keystream(&mut output[start..])
            .is_err()
        {
            // Do not expose unprocessed bytes to drain. Keep the IV for the first success.
            output.clear();
            return Poll::Ready(Err(invalid()));
        }
        this.iv = None;
        Poll::Ready(Ok(size))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.output.drain(&mut this.inner, cx))?;
        Pin::new(&mut this.inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.output.drain(&mut this.inner, cx))?;
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

pub(super) struct AuthStream {
    inner: BoxIo,
    key: [u8; 20],
    read_sequence: u32,
    write_sequence: u32,
    header: [u8; 4],
    header_used: usize,
    frame: Vec<u8>,
    frame_used: usize,
    plaintext: Vec<u8>,
    position: usize,
    ack: bool,
    control_flush: bool,
    output: Pending,
}

impl AuthStream {
    pub(super) fn new(inner: BoxIo, key: [u8; 20], plaintext: Vec<u8>) -> Self {
        Self {
            inner,
            key,
            read_sequence: 1,
            write_sequence: 1,
            header: [0; 4],
            header_used: 0,
            frame: Vec::new(),
            frame_used: 0,
            plaintext,
            position: 0,
            ack: false,
            control_flush: false,
            output: Pending::default(),
        }
    }
    pub(super) async fn send_ack(&mut self) -> Result<(), Error> {
        self.ack = true;
        self.flush().await?;
        Ok(())
    }
    fn queue_frame(&mut self, payload: &[u8]) -> io::Result<()> {
        let sequence = self.write_sequence;
        self.write_sequence = self.write_sequence.checked_add(1).ok_or_else(invalid)?;
        let key = crypto::chunk_key(&self.key, sequence);
        // A one-byte padding marker is valid and prevents an unbounded overhead
        // increase for large packets. tls1.2_ticket_auth supplies outer framing.
        let length = payload.len() + 9;
        let frame = &mut self.output.bytes;
        debug_assert!(frame.is_empty());
        frame.reserve_exact(length);
        frame.extend_from_slice(&(length as u16).to_le_bytes());
        frame.extend_from_slice(&crypto::mac(&key, frame)[..2]);
        frame.push(1);
        frame.extend_from_slice(payload);
        frame.extend_from_slice(&crypto::mac(&key, frame)[..4]);
        Ok(())
    }
    fn drain(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.output.drain(&mut self.inner, cx))?;
        if self.ack {
            self.queue_frame(&[])?;
            self.ack = false;
            ready!(self.output.drain(&mut self.inner, cx))?;
        }
        Poll::Ready(Ok(()))
    }
}
impl AsyncRead for AuthStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        for _ in 0..32 {
            if this.position < this.plaintext.len() {
                let count = out.remaining().min(this.plaintext.len() - this.position);
                out.put_slice(&this.plaintext[this.position..this.position + count]);
                this.position += count;
                return Poll::Ready(Ok(()));
            }
            if this.control_flush {
                ready!(this.drain(cx))?;
                ready!(Pin::new(&mut this.inner).poll_flush(cx))?;
                this.control_flush = false;
            }
            if this.header_used < 4 {
                if !ready!(fill(
                    &mut this.inner,
                    cx,
                    &mut this.header,
                    &mut this.header_used,
                    true
                ))? {
                    return Poll::Ready(Ok(()));
                }
                let key = crypto::chunk_key(&this.key, this.read_sequence);
                if !crypto::equal(
                    &crypto::mac(&key, &this.header[..2])[..2],
                    &this.header[2..],
                ) {
                    return Poll::Ready(Err(invalid_stage("ssr_header_mac")));
                }
                let length = u16::from_le_bytes([this.header[0], this.header[1]]) as usize;
                if !(9..8192).contains(&length) {
                    return Poll::Ready(Err(invalid_stage("ssr_frame_length")));
                }
                // Reuse the previous frame's allocation only after validating this length.
                this.frame.clear();
                this.frame.reserve_exact(length);
                this.frame.extend_from_slice(&this.header);
                this.frame.resize(length, 0);
                this.frame_used = 4;
            }
            ready!(fill(
                &mut this.inner,
                cx,
                &mut this.frame,
                &mut this.frame_used,
                false
            ))?;
            let length = this.frame.len();
            let key = crypto::chunk_key(&this.key, this.read_sequence);
            if !crypto::equal(
                &crypto::mac(&key, &this.frame[..length - 4])[..4],
                &this.frame[length - 4..],
            ) {
                return Poll::Ready(Err(invalid_stage("ssr_frame_mac")));
            }
            let padding = if this.frame[4] == 255 {
                let n = u16::from_le_bytes([this.frame[5], this.frame[6]]) as usize;
                if n < 3 {
                    return Poll::Ready(Err(invalid_stage("ssr_padding_length")));
                }
                n
            } else {
                let n = this.frame[4] as usize;
                if n == 0 {
                    return Poll::Ready(Err(invalid_stage("ssr_padding_marker")));
                }
                n
            };
            let start = 4 + padding;
            if start > length - 4 {
                return Poll::Ready(Err(invalid_stage("ssr_padding_range")));
            }
            this.plaintext = this.frame[start..length - 4].to_vec();
            this.position = 0;
            this.header_used = 0;
            this.read_sequence = this.read_sequence.checked_add(1).ok_or_else(invalid)?;
            if this.plaintext.is_empty() {
                this.ack = true;
                this.control_flush = true;
            }
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}
impl AsyncWrite for AuthStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        ready!(this.drain(cx))?;
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let count = bytes.len().min(8100);
        this.queue_frame(&bytes[..count])?;
        Poll::Ready(Ok(count))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.drain(cx))?;
        Pin::new(&mut this.inner).poll_flush(cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        ready!(this.drain(cx))?;
        Pin::new(&mut this.inner).poll_shutdown(cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chacha20::cipher::StreamCipherSeek;
    use hmac::{Hmac, Mac};
    use sha1::Sha1;
    use std::{
        future::{Future, poll_fn},
        mem::MaybeUninit,
    };
    use tokio::io::AsyncReadExt;

    const AUTH_READ_KEY: [u8; 20] = [7; 20];

    // Construct peer input independently of AuthStream::queue_frame, including
    // long padding and the largest accepted frame, which the writer does not emit.
    fn auth_read_mac(sequence: u32, bytes: &[u8]) -> [u8; 20] {
        let key = [AUTH_READ_KEY.as_slice(), &sequence.to_le_bytes()].concat();
        let mut mac = Hmac::<Sha1>::new_from_slice(&key).unwrap();
        mac.update(bytes);
        mac.finalize().into_bytes().into()
    }

    fn auth_read_frame(sequence: u32, payload: &[u8], long_padding: bool) -> Vec<u8> {
        let padding = if long_padding { 300 } else { 1 };
        let mut frame = ((payload.len() + padding + 8) as u16)
            .to_le_bytes()
            .to_vec();
        frame.extend_from_slice(&auth_read_mac(sequence, &frame)[..2]);
        if long_padding {
            frame.push(255);
            frame.extend_from_slice(&(padding as u16).to_le_bytes());
            frame.extend(std::iter::repeat_n(91, padding - 3));
        } else {
            frame.push(1);
        }
        frame.extend_from_slice(payload);
        frame.extend_from_slice(&auth_read_mac(sequence, &frame)[..4]);
        frame
    }

    async fn warmed_auth_reader() -> (AuthStream, tokio::io::DuplexStream) {
        let (mut peer, socket) = tokio::io::duplex(8192);
        let mut stream = AuthStream::new(Box::new(socket), AUTH_READ_KEY, vec![]);
        let payload = vec![173; 8182];
        peer.write_all(&auth_read_frame(1, &payload, false))
            .await
            .unwrap();
        let mut returned = vec![0; payload.len()];
        stream.read_exact(&mut returned).await.unwrap();
        assert_eq!(returned, payload);
        assert_eq!(stream.frame.len(), 8191);
        assert_eq!(stream.read_sequence, 2);
        (stream, peer)
    }

    #[tokio::test]
    async fn auth_read_reuses_frame_storage_for_small_large_and_padded_frames() {
        let (mut peer, socket) = tokio::io::duplex(8192);
        let mut stream = AuthStream::new(Box::new(socket), AUTH_READ_KEY, vec![]);
        assert_eq!(stream.frame.capacity(), 0);
        let mut previous = None;
        for (index, (size, long_padding)) in [
            (1, false),
            (8182, false),
            (1, false),
            (7883, true),
            (1, true),
            (8182, false),
        ]
        .into_iter()
        .enumerate()
        {
            let payload: Vec<_> = (0..size).map(|n| ((n + index * 17) % 251) as u8).collect();
            let wire = auth_read_frame(index as u32 + 1, &payload, long_padding);
            peer.write_all(&wire).await.unwrap();
            // A one-byte read must leave the rest of this plaintext available;
            // it must not parse another header or advance the sequence again.
            assert_eq!(stream.read_u8().await.unwrap(), payload[0]);
            assert_eq!(stream.frame, wire);
            assert_eq!(stream.frame_used, wire.len());
            assert_eq!(stream.read_sequence, index as u32 + 2);
            let storage = (stream.frame.as_ptr(), stream.frame.capacity());
            if let Some((ptr, capacity)) = previous
                && wire.len() <= capacity
            {
                assert_eq!(storage, (ptr, capacity));
            }
            previous = Some(storage);
            let mut rest = vec![0; payload.len() - 1];
            stream.read_exact(&mut rest).await.unwrap();
            assert_eq!(rest, payload[1..]);
            assert_eq!(stream.read_sequence, index as u32 + 2);
            assert_eq!((stream.frame.as_ptr(), stream.frame.capacity()), storage);
        }
        peer.shutdown().await.unwrap();
        assert_eq!(stream.read(&mut [0; 1]).await.unwrap(), 0);
    }

    #[tokio::test]
    async fn auth_read_cancelled_partial_header_and_body_keep_reused_state() {
        let (mut stream, mut peer) = warmed_auth_reader().await;
        let storage = (stream.frame.as_ptr(), stream.frame.capacity());
        let payload = b"new frame after a large frame";
        let wire = auth_read_frame(2, payload, false);
        let mut sent = 0;
        for end in [2, 7, wire.len() - 1] {
            peer.write_all(&wire[sent..end]).await.unwrap();
            sent = end;
            // Poll a real read future to Pending, then drop it. A second read
            // with no more peer bytes must preserve exactly the same progress.
            for _ in 0..2 {
                let mut out = [0xa5; 8];
                {
                    let read = stream.read(&mut out);
                    tokio::pin!(read);
                    poll_fn(|cx| {
                        assert!(read.as_mut().poll(cx).is_pending());
                        Poll::Ready(())
                    })
                    .await;
                }
                assert_eq!(out, [0xa5; 8]);
                assert_eq!(stream.header_used, end.min(4));
                assert_eq!(stream.read_sequence, 2);
                assert_eq!((stream.frame.as_ptr(), stream.frame.capacity()), storage);
                if end >= 4 {
                    assert_eq!(stream.frame.len(), wire.len());
                    assert_eq!(stream.frame_used, end);
                    assert_eq!(stream.frame[..end], wire[..end]);
                } else {
                    assert_eq!(stream.frame.len(), 8191);
                    assert_eq!(stream.frame_used, 8191);
                }
            }
        }
        peer.write_all(&wire[sent..]).await.unwrap();
        let mut returned = vec![0; payload.len()];
        stream.read_exact(&mut returned).await.unwrap();
        assert_eq!(returned, payload);
        assert_eq!(stream.read_sequence, 3);
        assert_eq!((stream.frame.as_ptr(), stream.frame.capacity()), storage);
    }

    #[tokio::test]
    async fn auth_read_reused_frame_rejects_invalid_input_without_delivery() {
        for case in 0..7 {
            let (mut stream, mut peer) = warmed_auth_reader().await;
            let old_frame = stream.frame.clone();
            let storage = (stream.frame.as_ptr(), stream.frame.capacity());
            let mut wire = auth_read_frame(2, b"new", case == 5);
            let expected = match case {
                0 => {
                    wire[2] ^= 1;
                    "ssr_header_mac"
                }
                1 | 2 => {
                    let length: u16 = if case == 1 { 8 } else { 8192 };
                    wire[..2].copy_from_slice(&length.to_le_bytes());
                    let mac = auth_read_mac(2, &wire[..2]);
                    wire[2..4].copy_from_slice(&mac[..2]);
                    "ssr_frame_length"
                }
                3 => {
                    *wire.last_mut().unwrap() ^= 1;
                    "ssr_frame_mac"
                }
                4 => {
                    wire[4] = 0;
                    "ssr_padding_marker"
                }
                5 => {
                    wire[5..7].copy_from_slice(&2u16.to_le_bytes());
                    "ssr_padding_length"
                }
                6 => {
                    wire[4] = 250;
                    "ssr_padding_range"
                }
                _ => unreachable!(),
            };
            if case >= 4 {
                let end = wire.len() - 4;
                let mac = auth_read_mac(2, &wire[..end]);
                wire[end..].copy_from_slice(&mac[..4]);
            }
            peer.write_all(&wire).await.unwrap();
            peer.shutdown().await.unwrap();
            let mut bytes = [0; 16];
            let mut out = ReadBuf::new(&mut bytes);
            out.put_slice(b"head");
            let error = poll_fn(|cx| Pin::new(&mut stream).poll_read(cx, &mut out))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::InvalidData);
            assert_eq!(error.to_string(), expected);
            assert_eq!(out.filled(), b"head");
            assert_eq!(stream.read_sequence, 2);
            assert_eq!((stream.frame.as_ptr(), stream.frame.capacity()), storage);
            if case <= 2 {
                assert_eq!(stream.frame, old_frame);
            }
        }
    }

    #[tokio::test]
    async fn auth_read_reused_frame_distinguishes_clean_and_truncated_eof() {
        let wire = auth_read_frame(2, b"next", false);
        for end in [0, 2, 4, 7, wire.len() - 1] {
            let (mut stream, mut peer) = warmed_auth_reader().await;
            peer.write_all(&wire[..end]).await.unwrap();
            peer.shutdown().await.unwrap();
            let mut bytes = [0; 16];
            let mut out = ReadBuf::new(&mut bytes);
            out.put_slice(b"head");
            let result = poll_fn(|cx| Pin::new(&mut stream).poll_read(cx, &mut out)).await;
            if end == 0 {
                result.unwrap();
            } else {
                let error = result.unwrap_err();
                assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
                assert_eq!(error.to_string(), "ssr_frame_truncated");
            }
            assert_eq!(out.filled(), b"head");
            assert_eq!(stream.read_sequence, 2);
        }
    }

    #[tokio::test]
    async fn cipher_read_preserves_prefix_across_pending_short_reads_and_eof() {
        let (mut peer, socket) = tokio::io::duplex(16_385);
        let mut stream = CipherStream::new(Box::new(socket), &[3; 32], &[4; 12]);
        let plain: Vec<_> = (0..16_388).map(|i| (i % 251) as u8).collect();
        let mut wire = plain.clone();
        ChaCha20::new((&[3; 32]).into(), (&[4; 12]).into()).apply_keystream(&mut wire);
        let mut storage = vec![MaybeUninit::uninit(); 4 + plain.len() + 1];
        let mut out = ReadBuf::uninit(&mut storage);
        out.put_slice(b"head");
        poll_fn(|cx| {
            assert!(Pin::new(&mut stream).poll_read(cx, &mut out).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(out.filled(), b"head");
        assert_eq!(out.initialized().len(), 4 + 16_384);
        assert_eq!(stream.reader.current_pos::<u64>(), 0);

        peer.write_all(&wire[..3]).await.unwrap();
        poll_fn(|cx| Pin::new(&mut stream).poll_read(cx, &mut out))
            .await
            .unwrap();
        assert_eq!(&out.filled()[4..], &plain[..3]);
        peer.write_all(&wire[3..]).await.unwrap();
        drop(peer);
        // The remaining 16,385 bytes require two reads, followed by a real EOF
        // with one spare byte still available in the parent's buffer.
        for received in [3 + 16_384, plain.len(), plain.len()] {
            poll_fn(|cx| Pin::new(&mut stream).poll_read(cx, &mut out))
                .await
                .unwrap();
            assert_eq!(&out.filled()[..4], b"head");
            assert_eq!(&out.filled()[4..], &plain[..received]);
            assert_eq!(stream.reader.current_pos::<usize>(), received);
        }
    }

    #[test]
    fn cipher_read_uses_caller_storage_without_advancing_on_errors() {
        struct Probe {
            destination: usize,
            fail_read: bool,
        }
        impl AsyncRead for Probe {
            fn poll_read(
                self: Pin<&mut Self>,
                _cx: &mut Context<'_>,
                out: &mut ReadBuf<'_>,
            ) -> Poll<io::Result<()>> {
                assert_eq!(out.remaining(), 4);
                assert_eq!(out.initialized().as_ptr() as usize, self.destination);
                if self.fail_read {
                    return Poll::Ready(Err(io::ErrorKind::ConnectionReset.into()));
                }
                out.put_slice(b"data");
                Poll::Ready(Ok(()))
            }
        }
        let mut cx = Context::from_waker(std::task::Waker::noop());
        for (fail_read, position, kind) in [
            (true, 0, io::ErrorKind::ConnectionReset),
            (false, u64::from(u32::MAX) * 64, io::ErrorKind::InvalidData),
        ] {
            let mut storage = [0; 8];
            let probe = Probe {
                destination: storage[4..].as_ptr() as usize,
                fail_read,
            };
            let socket = tokio::io::join(probe, tokio::io::sink());
            let mut stream = CipherStream::new(Box::new(socket), &[3; 32], &[4; 12]);
            stream.reader.try_seek(position).unwrap();
            let mut full = ReadBuf::new(&mut []);
            assert!(matches!(
                Pin::new(&mut stream).poll_read(&mut cx, &mut full),
                Poll::Ready(Ok(()))
            ));
            let mut out = ReadBuf::new(&mut storage);
            out.put_slice(b"head");
            let Poll::Ready(Err(error)) = Pin::new(&mut stream).poll_read(&mut cx, &mut out) else {
                panic!("expected read error")
            };
            assert_eq!(error.kind(), kind);
            assert_eq!(out.filled(), b"head");
            assert_eq!(stream.reader.current_pos::<u64>(), position);
        }
    }

    #[tokio::test]
    async fn auth_and_cipher_reuse_drained_storage_for_short_and_full_writes() {
        let mut auth = AuthStream::new(Box::new(tokio::io::empty()), [0; 20], vec![]);
        let mut cipher = CipherStream::new(Box::new(tokio::io::empty()), &[0; 32], &[0; 12]);
        auth.send_ack().await.unwrap();
        assert!(auth.output.bytes.capacity() < 8109);
        assert_eq!(cipher.write(&[]).await.unwrap(), 0);
        assert!(cipher.iv.is_some());
        cipher.write_all(&[0; 9]).await.unwrap();
        assert_eq!(cipher.output.bytes.len(), 21);
        assert!(cipher.output.bytes.capacity() < 8109);
        cipher.flush().await.unwrap();

        let payload = vec![42; 8101];
        let mut first = None;
        for size in [8101, 1, 8100, 32, 8101] {
            let n = auth.write(&payload[..size]).await.unwrap();
            assert_eq!(n, size.min(8100));
            assert_eq!(auth.output.bytes.len(), n + 9);
            cipher.write_all(&auth.output.bytes).await.unwrap();
            assert_eq!(cipher.output.bytes.len(), n + 9);
            let current = (
                auth.output.bytes.as_ptr(),
                auth.output.bytes.capacity(),
                cipher.output.bytes.as_ptr(),
                cipher.output.bytes.capacity(),
            );
            assert_eq!(*first.get_or_insert(current), current);
            auth.flush().await.unwrap();
            cipher.flush().await.unwrap();
            assert!(auth.output.bytes.is_empty() && cipher.output.bytes.is_empty());
        }
        auth.write_sequence = u32::MAX;
        assert!(auth.write(b"end").await.is_err());
        assert!(auth.output.bytes.is_empty());

        let mut fresh = CipherStream::new(Box::new(tokio::io::empty()), &[0; 32], &[0; 12]);
        assert_eq!(fresh.write(&vec![42; 16_385]).await.unwrap(), 16_384);
        assert_eq!(fresh.output.bytes.len(), 16_384 + 12);
    }

    #[tokio::test]
    async fn cipher_failure_cannot_queue_plaintext_or_consume_the_first_iv() {
        let (socket, mut peer) = tokio::io::duplex(64);
        let mut stream = CipherStream::new(Box::new(socket), &[0; 32], &[0; 12]);
        let iv = stream.iv;
        // Exercise the library's exhausted-stream error without a huge transfer.
        stream.writer.try_seek(u64::from(u32::MAX) * 64).unwrap();
        assert_eq!(
            stream.write(b"test").await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(stream.iv, iv);
        assert!(stream.output.bytes.is_empty());
        stream.flush().await.unwrap();
        stream.shutdown().await.unwrap();
        assert_eq!(peer.read(&mut [0; 1]).await.unwrap(), 0);
    }
}
