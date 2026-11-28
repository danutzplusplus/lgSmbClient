//! SMB2 header plus request bodies and response parsers (MS-SMB2 2.2).

use crate::wire::{from_utf16le, utf16le, Reader, Writer};
use crate::Error;

pub const HEADER_LEN: usize = 64;
pub const PROTOCOL_ID: [u8; 4] = [0xFE, b'S', b'M', b'B'];
pub const PROTOCOL_ID_ENCRYPTED: [u8; 4] = [0xFD, b'S', b'M', b'B'];

pub const FLAG_SERVER_TO_REDIR: u32 = 0x1;
pub const FLAG_ASYNC: u32 = 0x2;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum Command {
    Negotiate = 0x00,
    SessionSetup = 0x01,
    Logoff = 0x02,
    TreeConnect = 0x03,
    TreeDisconnect = 0x04,
    Create = 0x05,
    Close = 0x06,
    Read = 0x08,
    Ioctl = 0x0B,
    Echo = 0x0D,
    QueryDirectory = 0x0E,
}

pub const DIALECTS: [u16; 5] = [0x0202, 0x0210, 0x0300, 0x0302, 0x0311];

pub const SECURITY_SIGNING_ENABLED: u16 = 0x1;
pub const SECURITY_SIGNING_REQUIRED: u16 = 0x2;
pub const CAP_LARGE_MTU: u32 = 0x4;

pub const SESSION_FLAG_IS_GUEST: u16 = 0x1;
pub const SESSION_FLAG_IS_NULL: u16 = 0x2;
pub const SESSION_FLAG_ENCRYPT_DATA: u16 = 0x4;

pub const SHARE_FLAG_ENCRYPT_DATA: u32 = 0x8000;

pub const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;

pub const FSCTL_PIPE_TRANSCEIVE: u32 = 0x0011_C017;

pub type FileId = [u8; 16];

pub struct RequestHeader {
    pub command: Command,
    pub credit_charge: u16,
    pub credit_request: u16,
    pub message_id: u64,
    pub tree_id: u32,
    pub session_id: u64,
}

impl RequestHeader {
    pub fn write(&self, w: &mut Writer) {
        w.bytes(&PROTOCOL_ID).u16(64).u16(self.credit_charge).u32(0);
        w.u16(self.command as u16).u16(self.credit_request).u32(0).u32(0);
        w.u64(self.message_id).u32(0).u32(self.tree_id).u64(self.session_id).zeros(16);
    }
}

#[derive(Debug)]
pub struct ResponseHeader {
    pub credit_charge: u16,
    pub status: u32,
    pub command: u16,
    pub credits: u16,
    pub flags: u32,
    pub next_command: u32,
    pub message_id: u64,
    pub tree_id: u32,
    pub session_id: u64,
}

impl ResponseHeader {
    pub fn parse(msg: &[u8]) -> Result<Self, Error> {
        let r = Reader::new(msg);
        let proto = r.slice(0, 4)?;
        if proto == PROTOCOL_ID_ENCRYPTED {
            return Err(Error::Unsupported("server sent an encrypted message (SMB3 encryption is not supported yet)".into()));
        }
        if proto != PROTOCOL_ID {
            return Err(Error::Malformed("not an SMB2 message"));
        }
        let flags = r.u32(16)?;
        Ok(Self {
            credit_charge: r.u16(6)?,
            status: r.u32(8)?,
            command: r.u16(12)?,
            credits: r.u16(14)?,
            flags,
            next_command: r.u32(20)?,
            message_id: r.u64(24)?,
            // Async responses carry an AsyncId in place of TreeId.
            tree_id: if flags & FLAG_ASYNC != 0 { 0 } else { r.u32(36)? },
            session_id: r.u64(40)?,
        })
    }
}

/// Reader over a response body (offsets relative to the body, while
/// buffer offsets inside the body are relative to the header start).
pub struct Body<'a> {
    pub msg: &'a [u8],
}

impl<'a> Body<'a> {
    pub fn r(&self) -> Reader<'a> {
        Reader::new(&self.msg[HEADER_LEN.min(self.msg.len())..])
    }

    pub fn buffer(&self, off_from_header: usize, len: usize) -> Result<&'a [u8], Error> {
        Reader::new(self.msg).slice(off_from_header, len)
    }
}

// ---------------------------------------------------------------- NEGOTIATE

