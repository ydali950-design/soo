use super::crypto::Cipher;
use crate::{
    Error,
    wire::{PacketReader, PacketWriter},
};
use async_trait::async_trait;
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce};
use rand::RngCore;
use sha3::{
    Shake128, Shake128Reader,
    digest::{ExtendableOutput, Update, XofReader},
};
use std::{
    future::poll_fn,
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

const TAG: usize = 16;
const MAX_WIRE: usize = 1 << 14;
// Retain space for the authentication tag and maximum supported padding.
const TCP_CHUNK: usize = 16200;
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "protocol_invalid")
}
fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "io_failed")
}

struct Mask {
    reader: Shake128Reader,
    padding: bool,
}
impl Mask {
    fn next_u16(&mut self) -> u16 {
        let mut bytes = [0; 2];
        self.reader.read(&mut bytes);
        u16::from_be_bytes(bytes)
    }
    fn next(&mut self) -> (usize, u16) {
        let padding = if self.padding {
            usize::from(self.next_u16() % 64)
        } else {
            0
        };
        (padding, self.next_u16())
    }
}
pub(super) struct Direction {
    key: LessSafeKey,
    iv: [u8; 12],
    counter: u32,
    mask: Option<Mask>,
}
impl Direction {
    pub(super) fn new(
        cipher: Cipher,
        key: &[u8; 16],
        iv: &[u8; 16],
        mask: bool,
        padding: bool,
    ) -> Result<Self, Error> {
        let mut nonce = [0; 12];
        nonce[2..].copy_from_slice(&iv[2..12]);
        let mask = mask.then(|| {
            let mut hash = Shake128::default();
            hash.update(iv);
            Mask {
                reader: hash.finalize_xof(),
                padding,
            }
        });
        Ok(Self {
            key: cipher.key(key)?,
            iv: nonce,
            counter: 0,
            mask,
        })
    }
    fn nonce(&mut self) -> io::Result<Nonce> {
        // Stop before the protocol's 16-bit sequence number could repeat.
        let counter = u16::try_from(self.counter).map_err(|_| invalid())?;
        let mut nonce = self.iv;
        nonce[..2].copy_from_slice(&counter.to_be_bytes());
        self.counter += 1;
        Ok(Nonce::assume_unique_for_key(nonce))
    }
    fn lengths(&mut self) -> (usize, u16) {
        self.mask.as_mut().map_or((0, 0), Mask::next)
    }
    fn max_payload(&self) -> usize {
        MAX_WIRE
            - TAG
            - if self.mask.as_ref().is_some_and(|m| m.padding) {
                63
            } else {
                0
            }
    }
    fn encode(
        &mut self,
        payload: &[u8],
        prefix: Option<&[u8]>,
        out: &mut Vec<u8>,
    ) -> io::Result<()> {
        if payload.len() > self.max_payload() {
            return Err(invalid());
        }
        let prefix = prefix.unwrap_or_default();
        let padding_limit = if self.mask.as_ref().is_some_and(|m| m.padding) {
            63
        } else {
            0
        };
        let capacity = prefix
            .len()
            .checked_add(2 + payload.len() + TAG + padding_limit)
            .ok_or_else(invalid)?;
        let nonce = self.nonce()?;
        let (padding, mask) = self.lengths();
        let length = u16::try_from(payload.len() + TAG + padding).map_err(|_| invalid())? ^ mask;
        out.clear();
        // Retain one frame's capacity, sized for this payload rather than a full frame.
        out.reserve_exact(capacity);
        out.extend_from_slice(prefix);
        out.extend_from_slice(&length.to_be_bytes());
        let payload_start = out.len();
        out.extend_from_slice(payload);
        let tag = self
            .key
            .seal_in_place_separate_tag(nonce, Aad::empty(), &mut out[payload_start..])
            .map_err(|_| invalid())?;
        out.extend_from_slice(tag.as_ref());
        let start = out.len();
        out.resize(start + padding, 0);
        rand::rng().fill_bytes(&mut out[start..]);
        Ok(())
    }
    fn decode(&mut self, mut bytes: Vec<u8>, padding: usize) -> io::Result<Vec<u8>> {
        let len = bytes.len().checked_sub(padding).ok_or_else(invalid)?;
        if len < TAG {
            return Err(invalid());
        }
        bytes.truncate(len);
        let nonce = self.nonce()?;
        let size = self
            .key
            .open_in_place(nonce, Aad::empty(), &mut bytes)
            .map_err(|_| invalid())?
            .len();
        bytes.truncate(size);
        Ok(bytes)
    }
}

