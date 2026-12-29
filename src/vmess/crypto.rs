// VMess protocol derivation. Recursive HMAC construction adapted from shoes;
// see LICENSE and SOURCES.md. All cipher operations use AWS-LC.
use crate::Error;
use aws_lc_rs::{
    aead::{self, Aad, LessSafeKey, Nonce, UnboundKey},
    cipher::{self, DecryptingKey, DecryptionContext, UnboundCipherKey},
};
use md5::{Digest, Md5};
use sha2::Sha256;

#[derive(Clone)]
enum Hash {
    Sha(Sha256),
    Hmac { inner: Box<Hash>, outer: Box<Hash> },
}
impl Hash {
    fn keyed(key: &[u8], base: Self) -> Self {
        // All VMess KDF path constants and inputs are at most 64 bytes.
        assert!(key.len() <= 64);
        let mut ipad = [0x36; 64];
        let mut opad = [0x5c; 64];
        for (i, byte) in key.iter().enumerate() {
            ipad[i] ^= byte;
            opad[i] ^= byte;
        }
        let mut inner = base.clone();
        let mut outer = base;
        inner.update(&ipad);
        outer.update(&opad);
        Self::Hmac {
            inner: Box::new(inner),
            outer: Box::new(outer),
        }
    }
    fn update(&mut self, bytes: &[u8]) {
        match self {
            Self::Sha(s) => s.update(bytes),
            Self::Hmac { inner, .. } => inner.update(bytes),
        }
    }
    fn finish(self) -> [u8; 32] {
        match self {
            Self::Sha(s) => s.finalize().into(),
            Self::Hmac { inner, mut outer } => {
                outer.update(&inner.finish());
                outer.finish()
            }
        }
    }
}
pub(super) fn kdf(key: &[u8], path: &[&[u8]]) -> [u8; 32] {
    let mut hash = Hash::keyed(b"VMess AEAD KDF", Hash::Sha(Sha256::new()));
    for part in path {
        hash = Hash::keyed(part, hash);
    }
    hash.update(key);
    hash.finish()
}
pub(super) fn md5(bytes: &[u8]) -> [u8; 16] {
    Md5::digest(bytes).into()
}
pub(super) fn sha256_16(bytes: &[u8]) -> [u8; 16] {
    let digest = Sha256::digest(bytes);
    let mut out = [0; 16];
    out.copy_from_slice(&digest[..16]);
    out
}
pub(super) fn command_key(uuid: &[u8; 16]) -> [u8; 16] {
    let mut hash = Md5::new();
    hash.update(uuid);
    hash.update(b"c48619fe-8f02-49e0-b9e9-edf763e17e21");
    hash.finalize().into()
}
pub(super) fn auth_key(key: &[u8; 16]) -> Result<DecryptingKey, Error> {
    let derived = kdf(key, &[b"AES Auth ID Encryption"]);
    let key = UnboundCipherKey::new(&cipher::AES_128, &derived[..16]).map_err(|_| Error::Config)?;
    DecryptingKey::ecb(key).map_err(|_| Error::Config)
}
pub(super) fn auth_timestamp(key: &DecryptingKey, mut block: [u8; 16]) -> Option<u64> {
    key.decrypt(&mut block, DecryptionContext::None).ok()?;
    let check = u32::from_be_bytes(block[12..].try_into().ok()?);
    if check != crc32fast::hash(&block[..12]) {
        return None;
    }
    Some(u64::from_be_bytes(block[..8].try_into().ok()?))
}
#[derive(Clone, Copy)]
pub(super) enum Cipher {
    Aes,
    ChaCha,
}
impl Cipher {
    pub(super) fn key(self, key: &[u8; 16]) -> Result<LessSafeKey, Error> {
        let raw = match self {
            Self::Aes => UnboundKey::new(&aead::AES_128_GCM, key),
            Self::ChaCha => {
                let first = md5(key);
                let second = md5(&first);
                let mut expanded = [0; 32];
                expanded[..16].copy_from_slice(&first);
                expanded[16..].copy_from_slice(&second);
                UnboundKey::new(&aead::CHACHA20_POLY1305, &expanded)
            }
        }
        .map_err(|_| Error::Protocol)?;
        Ok(LessSafeKey::new(raw))
    }
}
fn aes(key: &[u8]) -> Result<LessSafeKey, Error> {
    Ok(LessSafeKey::new(
        UnboundKey::new(&aead::AES_128_GCM, key).map_err(|_| Error::Protocol)?,
    ))
}
fn nonce(bytes: &[u8]) -> Result<Nonce, Error> {
    Nonce::try_assume_unique_for_key(bytes).map_err(|_| Error::Protocol)
}
pub(super) fn open(key: &[u8], iv: &[u8], aad: &[u8], data: &mut Vec<u8>) -> Result<(), Error> {
    let n = aes(key)?
        .open_in_place(nonce(iv)?, Aad::from(aad), data)
        .map_err(|_| Error::Auth)?
        .len();
    data.truncate(n);
    Ok(())
}
pub(super) fn seal(key: &[u8], iv: &[u8], aad: &[u8], data: &mut Vec<u8>) -> Result<(), Error> {
    aes(key)?
        .seal_in_place_append_tag(nonce(iv)?, Aad::from(aad), data)
        .map_err(|_| Error::Protocol)
}
pub(super) fn response(auth: u8, key: &[u8; 16], iv: &[u8; 16]) -> Result<Vec<u8>, Error> {
    let lk = kdf(key, &[b"AEAD Resp Header Len Key"]);
    let ln = kdf(iv, &[b"AEAD Resp Header Len IV"]);
    let hk = kdf(key, &[b"AEAD Resp Header Key"]);
    let hn = kdf(iv, &[b"AEAD Resp Header IV"]);
    let mut length = vec![0, 4];
    seal(&lk[..16], &ln[..12], &[], &mut length)?;
    let mut header = vec![auth, 0, 0, 0];
    seal(&hk[..16], &hn[..12], &[], &mut header)?;
    length.extend(header);
    Ok(length)
}
pub(super) fn fnv(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811c9dc5, |hash, byte| {
        (hash ^ u32::from(*byte)).wrapping_mul(16777619)
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn official_v2fly_kdf_vector() {
        assert_eq!(
            hex::encode(kdf(
                b"Demo Key for KDF Value Test",
                &[
                    b"Demo Path for KDF Value Test",
                    b"Demo Path for KDF Value Test2",
                    b"Demo Path for KDF Value Test3"
                ]
            )),
            "53e9d7e1bd7bd25022b71ead07d8a596efc8a845c7888652fd684b4903dc8892"
        );
    }
}
