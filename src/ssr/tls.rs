// Copyright 2015-2015 breakwa11. Rust adaptation: soo contributors.
// Licensed under Apache-2.0; see LICENSE.
//! The SSR TLS record camouflage is not a TLS implementation. Authentication
//! follows tls1.2_ticket_auth; cryptographic primitives are supplied by libraries.
use super::{
    Authenticator, check_timestamp, crypto, now,
    stream::{Pending, fill, invalid},
};
use crate::{Error, wire::BoxIo};
use rand::RngCore;
use std::{
    io,
    pin::Pin,
    task::{Context, Poll, ready},
};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader, ReadBuf};

pub(super) async fn accept(mut io: BoxIo, auth: &Authenticator) -> Result<RecordStream, Error> {
    let mut header = [0; 5];
    io.read_exact(&mut header).await?;
    if header[..3] != [0x16, 3, 1] {
        return Err(Error::Protocol);
    }
    let length = u16::from_be_bytes([header[3], header[4]]) as usize;
    if length < 71 {
        return Err(Error::Protocol);
    }
    let mut hello = vec![0; length];
    io.read_exact(&mut hello).await?;
    if hello[..2] != [1, 0]
        || u16::from_be_bytes([hello[2], hello[3]]) as usize != length - 4
        || hello[4..6] != [3, 3]
    {
        return Err(Error::Protocol);
    }
    let verify = &hello[6..38];
    let sid_length = hello[38] as usize;
    if sid_length < 32 || hello.len() < 39 + sid_length {
        return Err(Error::Protocol);
    }
    let sid = &hello[39..39 + sid_length];
    let mut key = auth.key.to_vec();
    key.extend_from_slice(sid);
    if !crypto::equal(&crypto::mac(&key, &verify[..22])[..10], &verify[22..]) {
        return Err(Error::Auth);
    }
    check_timestamp(u32::from_be_bytes(
        verify[..4].try_into().map_err(|_| Error::Protocol)?,
    ))?;
    auth.replay
        .tls(verify[..22].try_into().map_err(|_| Error::Protocol)?)?;

    let mut server_random = vec![0; 22];
    rand::rng().fill_bytes(&mut server_random);
    server_random[..4].copy_from_slice(&now().to_be_bytes());
    server_random.extend_from_slice(&crypto::mac(&key, &server_random)[..10]);
    let mut body = vec![3, 3];
    body.extend_from_slice(&server_random);
    body.push(sid.len() as u8);
    body.extend_from_slice(sid);
    body.extend_from_slice(&[0xc0, 0x2f, 0, 0, 5, 0xff, 1, 0, 1, 0]);
    let mut handshake = vec![2, 0];
    handshake.extend_from_slice(&(body.len() as u16).to_be_bytes());
    handshake.extend_from_slice(&body);
    let mut reply = record(0x16, &handshake);
    reply.extend_from_slice(&[0x14, 3, 3, 0, 1, 1, 0x16, 3, 3, 0, 32]);
    let mut finished_random = [0; 22];
    rand::rng().fill_bytes(&mut finished_random);
    reply.extend_from_slice(&finished_random);
    reply.extend_from_slice(&crypto::mac(&key, &reply)[..10]);
    io.write_all(&reply).await?;
    io.flush().await?;

    let mut finished_header = [0; 11];
    io.read_exact(&mut finished_header).await?;
    if finished_header[..9] != [0x14, 3, 3, 0, 1, 1, 0x16, 3, 3] {
        return Err(Error::Protocol);
    }
    let length = u16::from_be_bytes([finished_header[9], finished_header[10]]) as usize;
    if !(10..=255).contains(&length) {
        return Err(Error::Protocol);
    }
    let mut finish = vec![0; length];
    io.read_exact(&mut finish).await?;
    let mut authenticated = finished_header.to_vec();
    authenticated.extend_from_slice(&finish[..length - 10]);
    if !crypto::equal(
        &crypto::mac(&key, &authenticated)[..10],
        &finish[length - 10..],
    ) {
        return Err(Error::Auth);
    }
    Ok(RecordStream {
        // Keep the 16 KiB prefetch buffer through inner user authentication and relay.
        // It is allocated only after the outer handshake has authenticated.
        inner: BufReader::with_capacity(16 * 1024, io),
        header: [0; 5],
        header_used: 0,
        payload: Vec::new(),
        payload_used: 0,
        position: 0,
        closed: false,
        output: Pending::default(),
    })
}

fn record(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut output = Vec::new();
    queue_record(&mut output, kind, payload);
    output
}

fn queue_record(output: &mut Vec<u8>, kind: u8, payload: &[u8]) {
    debug_assert!(output.is_empty());
    output.reserve_exact(payload.len() + 5);
    output.extend_from_slice(&[kind, 3, 3]);
    output.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    output.extend_from_slice(payload);
}

pub(super) struct RecordStream {
    inner: BufReader<BoxIo>,
    header: [u8; 5],
    header_used: usize,
    payload: Vec<u8>,
    payload_used: usize,
    position: usize,
    closed: bool,
    output: Pending,
}

impl AsyncRead for RecordStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        out: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.closed {
            return Poll::Ready(Ok(()));
        }
        if out.remaining() == 0 {
            return Poll::Ready(Ok(()));
        }
        for _ in 0..32 {
            if this.payload_used == this.payload.len() && this.position < this.payload.len() {
                let size = out.remaining().min(this.payload.len() - this.position);
                out.put_slice(&this.payload[this.position..this.position + size]);
                this.position += size;
                return Poll::Ready(Ok(()));
            }
            if this.header_used == 0 || this.header_used < 5 {
                if !ready!(fill(
                    &mut this.inner,
                    cx,
                    &mut this.header,
                    &mut this.header_used,
                    true
                ))? {
                    return Poll::Ready(Ok(()));
                }
                if this.header[0] == 0x15 && this.header[1..3] == [3, 3] {
                    this.closed = true;
                    return Poll::Ready(Ok(()));
                }
                if this.header[..3] != [0x17, 3, 3] {
                    return Poll::Ready(Err(invalid()));
                }
                let length = u16::from_be_bytes([this.header[3], this.header[4]]) as usize;
                this.payload = vec![0; length];
                this.payload_used = 0;
                this.position = 0;
            }
            ready!(fill(
                &mut this.inner,
                cx,
                &mut this.payload,
                &mut this.payload_used,
                false
            ))?;
            this.header_used = 0;
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

impl AsyncWrite for RecordStream {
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
        queue_record(&mut this.output.bytes, 0x17, &bytes[..size]);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn record_writes_reuse_drained_storage_and_keep_the_body_limit() {
        let mut stream = RecordStream {
            inner: BufReader::with_capacity(16 * 1024, Box::new(tokio::io::empty())),
            header: [0; 5],
            header_used: 0,
            payload: Vec::new(),
            payload_used: 0,
            position: 0,
            closed: false,
            output: Pending::default(),
        };
        stream.write_all(&[0; 21]).await.unwrap();
        assert!(stream.output.bytes.capacity() < 16_384);
        stream.flush().await.unwrap();
        let payload = vec![7; 16_385];
        let mut first = None;
        for size in [16_385, 1, 8109, 16_384] {
            let n = stream.write(&payload[..size]).await.unwrap();
            assert_eq!(n, size.min(16_384));
            let bytes = &stream.output.bytes;
            assert_eq!(bytes.len(), n + 5);
            let current = (bytes.as_ptr(), bytes.capacity());
            assert_eq!(*first.get_or_insert(current), current);
            stream.flush().await.unwrap();
            assert!(stream.output.bytes.is_empty());
        }
    }
}