/// Persistent read state is cancellation safe: a dropped read future never
/// loses a partial length, encrypted payload, or SHAKE position.
struct ReadState {
    crypto: Direction,
    length: [u8; 2],
    length_pos: usize,
    body: Vec<u8>,
    body_pos: usize,
    padding: usize,
    plain: Vec<u8>,
    plain_pos: usize,
    ended: bool,
    failed: bool,
}
impl ReadState {
    fn new(crypto: Direction) -> Self {
        Self {
            crypto,
            length: [0; 2],
            length_pos: 0,
            body: Vec::new(),
            body_pos: 0,
            padding: 0,
            plain: Vec::new(),
            plain_pos: 0,
            ended: false,
            failed: false,
        }
    }
    fn poll_frame_inner<R: AsyncRead + Unpin>(
        &mut self,
        raw: &mut R,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Vec<u8>>>> {
        if self.ended {
            return Poll::Ready(Ok(None));
        }
        if self.failed {
            return Poll::Ready(Err(invalid()));
        }
        if self.body.is_empty() {
            ready!(fill(raw, &mut self.length, &mut self.length_pos, cx))?;
            let (padding, mask) = self.crypto.lengths();
            let size = usize::from(u16::from_be_bytes(self.length) ^ mask);
            if size < padding + TAG || size > MAX_WIRE {
                return Poll::Ready(Err(invalid()));
            }
            self.padding = padding;
            // Only TCP retains plaintext. Once drained, reuse its allocation;
            // fill overwrites the whole frame before authentication and delivery.
            if !self.plain.is_empty() && self.plain_pos == self.plain.len() {
                self.body = std::mem::take(&mut self.plain);
                self.plain_pos = 0;
                if size > self.body.capacity() {
                    let capacity = (self.body.capacity() * 2).clamp(size, MAX_WIRE);
                    self.body.reserve_exact(capacity - self.body.len());
                }
            }
            self.body.resize(size, 0);
            self.body_pos = 0;
        }
        ready!(fill(raw, &mut self.body, &mut self.body_pos, cx))?;
        let plain = self
            .crypto
            .decode(std::mem::take(&mut self.body), self.padding)?;
        self.length_pos = 0;
        self.body_pos = 0;
        if plain.is_empty() {
            self.ended = true;
            Poll::Ready(Ok(None))
        } else {
            Poll::Ready(Ok(Some(plain)))
        }
    }
    fn poll_frame<R: AsyncRead + Unpin>(
        &mut self,
        raw: &mut R,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<Option<Vec<u8>>>> {
        let result = self.poll_frame_inner(raw, cx);
        if matches!(result, Poll::Ready(Err(_))) {
            self.failed = true;
        }
        result
    }
}
fn fill<R: AsyncRead + Unpin>(
    raw: &mut R,
    bytes: &mut [u8],
    position: &mut usize,
    cx: &mut Context<'_>,
) -> Poll<io::Result<()>> {
    while *position < bytes.len() {
        let mut buf = ReadBuf::new(&mut bytes[*position..]);
        ready!(Pin::new(&mut *raw).poll_read(cx, &mut buf))?;
        if buf.filled().is_empty() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "protocol_truncated",
            )));
        }
        *position += buf.filled().len();
    }
    Poll::Ready(Ok(()))
}
pub(super) struct Reader<R> {
    raw: R,
    state: ReadState,
}
impl<R> Reader<R> {
    pub(super) fn new(raw: R, crypto: Direction) -> Self {
        Self {
            raw,
            state: ReadState::new(crypto),
        }
    }
}
#[async_trait]
impl<R: AsyncRead + Unpin + Send> PacketReader for Reader<R> {
    async fn read_packet(&mut self) -> Result<Option<Vec<u8>>, Error> {
        poll_fn(|cx| self.state.poll_frame(&mut self.raw, cx))
            .await
            .map_err(|_| Error::Protocol)
    }
}

