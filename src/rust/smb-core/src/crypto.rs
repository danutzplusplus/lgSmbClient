//! Hashes, MACs, the SP800-108 KDF and SMB2/3 message signing.

use aes::Aes128;
use cmac::Cmac;
use hmac::digest::{Digest, KeyInit, Mac};
use hmac::Hmac;
use md4::Md4;
use md5::Md5;
use sha2::{Sha256, Sha512};

pub fn md4(data: &[u8]) -> [u8; 16] {
    Md4::digest(data).into()
}

pub fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut mac = <Hmac<Md5> as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut mac = <Hmac<Sha256> as KeyInit>::new_from_slice(key).expect("hmac accepts any key length");
    for p in parts {
        mac.update(p);
    }
    mac.finalize().into_bytes().into()
}

pub fn aes_cmac(key: &[u8; 16], data: &[u8]) -> [u8; 16] {
    let mut mac = <Cmac<Aes128> as KeyInit>::new_from_slice(key).expect("16-byte key");
    mac.update(data);
    mac.finalize().into_bytes().into()
}

/// SHA-512 chaining used for the SMB 3.1.1 pre-authentication integrity hash.
pub fn preauth_update(hash: &mut [u8; 64], message: &[u8]) {
    let mut h = Sha512::new();
    h.update(&hash[..]);
    h.update(message);
    hash.copy_from_slice(&h.finalize());
}

/// SP800-108 counter-mode KDF with HMAC-SHA256, producing a 128-bit key
/// (MS-SMB2 3.1.4.2).
pub fn kdf(key: &[u8], label: &[u8], context: &[u8]) -> [u8; 16] {
    let out = hmac_sha256(
        key,
        &[&1u32.to_be_bytes(), label, &[0u8], context, &128u32.to_be_bytes()],
    );
    out[..16].try_into().unwrap()
}

#[derive(Clone)]
pub enum Signer {
    /// SMB 2.0.2 / 2.1: HMAC-SHA256 keyed with the session key.
    HmacSha256([u8; 16]),
    /// SMB 3.x: AES-128-CMAC keyed with a derived signing key.
    AesCmac([u8; 16]),
}

pub const SIGNATURE_OFFSET: usize = 48;
pub const FLAGS_OFFSET: usize = 16;
pub const FLAG_SIGNED: u32 = 0x0000_0008;

impl Signer {
    pub fn for_session(dialect: u16, session_key: &[u8; 16], preauth: &[u8; 64]) -> Signer {
        match dialect {
            0x0202 | 0x0210 => Signer::HmacSha256(*session_key),
            0x0311 => Signer::AesCmac(kdf(session_key, b"SMBSigningKey\0", preauth)),
            _ => Signer::AesCmac(kdf(session_key, b"SMB2AESCMAC\0", b"SmbSign\0")),
        }
    }

    /// Signs an SMB2 message in place (header + body, no transport framing).
    pub fn sign(&self, msg: &mut [u8]) {
        let flags = u32::from_le_bytes(msg[FLAGS_OFFSET..FLAGS_OFFSET + 4].try_into().unwrap());
        msg[FLAGS_OFFSET..FLAGS_OFFSET + 4].copy_from_slice(&(flags | FLAG_SIGNED).to_le_bytes());
        msg[SIGNATURE_OFFSET..SIGNATURE_OFFSET + 16].fill(0);
        let sig: [u8; 16] = match self {
            Signer::HmacSha256(k) => hmac_sha256(k, &[msg])[..16].try_into().unwrap(),
            Signer::AesCmac(k) => aes_cmac(k, msg),
        };
        msg[SIGNATURE_OFFSET..SIGNATURE_OFFSET + 16].copy_from_slice(&sig);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    #[test]
    fn md4_vector() {
        // RFC 1320 test suite.
        assert_eq!(hex(&md4(b"abc")), "a448017aaf21d8525fc10ae87aa6729d");
    }

    #[test]
    fn aes_cmac_vector() {
        // RFC 4493 example 2.
        let key: [u8; 16] = [
            0x2b, 0x7e, 0x15, 0x16, 0x28, 0xae, 0xd2, 0xa6, 0xab, 0xf7, 0x15, 0x88, 0x09, 0xcf,
            0x4f, 0x3c,
        ];
        let msg = [
            0x6b, 0xc1, 0xbe, 0xe2, 0x2e, 0x40, 0x9f, 0x96, 0xe9, 0x3d, 0x7e, 0x11, 0x73, 0x93,
            0x17, 0x2a,
        ];
        assert_eq!(hex(&aes_cmac(&key, &msg)), "070a16b46b4d4144f79bdd9dd04a287c");
    }
}
