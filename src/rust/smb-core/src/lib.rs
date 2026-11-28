//! Sans-IO SMB2/3 client.
//!
//! The [`Client`] never touches a socket. The driver (a native `TcpStream`
//! loop, or the Node.js webOS service via wasm) moves bytes:
//!
//! 1. call an operation (`login`, `list_dir`, `read`, ...) to get an [`OpId`];
//! 2. write [`Client::take_outgoing`] to the TCP connection to port 445;
//! 3. pass every received chunk to [`Client::feed`];
//! 4. drain [`Client::poll_completion`] for finished operations.

mod client;
pub mod crypto;
pub mod msg;
pub mod ntlm;
pub mod rpc;
pub mod status;
pub mod wire;

pub use client::{Client, ClientConfig, Completion, Env, FileHandle, OpId, Output, TreeId};
pub use msg::DirEntry;
pub use rpc::ShareInfo;

#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("{context}: {} (NTSTATUS 0x{code:08x})", status::describe(*code))]
    Status { code: u32, context: &'static str },
    #[error("malformed message: {0}")]
    Malformed(&'static str),
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("RPC error: {0}")]
    Rpc(String),
    #[error("not logged in")]
    NotLoggedIn,
    #[error("invalid file handle")]
    InvalidHandle,
    #[error("connection closed")]
    ConnectionClosed,
    #[error("invalid state: {0}")]
    State(&'static str),
}

impl Error {
    pub fn ntstatus(&self) -> Option<u32> {
        match self {
            Error::Status { code, .. } => Some(*code),
            _ => None,
        }
    }

    /// True when the caller should reconnect and log in again.
    pub fn needs_reconnect(&self) -> bool {
        match self {
            Error::Status { code, .. } => status::is_session_lost(*code),
            Error::ConnectionClosed | Error::NotLoggedIn => true,
            _ => false,
        }
    }
}