struct WriteState {
    crypto: Direction,
    prefix: Option<Vec<u8>>,
    pending: Vec<u8>,
    position: usize,
    shutdown_started: bool,
    shutdown_queued: bool,
    finished: bool,
    failed: bool,
}
impl WriteState {
    fn new(crypto: Direction, prefix: Vec<u8>) -> Self {
        Self {
            crypto,
            prefix: Some(prefix),
            pending: Vec::new(),
            position: 0,
            shutdown_started: false,
            shutdown_queued: false,
            finished: false,
            failed: false,
        }
    }
    fn queue(&mut self, payload: &[u8]) -> io::Result<()> {
        match self
            .crypto
            .encode(payload, self.prefix.as_deref(), &mut self.pending)
        {
            Ok(()) => {
                self.prefix = None;
                self.position = 0;
                Ok(())
            }
            Err(error) => {
                self.failed = true;
                Err(error)
            }
        }
    }
    fn drain<W: AsyncWrite + Unpin>(
        &mut self,
        raw: &mut W,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        if self.failed {
            return Poll::Ready(Err(closed()));
        }
        while self.position < self.pending.len() {
            let result = ready!(Pin::new(&mut *raw).poll_write(cx, &self.pending[self.position..]));
            match result {
                Ok(0) => {
                    self.failed = true;
                    return Poll::Ready(Err(closed()));
                }
                Ok(size) => self.position += size,
                Err(_) => {
                    self.failed = true;
                    return Poll::Ready(Err(closed()));
                }
            }
        }
        self.pending.clear();
        self.position = 0;
        Poll::Ready(Ok(()))
    }
    fn flush<W: AsyncWrite + Unpin>(
        &mut self,
        raw: &mut W,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        ready!(self.drain(raw, cx))?;
        Pin::new(raw).poll_flush(cx)
    }
    fn close<W: AsyncWrite + Unpin>(
        &mut self,
        raw: &mut W,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        if self.finished {
            return Poll::Ready(Ok(()));
        }
        self.shutdown_started = true;
        ready!(self.drain(raw, cx))?;
        if !self.shutdown_queued {
            self.queue(&[])?;
            self.shutdown_queued = true;
        }
        ready!(self.drain(raw, cx))?;
        ready!(Pin::new(raw).poll_shutdown(cx))?;
        self.finished = true;
        Poll::Ready(Ok(()))
    }
}
pub(super) struct Writer<W> {
    raw: W,
    state: WriteState,
}
impl<W> Writer<W> {
    pub(super) fn new(raw: W, crypto: Direction, prefix: Vec<u8>) -> Self {
        Self {
            raw,
            state: WriteState::new(crypto, prefix),
        }
    }
}
#[async_trait]
impl<W: AsyncWrite + Unpin + Send> PacketWriter for Writer<W> {
    async fn write_packet(&mut self, bytes: &[u8]) -> Result<(), Error> {
        // Empty plaintext is VMess's EOF marker, so it cannot represent a UDP packet.
        // Reject without consuming a nonce or SHAKE output; the caller may continue.
        if bytes.is_empty() || bytes.len() > self.state.crypto.max_payload() {
            return Err(Error::Protocol);
        }
        if self.state.shutdown_started {
            return Err(Error::Io);
        }
        poll_fn(|cx| self.state.drain(&mut self.raw, cx))
            .await
            .map_err(|_| Error::Io)?;
        self.state.queue(bytes).map_err(|_| Error::Protocol)?;
        poll_fn(|cx| self.state.flush(&mut self.raw, cx))
            .await
            .map_err(|_| Error::Io)
    }
    async fn shutdown(&mut self) -> Result<(), Error> {
        poll_fn(|cx| self.state.close(&mut self.raw, cx))
            .await
            .map_err(|_| Error::Io)
    }
}

