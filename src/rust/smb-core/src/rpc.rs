//! Just enough DCE/RPC (C706) and NDR to call srvsvc NetrShareEnum level 1
//! over the `\PIPE\srvsvc` named pipe.

use crate::wire::{from_utf16le, utf16le, Reader, Writer};
use crate::Error;

const PTYPE_REQUEST: u8 = 0;
const PTYPE_RESPONSE: u8 = 2;
const PTYPE_FAULT: u8 = 3;
const PTYPE_BIND: u8 = 11;
const PTYPE_BIND_ACK: u8 = 12;
const PFC_FIRST_FRAG: u8 = 0x1;
const PFC_LAST_FRAG: u8 = 0x2;

const MAX_FRAG: u16 = 4280;
const OPNUM_NETR_SHARE_ENUM: u16 = 15;

// 4b324fc8-1670-01d3-1278-5a47bf6ee188 v3.0
const SRVSVC_UUID: [u8; 16] = [
    0xc8, 0x4f, 0x32, 0x4b, 0x70, 0x16, 0xd3, 0x01, 0x12, 0x78, 0x5a, 0x47, 0xbf, 0x6e, 0xe1, 0x88,
];
// 8a885d04-1ceb-11c9-9fe8-08002b104860 v2 (NDR)
const NDR_UUID: [u8; 16] = [
    0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60,
];

pub const STYPE_DISKTREE: u32 = 0;
pub const STYPE_SPECIAL: u32 = 0x8000_0000;

fn header(w: &mut Writer, ptype: u8, call_id: u32) -> usize {
    w.u8(5).u8(0).u8(ptype).u8(PFC_FIRST_FRAG | PFC_LAST_FRAG);
    // Little-endian integers, ASCII characters, IEEE floats.
    w.bytes(&[0x10, 0, 0, 0]);
    let frag_len_pos = w.len();
    w.u16(0).u16(0).u32(call_id);
    frag_len_pos
}

pub fn bind(call_id: u32) -> Vec<u8> {
    let mut w = Writer::new();
    let flp = header(&mut w, PTYPE_BIND, call_id);
    w.u16(MAX_FRAG).u16(MAX_FRAG).u32(0);
    w.u8(1).zeros(3);
    w.u16(0).u8(1).u8(0);
    w.bytes(&SRVSVC_UUID).u16(3).u16(0);
    w.bytes(&NDR_UUID).u32(2);
    let len = w.len() as u16;
    w.put_u16_at(flp, len);
    w.buf
}

fn ndr_string(w: &mut Writer, s: &str) {
    let mut chars = utf16le(s);
    chars.extend_from_slice(&[0, 0]);
    let count = (chars.len() / 2) as u32;
    w.u32(count).u32(0).u32(count).bytes(&chars).align(4);
}

pub fn share_enum_request(call_id: u32, server: &str) -> Vec<u8> {
    let mut stub = Writer::new();
    stub.u32(0x0002_0000);
    ndr_string(&mut stub, &format!("\\\\{server}"));
    // SHARE_ENUM_STRUCT { Level = 1, union switch = 1, SHARE_INFO_1_CONTAINER* }
    stub.u32(1).u32(1).u32(0x0002_0004);
    // Empty container: EntriesRead = 0, Buffer = NULL.
    stub.u32(0).u32(0);
    // PreferedMaximumLength, then ResumeHandle pointer and value.
    stub.u32(0xFFFF_FFFF).u32(0x0002_0008).u32(0);

    let mut w = Writer::new();
    let flp = header(&mut w, PTYPE_REQUEST, call_id);
    w.u32(stub.len() as u32).u16(0).u16(OPNUM_NETR_SHARE_ENUM);
    w.bytes(&stub.buf);
    let len = w.len() as u16;
    w.put_u16_at(flp, len);
    w.buf
}

/// Result of feeding pipe bytes into [`Reassembler`].
pub enum Pdu {
    /// More bytes are needed before the response is complete.
    Incomplete,
    BindAck,
    /// Complete stub data of a (possibly multi-fragment) response.
    Response(Vec<u8>),
}

/// Collects pipe output until the last fragment of a PDU has arrived.
#[derive(Default)]
pub struct Reassembler {
    buf: Vec<u8>,
    stub: Vec<u8>,
}

impl Reassembler {
    pub fn push(&mut self, data: &[u8]) -> Result<Pdu, Error> {
        self.buf.extend_from_slice(data);
        loop {
            let r = Reader::new(&self.buf);
            let Ok(frag_len) = r.u16(8) else { return Ok(Pdu::Incomplete) };
            let frag_len = frag_len as usize;
            if self.buf.len() < frag_len {
                return Ok(Pdu::Incomplete);
            }
            let ptype = r.u8(2)?;
            let flags = r.u8(3)?;
            match ptype {
                PTYPE_BIND_ACK => {
                    self.buf.drain(..frag_len);
                    return Ok(Pdu::BindAck);
                }
                PTYPE_RESPONSE => {
                    let auth_len = r.u16(10)? as usize;
                    let end = frag_len - auth_len - if auth_len > 0 { 8 } else { 0 };
                    self.stub.extend_from_slice(r.slice(24, end.saturating_sub(24))?);
                    self.buf.drain(..frag_len);
                    if flags & PFC_LAST_FRAG != 0 {
                        return Ok(Pdu::Response(std::mem::take(&mut self.stub)));
                    }
                }
                PTYPE_FAULT => {
                    let status = r.u32(24).unwrap_or(0);
                    return Err(Error::Rpc(format!("RPC fault 0x{status:08x}")));
                }
                13 => return Err(Error::Rpc("RPC bind rejected".into())),
                other => return Err(Error::Rpc(format!("unexpected RPC packet type {other}"))),
            }
        }
    }

