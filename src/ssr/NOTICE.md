# ShadowsocksR protocol attribution

The native Rust implementation in this directory follows the Apache-2.0
reference implementation at `ssrlive/shadowsocksr`, revision
`046078c9568bee891f0ac74085ee82fc08e99e3e`:

- `shadowsocks/obfsplugin/auth.py` and `obfs_tls.py`: Copyright 2015-2015 breakwa11.
- `shadowsocks/encrypt.py`: Copyright 2012-2015 clowwindy.

Reference: https://github.com/ssrlive/shadowsocksr/tree/046078c9568bee891f0ac74085ee82fc08e99e3e

The Apache License, Version 2.0 is reproduced in `LICENSE`. The implementation
has been rewritten for Rust asynchronous I/O, explicit ordinary-user identity,
bounded framing, constant-time MAC comparison, and process-local replay checks.
Cryptographic primitives come from RustCrypto libraries. No external proxy core
is used at runtime. Fake TLS record framing implements the SSR obfuscation
protocol; it is not a general TLS endpoint.

Supported combination: `chacha20-ietf`, `auth_aes128_sha1`,
`tls1.2_ticket_auth`, with an SSPanel carrier password and ordinary-user
`uid:password` authentication. TCP and UDP are supported; compatible/raw fallback
and other SSR algorithms are deliberately not enabled. UDP responses use the
carrier stream key for their authentication tag, as required by the reference.

The caller owns handshake/idle deadlines, destination policy, authorization,
revocation, relay, traffic accounting, and UDP association limits. Handshake
replay state must survive authenticator refresh by reusing `Arc<ReplayCache>`.
The default cache bounds client windows and recent TLS hellos separately at
262144 entries. Each `(uid, client_id)` uses a 4096-bit connection sequence window,
retained for the complete two-day timestamp acceptance interval after its last
accepted connection. Out-of-order connections inside this window are accepted
once; earlier sequence numbers are rejected. TLS hello deduplication uses the
reference implementation's five-minute lifetime. When full, a cache rejects new
entries without evicting live records. Capacity is configurable with
`ReplayCache::new`. Cache state is process-local and does not persist across
restarts. The SSR UDP format has no timestamp or sequence number; it authenticates
datagrams but does not provide replay rejection.