pub fn negotiate_request(client_guid: &[u8; 16], salt: &[u8; 32]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(36).u16(DIALECTS.len() as u16).u16(SECURITY_SIGNING_ENABLED).u16(0);
    w.u32(CAP_LARGE_MTU).bytes(client_guid);
    let ctx_offset_pos = w.len();
    w.u32(0).u16(1).u16(0);
    for d in DIALECTS {
        w.u16(d);
    }
    w.align(8);
    let ctx_offset = (HEADER_LEN + w.len()) as u32;
    w.put_u32_at(ctx_offset_pos, ctx_offset);
    // SMB2_PREAUTH_INTEGRITY_CAPABILITIES with SHA-512.
    w.u16(1).u16(38).u32(0);
    w.u16(1).u16(32).u16(1).bytes(salt);
    w.buf
}

pub struct NegotiateResponse {
    pub security_mode: u16,
    pub dialect: u16,
    pub capabilities: u32,
    pub max_transact: u32,
    pub max_read: u32,
}

pub fn parse_negotiate(b: &Body) -> Result<NegotiateResponse, Error> {
    let r = b.r();
    Ok(NegotiateResponse {
        security_mode: r.u16(2)?,
        dialect: r.u16(4)?,
        capabilities: r.u32(24)?,
        max_transact: r.u32(28)?,
        max_read: r.u32(32)?,
    })
}

// ------------------------------------------------------------ SESSION_SETUP

pub fn session_setup_request(security_blob: &[u8]) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(25).u8(0).u8(SECURITY_SIGNING_ENABLED as u8).u32(0).u32(0);
    w.u16((HEADER_LEN + 24) as u16).u16(security_blob.len() as u16).u64(0);
    w.bytes(security_blob);
    w.buf
}

pub fn parse_session_setup(b: &Body) -> Result<(u16, Vec<u8>), Error> {
    let r = b.r();
    let flags = r.u16(2)?;
    let off = r.u16(4)? as usize;
    let len = r.u16(6)? as usize;
    let blob = if len > 0 { b.buffer(off, len)?.to_vec() } else { Vec::new() };
    Ok((flags, blob))
}

// -------------------------------------------------------------- TREE_CONNECT

pub fn tree_connect_request(unc: &str) -> Vec<u8> {
    let path = utf16le(unc);
    let mut w = Writer::new();
    w.u16(9).u16(0).u16((HEADER_LEN + 8) as u16).u16(path.len() as u16).bytes(&path);
    w.buf
}

pub struct TreeConnectResponse {
    pub share_type: u8,
    pub share_flags: u32,
}

pub fn parse_tree_connect(b: &Body) -> Result<TreeConnectResponse, Error> {
    let r = b.r();
    Ok(TreeConnectResponse { share_type: r.u8(2)?, share_flags: r.u32(4)? })
}

pub fn tree_disconnect_request() -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(4).u16(0);
    w.buf
}

// -------------------------------------------------------------------- CREATE

pub struct CreateParams {
    pub desired_access: u32,
    pub share_access: u32,
    pub create_options: u32,
}

pub const OPEN_DIRECTORY: CreateParams = CreateParams {
    // FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES | SYNCHRONIZE
    desired_access: 0x0010_0081,
    share_access: 0x7,
    // FILE_DIRECTORY_FILE
    create_options: 0x1,
};

pub const OPEN_FILE_READ: CreateParams = CreateParams {
    // FILE_GENERIC_READ
    desired_access: 0x0012_0089,
    share_access: 0x7,
    // FILE_NON_DIRECTORY_FILE
    create_options: 0x40,
};

pub const OPEN_PIPE: CreateParams = CreateParams {
    // FILE_GENERIC_READ | FILE_GENERIC_WRITE
    desired_access: 0x0012_019F,
    share_access: 0x3,
    create_options: 0,
};

pub fn create_request(name: &str, p: &CreateParams) -> Vec<u8> {
    let name = utf16le(name);
    let mut w = Writer::new();
    w.u16(57).u8(0).u8(0).u32(2).u64(0).u64(0);
    w.u32(p.desired_access).u32(0).u32(p.share_access);
    // FILE_OPEN
    w.u32(1).u32(p.create_options);
    w.u16((HEADER_LEN + 56) as u16).u16(name.len() as u16).u32(0).u32(0);
    if name.is_empty() {
        // The buffer must be at least one byte even for an empty name.
        w.u8(0);
    } else {
        w.bytes(&name);
    }
    w.buf
}