/// TCP owns one transport. Each poll borrows it for just one direction.
pub(super) struct Stream<T> {
    raw: T,
    reader: ReadState,
    writer: WriteState,
}
impl<T> Stream<T> {
    pub(super) fn new(raw: T, incoming: Direction, outgoing: Direction, prefix: Vec<u8>) -> Self {
        Self {
            raw,
            reader: ReadState::new(incoming),
            writer: WriteState::new(outgoing, prefix),
        }
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for Stream<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let Self { raw, reader, .. } = self.get_mut();
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        if reader.plain_pos == reader.plain.len() {
            match ready!(reader.poll_frame(raw, cx))? {
                None => return Poll::Ready(Ok(())),
                Some(plain) => {
                    reader.plain = plain;
                    reader.plain_pos = 0;
                }
            }
        }
        let len = out.remaining().min(reader.plain.len() - reader.plain_pos);
        out.put_slice(&reader.plain[reader.plain_pos..reader.plain_pos + len]);
        reader.plain_pos += len;
        Poll::Ready(Ok(()))
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for Stream<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let Self { raw, writer, .. } = self.get_mut();
        if writer.shutdown_started {
            return Poll::Ready(Err(closed()));
        }
        ready!(writer.drain(raw, cx))?;
        if bytes.is_empty() {
            return Poll::Ready(Ok(0));
        }
        let size = bytes.len().min(TCP_CHUNK);
        writer.queue(&bytes[..size])?;
        Poll::Ready(Ok(size))
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Self { raw, writer, .. } = self.get_mut();
        writer.flush(raw, cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let Self { raw, writer, .. } = self.get_mut();
        writer.close(raw, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    mod independent_output {
        use super::*;
        use crate::{model::Transport, vmess::crypto};
        include!("vectors.rs");

        #[test]
        fn encoded_frames_match_independent_vectors_after_rejected_input() {
            let uuid = hex::decode("00112233445546778899aabbccddeeff")
                .unwrap()
                .try_into()
                .unwrap();
            let command = crypto::command_key(&uuid);
            for case in CASES.iter().filter(|case| !case.name.starts_with("none_")) {
                let wire = hex::decode(case.header).unwrap();
                let key = crypto::kdf(
                    &command,
                    &[b"VMess Header AEAD Key", &wire[..16], &wire[34..42]],
                );
                let nonce = crypto::kdf(
                    &command,
                    &[b"VMess Header AEAD Nonce", &wire[..16], &wire[34..42]],
                );
                let mut clear = wire[42..].to_vec();
                crypto::open(&key[..16], &nonce[..12], &wire[..16], &mut clear).unwrap();
                let header = crate::vmess::Header::parse(&clear).unwrap();
                assert_eq!(header.transport == Transport::Udp, case.udp);
                let target = match &header.destination.host {
                    crate::model::Host::Name(name) => format!("{name}:{}", header.destination.port),
                    crate::model::Host::Ip(ip) => {
                        std::net::SocketAddr::new(*ip, header.destination.port).to_string()
                    }
                };
                assert_eq!(target, case.target);
                let mut encoder = Direction::new(
                    header.cipher,
                    &header.key,
                    &header.iv,
                    header.mask,
                    header.padding,
                )
                .unwrap();
                let mut output = vec![123; 7];
                assert!(
                    encoder
                        .encode(&vec![0; encoder.max_payload() + 1], None, &mut output)
                        .is_err()
                );
                assert_eq!(encoder.counter, 0);
                assert_eq!(output, vec![123; 7]);
                for (payload, expected) in [
                    (&b"wire-vector"[..], case.body),
                    (&b"next"[..], case.next),
                    (&b""[..], case.close),
                ] {
                    encoder.encode(payload, None, &mut output).unwrap();
                    let expected = hex::decode(expected).unwrap();
                    assert_eq!(output.len(), expected.len(), "{}", case.name);
                    // Padding is random; length, ciphertext and tag must match exactly.
                    let authenticated_end = 2 + payload.len() + TAG;
                    assert_eq!(
                        output[..authenticated_end],
                        expected[..authenticated_end],
                        "{}",
                        case.name
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn tcp_reads_reuse_only_drained_frames_across_sizes() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for (mask, padding) in [(false, false), (true, false), (true, true)] {
                let direction =
                    || Direction::new(cipher, &[3; 16], &[4; 16], mask, padding).unwrap();
                let mut encoder = direction();
                let (mut peer, raw) = tokio::io::duplex(MAX_WIRE + 2);
                let mut stream = Stream::new(raw, direction(), direction(), vec![]);
                let mut wire = vec![];
                let mut previous = None;
                for (index, size) in [1, 12000, TCP_CHUNK, 1, 257, TCP_CHUNK]
                    .into_iter()
                    .enumerate()
                {
                    let payload = vec![index as u8; size];
                    encoder.encode(&payload, None, &mut wire).unwrap();
                    peer.write_all(&wire).await.unwrap();
                    let mut received = vec![0; size];
                    stream.read_exact(&mut received[..1]).await.unwrap();
                    stream.read_exact(&mut received[1..]).await.unwrap();
                    assert_eq!(received, payload);
                    let current = (stream.reader.plain.as_ptr(), stream.reader.plain.capacity());
                    assert!(current.1 <= MAX_WIRE);
                    if let Some((ptr, capacity)) = previous {
                        if wire.len() - 2 <= capacity {
                            assert_eq!(current, (ptr, capacity));
                        }
                    } else {
                        assert!(current.1 < TCP_CHUNK);
                    }
                    previous = Some(current);
                }
                encoder.encode(&[], None, &mut wire).unwrap();
                peer.write_all(&wire).await.unwrap();
                drop(peer);
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(stream.read(&mut [0]).await.unwrap(), 0);
                assert_eq!(stream.reader.crypto.counter, encoder.counter);
            }
        }
    }

    #[tokio::test]
    async fn tcp_reused_frame_resumes_or_latches_failure_after_cancellation() {
        let direction = || Direction::new(Cipher::ChaCha, &[3; 16], &[4; 16], true, true).unwrap();
        for (error, expected_counter) in [
            (None, 2),
            (Some(io::ErrorKind::UnexpectedEof), 1),
            (Some(io::ErrorKind::InvalidData), 2),
        ] {
            let mut encoder = direction();
            let (mut peer, raw) = tokio::io::duplex(1024);
            let mut stream = Stream::new(raw, direction(), direction(), vec![]);
            let mut wire = vec![];
            encoder.encode(&[42; 128], None, &mut wire).unwrap();
            peer.write_all(&wire).await.unwrap();
            let mut first = [0; 128];
            stream.read_exact(&mut first).await.unwrap();
            assert_eq!(first, [42; 128]);
            let allocation = stream.reader.plain.as_ptr();

            encoder.encode(b"next", None, &mut wire).unwrap();
            if error == Some(io::ErrorKind::InvalidData) {
                wire[2] ^= 1;
            }
            let mut output = [0x55; 4];
            for fragment in [&wire[..1], &wire[1..5]] {
                peer.write_all(fragment).await.unwrap();
                poll_fn(|cx| {
                    let mut buf = ReadBuf::new(&mut output);
                    assert!(Pin::new(&mut stream).poll_read(cx, &mut buf).is_pending());
                    assert!(buf.filled().is_empty());
                    Poll::Ready(())
                })
                .await;
                assert_eq!(stream.reader.crypto.counter, 1);
                assert_eq!(output, [0x55; 4]);
            }
            assert_eq!(stream.reader.body.as_ptr(), allocation);
            assert_eq!(stream.reader.body_pos, 3);
            if error != Some(io::ErrorKind::UnexpectedEof) {
                peer.write_all(&wire[5..]).await.unwrap();
            }
            drop(peer);
            if let Some(kind) = error {
                assert_eq!(stream.read(&mut output).await.unwrap_err().kind(), kind);
                assert!(stream.reader.failed);
                assert!(stream.read(&mut output).await.is_err());
                assert_eq!(output, [0x55; 4]);
            } else {
                stream.read_exact(&mut output).await.unwrap();
                assert_eq!(&output, b"next");
            }
            assert_eq!(stream.reader.crypto.counter, expected_counter);
        }
    }

    #[tokio::test]
    async fn tcp_partial_read_and_flush_resume_independently_across_half_close() {
        let incoming = || Direction::new(Cipher::Aes, &[3; 16], &[4; 16], true, false).unwrap();
        let outgoing = || Direction::new(Cipher::Aes, &[5; 16], &[6; 16], true, false).unwrap();
        let (raw, peer) = tokio::io::duplex(32);
        let prefix = vec![7; 38];
        let mut stream = Stream::new(raw, incoming(), outgoing(), prefix.clone());
        let (mut reader, mut writer) = tokio::io::split(&mut stream);
        let mut peer = Reader::new(peer, outgoing());
        let mut encoder = incoming();
        let mut frame = Vec::new();
        encoder.encode(b"ping", None, &mut frame).unwrap();

        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            // The prefix alone fills the transport. Cancel both operations with
            // the opposite direction partway through a length and then a body.
            writer.write_all(b"reply").await.unwrap();
            let mut received = [0x55; 4];
            for fragment in [&frame[..1], &frame[1..5]] {
                peer.raw.write_all(fragment).await.unwrap();
                poll_fn(|cx| {
                    let mut buf = ReadBuf::new(&mut received);
                    assert!(Pin::new(&mut reader).poll_read(cx, &mut buf).is_pending());
                    assert!(buf.filled().is_empty());
                    assert!(Pin::new(&mut writer).poll_flush(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                assert_eq!(received, [0x55; 4]);
            }
            peer.raw.write_all(&frame[5..]).await.unwrap();
            reader.read_exact(&mut received).await.unwrap();
            assert_eq!(&received, b"ping");

            let mut header = [0; 38];
            peer.raw.read_exact(&mut header[..32]).await.unwrap();
            writer.flush().await.unwrap();
            peer.raw.read_exact(&mut header[32..]).await.unwrap();
            assert_eq!(header.as_slice(), prefix);
            assert_eq!(peer.read_packet().await.unwrap().unwrap(), b"reply");

            // The second frame and EOF do not fit together. A resumed shutdown
            // must send just the remaining EOF bytes, with no additional prefix.
            writer.write_all(b"next").await.unwrap();
            poll_fn(|cx| {
                assert!(Pin::new(&mut writer).poll_shutdown(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            assert_eq!(peer.read_packet().await.unwrap().unwrap(), b"next");
            writer.shutdown().await.unwrap();
            writer.shutdown().await.unwrap();
            assert!(writer.write_all(b"closed").await.is_err());
            assert!(peer.read_packet().await.unwrap().is_none());
            assert_eq!(peer.raw.read(&mut [0]).await.unwrap(), 0);

            encoder.encode(b"open", None, &mut frame).unwrap();
            peer.raw.write_all(&frame).await.unwrap();
            reader.read_exact(&mut received).await.unwrap();
            assert_eq!(&received, b"open");
            encoder.encode(&[], None, &mut frame).unwrap();
            peer.raw.write_all(&frame).await.unwrap();
            assert_eq!(reader.read(&mut received).await.unwrap(), 0);
        })
        .await
        .expect("each half must progress independently");
    }

    #[tokio::test]
    async fn completed_flush_reuses_one_buffer_and_sends_prefix_once() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for (mask, padding) in [(false, false), (true, false), (true, true)] {
                let direction =
                    || Direction::new(cipher, &[3; 16], &[4; 16], mask, padding).unwrap();
                let (raw_write, raw_read) = tokio::io::duplex(65536);
                let prefix = vec![7; 38];
                let mut stream = Stream::new(raw_write, direction(), direction(), prefix.clone());
                let mut reader = Reader::new(raw_read, direction());
                let mut allocation = None;
                for (index, size) in [TCP_CHUNK, 1, 257, TCP_CHUNK, 31, TCP_CHUNK]
                    .into_iter()
                    .enumerate()
                {
                    let payload = vec![index as u8; size];
                    stream.write_all(&payload).await.unwrap();
                    let current = (
                        stream.writer.pending.as_ptr(),
                        stream.writer.pending.capacity(),
                    );
                    if let Some(first) = allocation {
                        assert_eq!(current, first);
                    } else {
                        allocation = Some(current);
                    }
                    stream.flush().await.unwrap();
                    assert!(stream.writer.pending.is_empty());
                    assert_eq!(
                        (
                            stream.writer.pending.as_ptr(),
                            stream.writer.pending.capacity()
                        ),
                        current
                    );
                    if index == 0 {
                        let mut received = vec![0; prefix.len()];
                        reader.raw.read_exact(&mut received).await.unwrap();
                        assert_eq!(received, prefix);
                    }
                    assert_eq!(
                        PacketReader::read_packet(&mut reader).await.unwrap(),
                        Some(payload)
                    );
                }
                AsyncWriteExt::shutdown(&mut stream).await.unwrap();
                assert!(
                    PacketReader::read_packet(&mut reader)
                        .await
                        .unwrap()
                        .is_none()
                );
                assert_eq!(
                    (
                        stream.writer.pending.as_ptr(),
                        stream.writer.pending.capacity()
                    ),
                    allocation.unwrap()
                );
                let (raw, _peer) = tokio::io::duplex(128);
                let mut small = Stream::new(raw, direction(), direction(), vec![]);
                small.write_all(b"one").await.unwrap();
                assert!(small.writer.pending.capacity() < TCP_CHUNK);
            }
        }
    }

    #[tokio::test]
    async fn partial_flush_then_transport_failure_keeps_writer_closed() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for padding in [false, true] {
                let (raw, peer) = tokio::io::duplex(17);
                let direction =
                    || Direction::new(cipher, &[3; 16], &[4; 16], true, padding).unwrap();
                let mut stream = Stream::new(raw, direction(), direction(), vec![]);
                stream.write_all(&[42; 384]).await.unwrap();
                poll_fn(|cx| {
                    assert!(Pin::new(&mut stream).poll_flush(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                assert!(
                    stream.writer.position > 0
                        && stream.writer.position < stream.writer.pending.len()
                );
                let pending = stream.writer.pending.clone();
                drop(peer);
                assert!(stream.flush().await.is_err());
                assert!(stream.writer.failed);
                assert!(stream.write_all(b"retry").await.is_err());
                assert!(stream.flush().await.is_err());
                assert!(AsyncWriteExt::shutdown(&mut stream).await.is_err());
                assert_eq!(stream.writer.crypto.counter, 1);
                assert_eq!(stream.writer.pending, pending);
            }
        }
    }

    #[tokio::test]
    async fn tcp_frame_boundaries_and_small_followup_preserve_payloads() {
        let cases: &[(usize, &[usize])] = &[
            (1, &[1]),
            (16200, &[16200]),
            (16201, &[16200, 1]),
            (16384, &[16200, 184]),
            (32400, &[16200, 16200]),
        ];
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for (mask, padding) in [(false, false), (true, false), (true, true)] {
                for &(size, lengths) in cases {
                    let direction =
                        || Direction::new(cipher, &[3; 16], &[4; 16], mask, padding).unwrap();
                    let (raw_write, raw_read) = tokio::io::duplex(65536);
                    let mut stream = Stream::new(raw_write, direction(), direction(), vec![]);
                    let mut reader = Reader::new(raw_read, direction());
                    let payload: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
                    stream.write_all(&payload).await.unwrap();
                    stream.flush().await.unwrap();
                    let mut received = Vec::new();
                    for &length in lengths {
                        let frame = PacketReader::read_packet(&mut reader)
                            .await
                            .unwrap()
                            .unwrap();
                        assert_eq!(frame.len(), length);
                        received.extend(frame);
                    }
                    assert_eq!(received, payload);
                    // A small write must be available after flush without a full frame or EOF.
                    stream.write_all(b"next").await.unwrap();
                    stream.flush().await.unwrap();
                    assert_eq!(
                        PacketReader::read_packet(&mut reader)
                            .await
                            .unwrap()
                            .unwrap(),
                        b"next"
                    );
                    AsyncWriteExt::shutdown(&mut stream).await.unwrap();
                    assert!(
                        PacketReader::read_packet(&mut reader)
                            .await
                            .unwrap()
                            .is_none()
                    );
                }
            }
        }
    }

    #[tokio::test]
    async fn large_tcp_frames_resume_partial_flush_and_preserve_half_close() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for padding in [false, true] {
                let direction =
                    || Direction::new(cipher, &[3; 16], &[4; 16], true, padding).unwrap();
                // This capacity forces a short raw write followed by Pending inside one frame.
                let (raw_write, raw_read) = tokio::io::duplex(17);
                let mut sender = Stream::new(raw_write, direction(), direction(), vec![]);
                let mut receiver = Stream::new(raw_read, direction(), direction(), vec![]);
                let payload: Vec<_> = (0..32400).map(|i| (i % 251) as u8).collect();
                let accepted = sender.write(&payload).await.unwrap();
                assert_eq!(accepted, 16200);
                poll_fn(|cx| {
                    assert!(Pin::new(&mut sender).poll_flush(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
                assert!(
                    sender.writer.position > 0
                        && sender.writer.position < sender.writer.pending.len()
                );
                let send = async {
                    sender.write_all(&payload[accepted..]).await.unwrap();
                    AsyncWriteExt::shutdown(&mut sender).await.unwrap();
                    let mut reply = [0; 10];
                    sender.raw.read_exact(&mut reply).await.unwrap();
                    assert_eq!(&reply, b"still-open");
                };
                let receive = async {
                    let mut received = Vec::new();
                    receiver.read_to_end(&mut received).await.unwrap();
                    assert_eq!(received, payload);
                    // Closing the request write half must still permit the peer to reply.
                    receiver.raw.write_all(b"still-open").await.unwrap();
                    receiver.raw.shutdown().await.unwrap();
                };
                tokio::time::timeout(std::time::Duration::from_secs(5), async {
                    tokio::join!(send, receive);
                })
                .await
                .expect("large frames must finish after backpressure is released");
            }
        }
    }

    #[tokio::test]
    async fn large_tcp_writes_stop_at_the_existing_frame_counter_limit() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for padding in [false, true] {
                let direction = || {
                    let mut state =
                        Direction::new(cipher, &[3; 16], &[4; 16], true, padding).unwrap();
                    state.counter = 65534;
                    state
                };
                let (raw_write, raw_read) = tokio::io::duplex(65536);
                let mut sender = Stream::new(raw_write, direction(), direction(), vec![]);
                let mut receiver = Stream::new(raw_read, direction(), direction(), vec![]);
                let payload = vec![42; 32400];
                sender.write_all(&payload).await.unwrap();
                sender.flush().await.unwrap();
                let mut received = vec![0; payload.len()];
                receiver.read_exact(&mut received).await.unwrap();
                assert_eq!(received, payload);
                assert_eq!(sender.writer.crypto.counter, 65536);
                assert_eq!(receiver.reader.crypto.counter, 65536);
                assert!(sender.write_all(b"one more frame").await.is_err());
                assert!(sender.write_all(b"retry").await.is_err());
                assert_eq!(sender.writer.crypto.counter, 65536);
            }
        }
    }

    #[tokio::test]
    async fn large_udp_packets_and_rejected_writes_preserve_framing() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for padding in [false, true] {
                let (raw_write, raw_read) = tokio::io::duplex(150000);
                let mut writer = Writer::new(
                    raw_write,
                    Direction::new(cipher, &[3; 16], &[4; 16], true, padding).unwrap(),
                    vec![],
                );
                let mut reader = Reader::new(
                    raw_read,
                    Direction::new(cipher, &[3; 16], &[4; 16], true, padding).unwrap(),
                );
                assert!(PacketWriter::write_packet(&mut writer, &[]).await.is_err());
                let max = writer.state.crypto.max_payload();
                for size in [max + 1, 60000, 65536] {
                    assert!(
                        PacketWriter::write_packet(&mut writer, &vec![0; size])
                            .await
                            .is_err()
                    );
                }
                for size in [12000, max, 1] {
                    let payload: Vec<_> = (0..size).map(|i| (i % 251) as u8).collect();
                    PacketWriter::write_packet(&mut writer, &payload)
                        .await
                        .unwrap();
                    assert_eq!(
                        PacketReader::read_packet(&mut reader)
                            .await
                            .unwrap()
                            .unwrap(),
                        payload
                    );
                }
                PacketWriter::shutdown(&mut writer).await.unwrap();
                assert!(
                    PacketReader::read_packet(&mut reader)
                        .await
                        .unwrap()
                        .is_none()
                );
            }
        }
    }
    #[tokio::test]
    async fn maximum_wire_frame_is_accepted_with_each_length_mode() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for (mask, padded) in [(false, false), (true, false), (true, true)] {
                let mut encoder = Direction::new(cipher, &[3; 16], &[4; 16], mask, padded).unwrap();
                let (padding, length_mask) = encoder.lengths();
                let payload = vec![42; MAX_WIRE - TAG - padding];
                let mut body = payload.clone();
                let nonce = encoder.nonce().unwrap();
                encoder
                    .key
                    .seal_in_place_append_tag(nonce, Aad::empty(), &mut body)
                    .unwrap();
                body.resize(MAX_WIRE, 0);
                let (mut client, server) = tokio::io::duplex(MAX_WIRE + 2);
                client
                    .write_all(&((MAX_WIRE as u16) ^ length_mask).to_be_bytes())
                    .await
                    .unwrap();
                client.write_all(&body).await.unwrap();
                let mut reader = Reader::new(
                    server,
                    Direction::new(cipher, &[3; 16], &[4; 16], mask, padded).unwrap(),
                );
                assert_eq!(
                    PacketReader::read_packet(&mut reader).await.unwrap(),
                    Some(payload)
                );
            }
        }
    }
    #[tokio::test]
    async fn oversized_wire_length_is_rejected_before_waiting_for_body() {
        for cipher in [Cipher::Aes, Cipher::ChaCha] {
            for (mask, padded) in [(false, false), (true, false), (true, true)] {
                for size in [MAX_WIRE + 1, 60000, usize::from(u16::MAX)] {
                    let mut encoder =
                        Direction::new(cipher, &[3; 16], &[4; 16], mask, padded).unwrap();
                    let (_, length_mask) = encoder.lengths();
                    let (mut client, server) = tokio::io::duplex(2);
                    client
                        .write_all(&((size as u16) ^ length_mask).to_be_bytes())
                        .await
                        .unwrap();
                    let mut reader = Reader::new(
                        server,
                        Direction::new(cipher, &[3; 16], &[4; 16], mask, padded).unwrap(),
                    );
                    let result = tokio::time::timeout(
                        std::time::Duration::from_millis(100),
                        PacketReader::read_packet(&mut reader),
                    )
                    .await
                    .expect("oversized frame must fail without receiving its body");
                    assert!(result.is_err());
                    assert!(reader.state.body.is_empty());
                    assert!(reader.state.failed);
                    drop(client);
                }
            }
        }
    }
    #[tokio::test]
    async fn truncated_length_body_and_invalid_padding_are_errors() {
        let direction = || Direction::new(Cipher::Aes, &[3; 16], &[4; 16], false, false).unwrap();
        for bytes in [&[0u8][..], &[0, 16, 1, 2][..], &[0, 15][..]] {
            let (mut client, server) = tokio::io::duplex(128);
            client.write_all(bytes).await.unwrap();
            drop(client);
            let mut reader = Reader::new(server, direction());
            assert!(PacketReader::read_packet(&mut reader).await.is_err());
        }
        let mut encoder = Direction::new(Cipher::Aes, &[3; 16], &[4; 16], true, true).unwrap();
        let (padding, mask) = encoder.lengths();
        let mut bytes = ((padding as u16) ^ mask).to_be_bytes().to_vec();
        bytes.resize(bytes.len() + padding, 0);
        let (mut client, server) = tokio::io::duplex(128);
        client.write_all(&bytes).await.unwrap();
        let mut reader = Reader::new(
            server,
            Direction::new(Cipher::Aes, &[3; 16], &[4; 16], true, true).unwrap(),
        );
        assert!(PacketReader::read_packet(&mut reader).await.is_err());
    }
    #[test]
    fn nonce_counter_does_not_wrap() {
        let mut direction = Direction::new(Cipher::Aes, &[3; 16], &[4; 16], false, false).unwrap();
        direction.counter = 65535;
        assert_eq!(&direction.nonce().unwrap().as_ref()[..2], &[255, 255]);
        assert!(direction.nonce().is_err());
        assert!(direction.nonce().is_err());
    }
}
