//! NTLMv2 authentication (MS-NLMP) wrapped in minimal SPNEGO (RFC 4178).

use crate::crypto::{hmac_md5, md4};
use crate::wire::{utf16le, Reader, Writer};
use crate::Error;

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

const NEGOTIATE_UNICODE: u32 = 0x0000_0001;
const REQUEST_TARGET: u32 = 0x0000_0004;
const NEGOTIATE_SIGN: u32 = 0x0000_0010;
const NEGOTIATE_NTLM: u32 = 0x0000_0200;
const NEGOTIATE_ANONYMOUS: u32 = 0x0000_0800;
const ALWAYS_SIGN: u32 = 0x0000_8000;
const EXTENDED_SESSIONSECURITY: u32 = 0x0008_0000;
const NEGOTIATE_TARGET_INFO: u32 = 0x0080_0000;
const NEGOTIATE_128: u32 = 0x2000_0000;
const NEGOTIATE_56: u32 = 0x8000_0000;

// No KEY_EXCH: for NTLMv2 the exported session key is then the session base
// key, which avoids needing RC4.
const CLIENT_FLAGS: u32 = NEGOTIATE_UNICODE
    | REQUEST_TARGET
    | NEGOTIATE_SIGN
    | NEGOTIATE_NTLM
    | ALWAYS_SIGN
    | EXTENDED_SESSIONSECURITY
    | NEGOTIATE_TARGET_INFO
    | NEGOTIATE_128
    | NEGOTIATE_56;

const AV_EOL: u16 = 0;
const AV_TIMESTAMP: u16 = 7;

const NTLM_OID: &[u8] = &[0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a];
const SPNEGO_OID: &[u8] = &[0x2b, 0x06, 0x01, 0x05, 0x05, 0x02];

pub struct Credentials {
    pub user: String,
    pub password: String,
    pub domain: String,
}

impl Credentials {
    pub fn is_anonymous(&self) -> bool {
        self.user.is_empty()
    }
}

pub struct Challenge {
    pub flags: u32,
    pub server_challenge: [u8; 8],
    pub target_info: Vec<u8>,
}

pub fn negotiate_message() -> Vec<u8> {
    let mut w = Writer::new();
    w.bytes(SIGNATURE).u32(1).u32(CLIENT_FLAGS);
    // Empty domain and workstation fields.
    w.u16(0).u16(0).u32(0).u16(0).u16(0).u32(0);
    w.buf
}

pub fn parse_challenge(msg: &[u8]) -> Result<Challenge, Error> {
    let r = Reader::new(msg);
    if r.slice(0, 8)? != SIGNATURE || r.u32(8)? != 2 {
        return Err(Error::Auth("server did not send an NTLM challenge".into()));
    }
    let flags = r.u32(20)?;
    let server_challenge = r.slice(24, 8)?.try_into().unwrap();
    let ti_len = r.u16(40)? as usize;
    let ti_off = r.u32(44)? as usize;
    let target_info = if ti_len > 0 { r.slice(ti_off, ti_len)?.to_vec() } else { Vec::new() };
    Ok(Challenge { flags, server_challenge, target_info })
}

fn av_timestamp(target_info: &[u8]) -> Option<u64> {
    let r = Reader::new(target_info);
    let mut off = 0;
    while let (Ok(id), Ok(len)) = (r.u16(off), r.u16(off + 2)) {
        if id == AV_EOL {
            break;
        }
        if id == AV_TIMESTAMP && len == 8 {
            return r.u64(off + 4).ok();
        }
        off += 4 + len as usize;
    }
    None
}

pub fn nt_owf_v2(creds: &Credentials) -> [u8; 16] {
    let nt_hash = md4(&utf16le(&creds.password));
    let identity = utf16le(&(creds.user.to_uppercase() + &creds.domain));
    hmac_md5(&nt_hash, &[&identity])
}

pub struct AuthResult {
    pub message: Vec<u8>,
    /// None for anonymous sessions, which cannot sign.
    pub session_key: Option<[u8; 16]>,
}