    pub fn pending_bytes(&self) -> usize {
        self.buf.len()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShareInfo {
    pub name: String,
    pub share_type: u32,
    pub comment: String,
}

impl ShareInfo {
    /// Ordinary disk shares, excluding IPC$, printers and admin shares.
    pub fn is_browsable_disk(&self) -> bool {
        self.share_type & 0xFF == STYPE_DISKTREE && self.share_type & STYPE_SPECIAL == 0
    }
}

struct Ndr<'a> {
    r: Reader<'a>,
    pos: usize,
}

impl Ndr<'_> {
    fn u32(&mut self) -> Result<u32, Error> {
        self.pos = (self.pos + 3) & !3;
        let v = self.r.u32(self.pos)?;
        self.pos += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, Error> {
        let _max = self.u32()?;
        let _offset = self.u32()?;
        let actual = self.u32()? as usize;
        let bytes = self.r.slice(self.pos, actual * 2)?;
        self.pos += actual * 2;
        Ok(from_utf16le(bytes).trim_end_matches('\0').to_string())
    }
}

pub fn parse_share_enum(stub: &[u8]) -> Result<Vec<ShareInfo>, Error> {
    let mut n = Ndr { r: Reader::new(stub), pos: 0 };
    let _level = n.u32()?;
    let _switch = n.u32()?;
    let container_ptr = n.u32()?;
    if container_ptr == 0 {
        return Ok(Vec::new());
    }
    let count = n.u32()? as usize;
    let buffer_ptr = n.u32()?;
    if buffer_ptr == 0 || count == 0 {
        return Ok(Vec::new());
    }
    let _max_count = n.u32()?;
    let mut fixed = Vec::with_capacity(count.min(1024));
    for _ in 0..count {
        let name_ptr = n.u32()?;
        let share_type = n.u32()?;
        let comment_ptr = n.u32()?;
        fixed.push((name_ptr, share_type, comment_ptr));
    }
    let mut shares = Vec::with_capacity(fixed.len());
    for (name_ptr, share_type, comment_ptr) in fixed {
        let name = if name_ptr != 0 { n.string()? } else { String::new() };
        let comment = if comment_ptr != 0 { n.string()? } else { String::new() };
        shares.push(ShareInfo { name, share_type, comment });
    }
    Ok(shares)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stub_with(shares: &[(&str, u32, &str)]) -> Vec<u8> {
        let mut w = Writer::new();
        w.u32(1).u32(1).u32(0x20000).u32(shares.len() as u32).u32(0x20004);
        w.u32(shares.len() as u32);
        for (i, (_, t, _)) in shares.iter().enumerate() {
            w.u32(0x20008 + i as u32 * 8).u32(*t).u32(0x2000c + i as u32 * 8);
        }
        for (name, _, comment) in shares {
            ndr_string(&mut w, name);
            ndr_string(&mut w, comment);
        }
        w.u32(shares.len() as u32).u32(0).u32(0);
        w.buf
    }

    #[test]
    fn parses_share_list() {
        let stub = stub_with(&[("Media", 0, "Videos"), ("IPC$", 0x8000_0003, "IPC"), ("Public", 0, "")]);
        let shares = parse_share_enum(&stub).unwrap();
        let names: Vec<_> = shares.iter().filter(|s| s.is_browsable_disk()).map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Media", "Public"]);
        assert_eq!(shares[0].comment, "Videos");
    }

    #[test]
    fn reassembles_fragments() {
        let frag = |flags: u8, stub: &[u8]| {
            let mut w = Writer::new();
            w.u8(5).u8(0).u8(PTYPE_RESPONSE).u8(flags).bytes(&[0x10, 0, 0, 0]);
            w.u16(24 + stub.len() as u16).u16(0).u32(1).u32(0).u16(0).u8(0).u8(0);
            w.bytes(stub);
            w.buf
        };
        let a = frag(PFC_FIRST_FRAG, b"abc");
        let b = frag(PFC_LAST_FRAG, b"def");
        let mut r = Reassembler::default();
        assert!(matches!(r.push(&a[..10]).unwrap(), Pdu::Incomplete));
        assert!(matches!(r.push(&a[10..]).unwrap(), Pdu::Incomplete));
        match r.push(&b).unwrap() {
            Pdu::Response(s) => assert_eq!(s, b"abcdef"),
            _ => panic!("expected response"),
        }
    }
}