pub struct CreateResponse {
    pub file_id: FileId,
    pub end_of_file: u64,
    pub attributes: u32,
    pub last_write_time: u64,
}

pub fn parse_create(b: &Body) -> Result<CreateResponse, Error> {
    let r = b.r();
    Ok(CreateResponse {
        last_write_time: r.u64(24)?,
        end_of_file: r.u64(48)?,
        attributes: r.u32(56)?,
        file_id: r.slice(64, 16)?.try_into().unwrap(),
    })
}

pub fn close_request(file_id: &FileId) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(24).u16(0).u32(0).bytes(file_id);
    w.buf
}

// ----------------------------------------------------------- QUERY_DIRECTORY

const FILE_ID_BOTH_DIRECTORY_INFORMATION: u8 = 0x25;
const RESTART_SCANS: u8 = 0x1;

pub fn query_directory_request(file_id: &FileId, first: bool, output_len: u32) -> Vec<u8> {
    let pattern = utf16le("*");
    let mut w = Writer::new();
    w.u16(33).u8(FILE_ID_BOTH_DIRECTORY_INFORMATION).u8(if first { RESTART_SCANS } else { 0 });
    w.u32(0).bytes(file_id);
    w.u16((HEADER_LEN + 32) as u16).u16(pattern.len() as u16).u32(output_len);
    w.bytes(&pattern);
    w.buf
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub is_dir: bool,
    pub hidden: bool,
    pub size: u64,
    /// Last write time as Windows FILETIME (100 ns ticks since 1601).
    pub modified: u64,
}

impl DirEntry {
    /// Last write time in milliseconds since the Unix epoch.
    pub fn modified_unix_ms(&self) -> i64 {
        filetime_to_unix_ms(self.modified)
    }
}

pub fn filetime_to_unix_ms(ft: u64) -> i64 {
    (ft as i64 - 116_444_736_000_000_000) / 10_000
}

pub fn parse_query_directory(b: &Body, out: &mut Vec<DirEntry>) -> Result<(), Error> {
    let r = b.r();
    let off = r.u16(2)? as usize;
    let len = r.u32(4)? as usize;
    let buf = b.buffer(off, len)?;
    let e = Reader::new(buf);
    let mut pos = 0usize;
    loop {
        let next = e.u32(pos)? as usize;
        let attributes = e.u32(pos + 56)?;
        let name_len = e.u32(pos + 60)? as usize;
        let name = from_utf16le(e.slice(pos + 104, name_len)?);
        if name != "." && name != ".." {
            out.push(DirEntry {
                name,
                is_dir: attributes & FILE_ATTRIBUTE_DIRECTORY != 0,
                hidden: attributes & FILE_ATTRIBUTE_HIDDEN != 0,
                size: e.u64(pos + 40)?,
                modified: e.u64(pos + 24)?,
            });
        }
        if next == 0 {
            return Ok(());
        }
        pos += next;
    }
}

// ---------------------------------------------------------------------- READ

pub fn read_request(file_id: &FileId, offset: u64, len: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(49).u8(0x50).u8(0).u32(len).u64(offset).bytes(file_id);
    w.u32(0).u32(0).u32(0).u16(0).u16(0).u8(0);
    w.buf
}

pub fn parse_read(b: &Body) -> Result<Vec<u8>, Error> {
    let r = b.r();
    let off = r.u8(2)? as usize;
    let len = r.u32(4)? as usize;
    Ok(b.buffer(off, len)?.to_vec())
}

// --------------------------------------------------------------------- IOCTL

pub fn ioctl_transceive_request(file_id: &FileId, input: &[u8], max_output: u32) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(57).u16(0).u32(FSCTL_PIPE_TRANSCEIVE).bytes(file_id);
    w.u32((HEADER_LEN + 56) as u32).u32(input.len() as u32).u32(0);
    w.u32(0).u32(0).u32(max_output);
    // SMB2_0_IOCTL_IS_FSCTL
    w.u32(1).u32(0);
    w.bytes(input);
    w.buf
}

pub fn parse_ioctl(b: &Body) -> Result<Vec<u8>, Error> {
    let r = b.r();
    let off = r.u32(32)? as usize;
    let len = r.u32(36)? as usize;
    Ok(if len == 0 { Vec::new() } else { b.buffer(off, len)?.to_vec() })
}

// ---------------------------------------------------------------------- ECHO

pub fn echo_request() -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(4).u16(0);
    w.buf
}

pub fn logoff_request() -> Vec<u8> {
    echo_request()
}
