// Copyright 2012-2015 clowwindy; Copyright 2015-2015 breakwa11.
// Rust adaptation: soo contributors. Licensed under Apache-2.0; see LICENSE.
use aes::{
    Aes128,
    cipher::{BlockDecrypt, KeyInit},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, Mac};
use md5::{Digest, Md5};
use sha1::Sha1;
use subtle::ConstantTimeEq;

pub fn stream_key(password: &[u8]) -> [u8; 32] {
    // The specified EVP_BytesToKey MD5/count=1 derivation for chacha20-ietf.
    let first = Md5::digest(password);
    let mut second = Md5::new();
    second.update(first);
    second.update(password);
    let mut key = [0; 32];
    key[..16].copy_from_slice(&first);
    key[16..].copy_from_slice(&second.finalize());
    key
}

pub fn user_key(password: &[u8]) -> [u8; 20] {
    Sha1::digest(password).into()
}

pub fn mac(key: &[u8], data: &[u8]) -> [u8; 20] {
    let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(key).expect("HMAC permits every key length");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

pub fn equal(left: &[u8], right: &[u8]) -> bool {
    left.ct_eq(right).into()
}

pub fn decrypt_header(key: &[u8; 20], ciphertext: &[u8; 16]) -> [u8; 16] {
    let material = STANDARD.encode(key) + "auth_aes128_sha1";
    let key = Md5::digest(material.as_bytes());
    let aes = Aes128::new(&key);
    let mut block = (*ciphertext).into();
    // One CBC block with the protocol's all-zero IV is one AES decryption.
    aes.decrypt_block(&mut block);
    block.into()
}

pub fn chunk_key(key: &[u8; 20], sequence: u32) -> [u8; 24] {
    let mut output = [0; 24];
    output[..20].copy_from_slice(key);
    output[20..].copy_from_slice(&sequence.to_le_bytes());
    output
}