/// Builds the AUTHENTICATE message. `client_challenge` must be random;
/// `now_filetime` is used only when the server omits MsvAvTimestamp.
pub fn authenticate_message(
    creds: &Credentials,
    challenge: &Challenge,
    client_challenge: [u8; 8],
    now_filetime: u64,
) -> AuthResult {
    let (lm, nt, session_key, flags) = if creds.is_anonymous() {
        (vec![0u8], Vec::new(), None, CLIENT_FLAGS | NEGOTIATE_ANONYMOUS)
    } else {
        let key = nt_owf_v2(creds);
        let timestamp = av_timestamp(&challenge.target_info).unwrap_or(now_filetime);
        let mut temp = Writer::new();
        temp.u8(1).u8(1).zeros(6).u64(timestamp).bytes(&client_challenge).zeros(4);
        temp.bytes(&challenge.target_info).zeros(4);
        let proof = hmac_md5(&key, &[&challenge.server_challenge, &temp.buf]);
        let mut nt = proof.to_vec();
        nt.extend_from_slice(&temp.buf);
        let session_base_key = hmac_md5(&key, &[&proof]);
        // When the server supplies a timestamp, MS-NLMP 3.1.5.1.2 says the
        // LM response is sent as zeros.
        (vec![0u8; 24], nt, Some(session_base_key), CLIENT_FLAGS)
    };

    let domain = utf16le(&creds.domain);
    let user = utf16le(&creds.user);
    let workstation = utf16le("WEBOS-TV");
    let flags = flags & (challenge.flags | NEGOTIATE_ANONYMOUS);

    // Fixed header is 64 bytes (no Version, no MIC); payloads follow in order.
    let fields: [&[u8]; 6] = [&lm, &nt, &domain, &user, &workstation, &[]];
    let mut w = Writer::new();
    w.bytes(SIGNATURE).u32(3);
    let mut off = 64u32;
    for f in fields {
        w.u16(f.len() as u16).u16(f.len() as u16).u32(off);
        off += f.len() as u32;
    }
    w.u32(flags);
    for f in fields {
        w.bytes(f);
    }
    AuthResult { message: w.buf, session_key }
}

fn der_len(w: &mut Vec<u8>, len: usize) {
    if len < 0x80 {
        w.push(len as u8);
    } else if len < 0x100 {
        w.extend_from_slice(&[0x81, len as u8]);
    } else {
        w.extend_from_slice(&[0x82, (len >> 8) as u8, len as u8]);
    }
}

fn der(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut v = vec![tag];
    der_len(&mut v, content.len());
    v.extend_from_slice(content);
    v
}

/// SPNEGO NegTokenInit carrying the NTLM NEGOTIATE message.
pub fn spnego_init(ntlm: &[u8]) -> Vec<u8> {
    let mech_types = der(0xa0, &der(0x30, &der(0x06, NTLM_OID)));
    let mech_token = der(0xa2, &der(0x04, ntlm));
    let neg_token_init = der(0xa0, &der(0x30, &[mech_types, mech_token].concat()));
    der(0x60, &[der(0x06, SPNEGO_OID), neg_token_init].concat())
}

/// SPNEGO NegTokenResp carrying the NTLM AUTHENTICATE message.
pub fn spnego_response(ntlm: &[u8]) -> Vec<u8> {
    der(0xa1, &der(0x30, &der(0xa2, &der(0x04, ntlm))))
}

/// Finds the NTLMSSP payload inside a SPNEGO blob (or a raw NTLMSSP blob).
pub fn extract_ntlm(blob: &[u8]) -> Option<&[u8]> {
    blob.windows(SIGNATURE.len())
        .position(|w| w == SIGNATURE)
        .map(|p| &blob[p..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    // MS-NLMP 4.2.4 NTLMv2 test vectors.
    fn creds() -> Credentials {
        Credentials { user: "User".into(), password: "Password".into(), domain: "Domain".into() }
    }

    #[test]
    fn ntowfv2() {
        assert_eq!(hex(&nt_owf_v2(&creds())), "0c868a403bfd7a93a3001ef22ef02e3f");
    }

    #[test]
    fn ntproof_and_session_key() {
        let target_info: Vec<u8> = [
            &[0x02, 0x00, 0x0c, 0x00][..],
            &utf16le("Domain"),
            &[0x01, 0x00, 0x0c, 0x00],
            &utf16le("Server"),
            &[0x00, 0x00, 0x00, 0x00],
        ]
        .concat();
        let challenge = Challenge {
            flags: 0xe28a_8233,
            server_challenge: [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            target_info,
        };
        let auth = authenticate_message(&creds(), &challenge, [0xaa; 8], 0);
        let r = Reader::new(&auth.message);
        let nt_off = r.u32(24).unwrap() as usize;
        assert_eq!(hex(&auth.message[nt_off..nt_off + 16]), "68cd0ab851e51c96aabc927bebef6a1c");
        assert_eq!(hex(&auth.session_key.unwrap()), "8de40ccadbc14a82f15cb0ad0de95ca3");
    }

    #[test]
    fn extracts_ntlm_from_spnego() {
        let blob = spnego_init(&negotiate_message());
        assert_eq!(&extract_ntlm(&blob).unwrap()[..8], SIGNATURE);
    }
}
