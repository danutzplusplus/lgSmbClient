//! The connection state machine: credits, message ids, signing, and the
//! multi-step operations built on top of single SMB2 requests.

use std::collections::{HashMap, VecDeque};

use crate::crypto::{preauth_update, Signer};
use crate::msg::{self, Body, Command, FileId, RequestHeader, ResponseHeader, HEADER_LEN};
use crate::ntlm::{self, Credentials};
use crate::rpc::{self, Pdu, Reassembler};
use crate::status;
use crate::{DirEntry, Error, ShareInfo};

pub type OpId = u32;
pub type TreeId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FileHandle(pub u32);

/// Platform services the protocol needs but must not own.
pub trait Env {
    /// Fills `buf` with cryptographically secure random bytes.
    fn random(&mut self, buf: &mut [u8]);
    /// Current time as a Windows FILETIME (100 ns ticks since 1601-01-01).
    fn now_filetime(&mut self) -> u64;
}

pub struct ClientConfig {
    /// Host name or IP used in UNC paths (`\\server\share`).
    pub server: String,
    /// Upper bound for a single READ; further clamped by the server.
    pub max_read_chunk: u32,
}

impl ClientConfig {
    pub fn new(server: impl Into<String>) -> Self {
        Self { server: server.into(), max_read_chunk: 1024 * 1024 }
    }
}

#[derive(Debug)]
pub enum Output {
    LoggedIn { dialect: u16, guest: bool, signing: bool },
    Shares(Vec<ShareInfo>),
    Tree(TreeId),
    Dir(Vec<DirEntry>),
    Opened { handle: FileHandle, size: u64, modified: u64 },
    Data(Vec<u8>),
    Done,
}

#[derive(Debug)]
pub struct Completion {
    pub op: OpId,
    pub result: Result<Output, Error>,
}

enum LoginStage {
    Negotiate,
    Challenge,
    Authenticate { session_key: Option<[u8; 16]> },
}

enum ShareStage {
    TreeConnect,
    OpenPipe,
    Bind,
    Enumerate,
}

enum Op {
    Login { stage: LoginStage, creds: Credentials },
    TreeConnect,
    TreeDisconnect,
    ListDir { tree: TreeId, file_id: Option<FileId>, entries: Vec<DirEntry> },
    Open { tree: TreeId },
    Read,
    Close,
    Echo,
    ListShares { stage: ShareStage, tree: TreeId, file_id: Option<FileId>, reasm: Reassembler },
    /// Fire-and-forget cleanup (closing handles after an error); never reported.
    Internal,
}

enum Step {
    Continue(Op),
    Complete(Result<Output, Error>),
}

struct Queued {
    op: OpId,
    command: Command,
    tree_id: TreeId,
    body: Vec<u8>,
    charge: u16,
}

#[derive(PartialEq, Eq)]
enum State {
    Fresh,
    LoggingIn,
    Ready,
    Closed,
}

const CREDIT_REQUEST: u16 = 64;
const DIR_OUTPUT_LEN: u32 = 64 * 1024;
const PIPE_MAX_OUTPUT: u32 = 64 * 1024;

pub struct Client {
    cfg: ClientConfig,
    env: Box<dyn Env>,
    state: State,

    dialect: u16,
    multi_credit: bool,
    max_read: u32,
    signing_required: bool,
    signer: Option<Signer>,
    sign_requests: bool,
    session_id: u64,
    conn_hash: [u8; 64],
    session_hash: [u8; 64],

    credits: u32,
    next_message_id: u64,
    next_op: OpId,
    next_handle: u32,

    queue: VecDeque<Queued>,
    in_flight: HashMap<u64, OpId>,
    ops: HashMap<OpId, Op>,
    handles: HashMap<FileHandle, (TreeId, FileId)>,
    completions: VecDeque<Completion>,

    inbuf: Vec<u8>,
    outbuf: Vec<u8>,
}

impl Client {
    pub fn new(cfg: ClientConfig, env: Box<dyn Env>) -> Self {
        Self {
            cfg,
            env,
            state: State::Fresh,
            dialect: 0,
            multi_credit: false,
            max_read: 64 * 1024,
            signing_required: false,
            signer: None,
            sign_requests: false,
            session_id: 0,
            conn_hash: [0; 64],
            session_hash: [0; 64],
            credits: 1,
            next_message_id: 0,
            next_op: 1,
            next_handle: 1,
            queue: VecDeque::new(),
            in_flight: HashMap::new(),
            ops: HashMap::new(),
            handles: HashMap::new(),
            completions: VecDeque::new(),
            inbuf: Vec::new(),
            outbuf: Vec::new(),
        }
    }

    pub fn is_ready(&self) -> bool {
        self.state == State::Ready
    }

    pub fn dialect(&self) -> u16 {
        self.dialect
    }

    /// Largest READ length the server will accept in one request.
    pub fn max_read_size(&self) -> u32 {
        self.read_limit()
    }

    // ------------------------------------------------------------ public ops

    /// NEGOTIATE + NTLMv2 SESSION_SETUP. An empty `user` logs in anonymously.
    pub fn login(&mut self, user: &str, password: &str, domain: &str) -> OpId {
        let op = self.alloc_op();
        if self.state != State::Fresh {
            return self.fail_now(op, Error::State("login may only be called once per connection"));
        }
        self.state = State::LoggingIn;
        let mut guid = [0u8; 16];
        let mut salt = [0u8; 32];
        self.env.random(&mut guid);
        self.env.random(&mut salt);
        let creds = Credentials { user: user.into(), password: password.into(), domain: domain.into() };
        self.ops.insert(op, Op::Login { stage: LoginStage::Negotiate, creds });
        self.enqueue(op, Command::Negotiate, 0, msg::negotiate_request(&guid, &salt), 0);
        op
    }

    pub fn tree_connect(&mut self, share: &str) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        let unc = format!("\\\\{}\\{}", self.cfg.server, share);
        self.ops.insert(op, Op::TreeConnect);
        self.enqueue(op, Command::TreeConnect, 0, msg::tree_connect_request(&unc), 1);
        op
    }

    pub fn tree_disconnect(&mut self, tree: TreeId) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        self.ops.insert(op, Op::TreeDisconnect);
        self.enqueue(op, Command::TreeDisconnect, tree, msg::tree_disconnect_request(), 1);
        op
    }

    /// Lists disk shares via srvsvc NetrShareEnum on IPC$.
    pub fn list_shares(&mut self) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        let unc = format!("\\\\{}\\IPC$", self.cfg.server);
        self.ops.insert(
            op,
            Op::ListShares { stage: ShareStage::TreeConnect, tree: 0, file_id: None, reasm: Reassembler::default() },
        );
        self.enqueue(op, Command::TreeConnect, 0, msg::tree_connect_request(&unc), 1);
        op
    }

    /// Lists a directory. `path` uses `/` or `\`, relative to the share root.
    pub fn list_dir(&mut self, tree: TreeId, path: &str) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        self.ops.insert(op, Op::ListDir { tree, file_id: None, entries: Vec::new() });
        let body = msg::create_request(&smb_path(path), &msg::OPEN_DIRECTORY);
        self.enqueue(op, Command::Create, tree, body, 1);
        op
    }

    /// Opens a file for reading; completes with [`Output::Opened`].
    pub fn open(&mut self, tree: TreeId, path: &str) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        self.ops.insert(op, Op::Open { tree });
        let body = msg::create_request(&smb_path(path), &msg::OPEN_FILE_READ);
        self.enqueue(op, Command::Create, tree, body, 1);
        op
    }

    /// Reads up to `len` bytes (clamped to [`Self::max_read_size`]). An empty
    /// [`Output::Data`] means end of file.
    pub fn read(&mut self, handle: FileHandle, offset: u64, len: u32) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        let Some(&(tree, file_id)) = self.handles.get(&handle) else {
            return self.fail_now(op, Error::InvalidHandle);
        };
        let len = len.min(self.read_limit()).max(1);
        self.ops.insert(op, Op::Read);
        let charge = self.charge_for(len);
        self.enqueue(op, Command::Read, tree, msg::read_request(&file_id, offset, len), charge);
        op
    }

    pub fn close(&mut self, handle: FileHandle) -> OpId {
        let op = self.alloc_op();
        let Some((tree, file_id)) = self.handles.remove(&handle) else {
            return self.fail_now(op, Error::InvalidHandle);
        };
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        self.ops.insert(op, Op::Close);
        self.enqueue(op, Command::Close, tree, msg::close_request(&file_id), 1);
        op
    }

    /// Keep-alive round trip.
    pub fn echo(&mut self) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        self.ops.insert(op, Op::Echo);
        self.enqueue(op, Command::Echo, 0, msg::echo_request(), 1);
        op
    }

    /// Ends the session; the connection can be closed afterwards.
    pub fn logoff(&mut self) -> OpId {
        let op = self.alloc_op();
        if let Err(e) = self.require_ready() {
            return self.fail_now(op, e);
        }
        self.ops.insert(op, Op::Echo);
        self.enqueue(op, Command::Logoff, 0, msg::logoff_request(), 1);
        op
    }

    // ------------------------------------------------------------- transport

    /// Bytes to write to the TCP connection (already framed).
    pub fn take_outgoing(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.outbuf)
    }

    pub fn has_outgoing(&self) -> bool {
        !self.outbuf.is_empty()
    }

    /// Consumes bytes received from the TCP connection. A returned error is
    /// fatal: the connection is unusable and all pending operations failed.
    pub fn feed(&mut self, data: &[u8]) -> Result<(), Error> {
        self.inbuf.extend_from_slice(data);
        let mut pos = 0;
        let result = loop {
            let avail = &self.inbuf[pos..];
            if avail.len() < 4 {
                break Ok(());
            }
            if avail[0] != 0 {
                break Err(Error::Malformed("bad direct-TCP frame"));
            }
            let len = u32::from_be_bytes([0, avail[1], avail[2], avail[3]]) as usize;
            if avail.len() < 4 + len {
                break Ok(());
            }
            let frame = avail[4..4 + len].to_vec();
            pos += 4 + len;
            if let Err(e) = self.handle_frame(&frame) {
                break Err(e);
            }
        };
        self.inbuf.drain(..pos);
        if let Err(e) = &result {
            self.fail_all(e.clone());
        }
        self.pump();
        result
    }

    /// Call when the TCP connection drops; fails every pending operation.
    pub fn connection_closed(&mut self) {
        self.fail_all(Error::ConnectionClosed);
    }

    pub fn poll_completion(&mut self) -> Option<Completion> {
        self.completions.pop_front()
    }

    // -------------------------------------------------------------- internals

    fn alloc_op(&mut self) -> OpId {
        let op = self.next_op;
        self.next_op = self.next_op.wrapping_add(1).max(1);
        op
    }

    fn fail_now(&mut self, op: OpId, e: Error) -> OpId {
        self.completions.push_back(Completion { op, result: Err(e) });
        op
    }

    fn require_ready(&self) -> Result<(), Error> {
        match self.state {
            State::Ready => Ok(()),
            State::Closed => Err(Error::ConnectionClosed),
            _ => Err(Error::NotLoggedIn),
        }
    }

    fn fail_all(&mut self, e: Error) {
        self.state = State::Closed;
        self.queue.clear();
        self.in_flight.clear();
        self.handles.clear();
        let mut ops: Vec<_> = self.ops.drain().collect();
        ops.sort_by_key(|(id, _)| *id);
        for (op, kind) in ops {
            if !matches!(kind, Op::Internal) {
                self.completions.push_back(Completion { op, result: Err(e.clone()) });
            }
        }
    }

    fn read_limit(&self) -> u32 {
        let protocol_max = if self.multi_credit { self.max_read } else { self.max_read.min(64 * 1024) };
        protocol_max.min(self.cfg.max_read_chunk).max(1)
    }

    fn charge_for(&self, len: u32) -> u16 {
        if self.multi_credit {
            (len.saturating_sub(1) / 65536 + 1) as u16
        } else {
            1
        }
    }

    fn enqueue(&mut self, op: OpId, command: Command, tree_id: TreeId, body: Vec<u8>, charge: u16) {
        self.queue.push_back(Queued { op, command, tree_id, body, charge });
        self.pump();
    }

    /// Sends queued requests while credits allow.
    fn pump(&mut self) {
        while let Some(q) = self.queue.front() {
            let cost = q.charge.max(1) as u32;
            if cost > self.credits {
                break;
            }
            let q = self.queue.pop_front().unwrap();
            self.credits -= cost;
            let message_id = self.next_message_id;
            self.next_message_id += cost as u64;
            self.in_flight.insert(message_id, q.op);
            self.send(q, message_id);
        }
    }

    fn send(&mut self, q: Queued, message_id: u64) {
        let mut w = crate::wire::Writer::with_capacity(HEADER_LEN + q.body.len() + 4);
        w.u32(0); // direct-TCP length placeholder
        RequestHeader {
            command: q.command,
            credit_charge: if self.dialect >= 0x0210 { q.charge } else { 0 },
            credit_request: CREDIT_REQUEST.max(q.charge),
            message_id,
            tree_id: q.tree_id,
            session_id: self.session_id,
        }
        .write(&mut w);
        w.bytes(&q.body);
        let mut frame = w.buf;
        let len = (frame.len() - 4) as u32;
        frame[0..4].copy_from_slice(&len.to_be_bytes());
        let message = &mut frame[4..];

        match q.command {
            Command::Negotiate => preauth_update(&mut self.conn_hash, message),
            Command::SessionSetup if self.dialect == 0x0311 => preauth_update(&mut self.session_hash, message),
            _ => {}
        }
        if self.sign_requests && !matches!(q.command, Command::Negotiate | Command::SessionSetup) {
            if let Some(signer) = &self.signer {
                signer.sign(message);
            }
        }
        self.outbuf.extend_from_slice(&frame);
    }

    fn handle_frame(&mut self, frame: &[u8]) -> Result<(), Error> {
        let mut rest = frame;
        loop {
            let hdr = ResponseHeader::parse(rest)?;
            let this = if hdr.next_command != 0 {
                let n = hdr.next_command as usize;
                if n > rest.len() {
                    return Err(Error::Malformed("bad NextCommand offset"));
                }
                &rest[..n]
            } else {
                rest
            };
            self.handle_message(&hdr, this)?;
            if hdr.next_command == 0 {
                return Ok(());
            }
            rest = &rest[hdr.next_command as usize..];
        }
    }

    fn handle_message(&mut self, hdr: &ResponseHeader, message: &[u8]) -> Result<(), Error> {
        if hdr.flags & msg::FLAG_SERVER_TO_REDIR == 0 {
            return Err(Error::Malformed("received a request instead of a response"));
        }
        self.credits += hdr.credits as u32;
        if hdr.status == status::PENDING && hdr.flags & msg::FLAG_ASYNC != 0 {
            // Interim response; the final one reuses the same message id.
            return Ok(());
        }
        let Some(op_id) = self.in_flight.remove(&hdr.message_id) else {
            // Unsolicited (e.g. an oplock break); we never request oplocks.
            return Ok(());
        };
        let Some(op) = self.ops.remove(&op_id) else { return Ok(()) };
        let body = Body { msg: message };
        let step = self.step(op_id, op, hdr, &body);
        match step {
            Step::Continue(op) => {
                self.ops.insert(op_id, op);
            }
            Step::Complete(result) => {
                if let Err(e) = &result {
                    if e.needs_reconnect() {
                        self.state = State::Closed;
                    }
                }
                // Protocol corruption is fatal for the whole connection.
                let fatal = match &result {
                    Err(e @ Error::Malformed(_)) => Some(e.clone()),
                    _ => None,
                };
                self.completions.push_back(Completion { op: op_id, result });
                if let Some(e) = fatal {
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    fn step(&mut self, op_id: OpId, op: Op, hdr: &ResponseHeader, body: &Body) -> Step {
        match self.try_step(op_id, op, hdr, body) {
            Ok(step) => step,
            Err(e) => Step::Complete(Err(e)),
        }
    }

    fn try_step(&mut self, op_id: OpId, op: Op, hdr: &ResponseHeader, body: &Body) -> Result<Step, Error> {
        let fail = |context: &'static str| Error::Status { code: hdr.status, context };
        match op {
            Op::Login { stage, creds } => self.step_login(op_id, stage, creds, hdr, body),

            Op::TreeConnect => {
                if hdr.status != status::SUCCESS {
                    return Err(fail("tree connect"));
                }
                let t = msg::parse_tree_connect(body)?;
                if t.share_flags & msg::SHARE_FLAG_ENCRYPT_DATA != 0 {
                    return Err(Error::Unsupported("share requires SMB3 encryption".into()));
                }
                Ok(Step::Complete(Ok(Output::Tree(hdr.tree_id))))
            }

            Op::TreeDisconnect | Op::Close | Op::Echo => {
                if hdr.status != status::SUCCESS {
                    return Err(fail("request"));
                }
                Ok(Step::Complete(Ok(Output::Done)))
            }

            Op::Internal => Ok(Step::Complete(Ok(Output::Done))),

            Op::Open { tree } => {
                if hdr.status != status::SUCCESS {
                    return Err(fail("open file"));
                }
                let c = msg::parse_create(body)?;
                let handle = FileHandle(self.next_handle);
                self.next_handle = self.next_handle.wrapping_add(1).max(1);
                self.handles.insert(handle, (tree, c.file_id));
                Ok(Step::Complete(Ok(Output::Opened { handle, size: c.end_of_file, modified: c.last_write_time })))
            }

            Op::Read => match hdr.status {
                status::SUCCESS => Ok(Step::Complete(Ok(Output::Data(msg::parse_read(body)?)))),
                status::END_OF_FILE => Ok(Step::Complete(Ok(Output::Data(Vec::new())))),
                _ => Err(fail("read")),
            },

            Op::ListDir { tree, file_id, mut entries } => match file_id {
                None => {
                    if hdr.status != status::SUCCESS {
                        return Err(fail("open directory"));
                    }
                    let c = msg::parse_create(body)?;
                    if c.attributes & msg::FILE_ATTRIBUTE_DIRECTORY == 0 {
                        self.close_internal(tree, c.file_id);
                        return Err(Error::Status { code: status::NOT_A_DIRECTORY, context: "list directory" });
                    }
                    let req = msg::query_directory_request(&c.file_id, true, DIR_OUTPUT_LEN);
                    self.enqueue(op_id, Command::QueryDirectory, tree, req, 1);
                    Ok(Step::Continue(Op::ListDir { tree, file_id: Some(c.file_id), entries }))
                }
                Some(fid) => match hdr.status {
                    status::SUCCESS => {
                        if let Err(e) = msg::parse_query_directory(body, &mut entries) {
                            self.close_internal(tree, fid);
                            return Err(e);
                        }
                        let req = msg::query_directory_request(&fid, false, DIR_OUTPUT_LEN);
                        self.enqueue(op_id, Command::QueryDirectory, tree, req, 1);
                        Ok(Step::Continue(Op::ListDir { tree, file_id: Some(fid), entries }))
                    }
                    status::NO_MORE_FILES => {
                        self.close_internal(tree, fid);
                        Ok(Step::Complete(Ok(Output::Dir(entries))))
                    }
                    _ => {
                        self.close_internal(tree, fid);
                        Err(fail("list directory"))
                    }
                },
            },

            Op::ListShares { stage, tree, file_id, reasm } => {
                let result = self.step_shares(op_id, stage, tree, file_id, reasm, hdr, body);
                if result.is_err() && tree != 0 {
                    if let Some(fid) = file_id {
                        self.close_internal(tree, fid);
                    }
                    self.disconnect_internal(tree);
                }
                result
            }
        }
    }

    fn step_login(
        &mut self,
        op_id: OpId,
        stage: LoginStage,
        creds: Credentials,
        hdr: &ResponseHeader,
        body: &Body,
    ) -> Result<Step, Error> {
        match stage {
            LoginStage::Negotiate => {
                if hdr.status != status::SUCCESS {
                    return Err(Error::Status { code: hdr.status, context: "negotiate" });
                }
                let n = msg::parse_negotiate(body)?;
                if !msg::DIALECTS.contains(&n.dialect) {
                    return Err(Error::Unsupported(format!("server chose dialect 0x{:04x}", n.dialect)));
                }
                self.dialect = n.dialect;
                self.max_read = n.max_read.max(64 * 1024).min(n.max_transact.max(64 * 1024));
                self.multi_credit = n.dialect >= 0x0210 && n.capabilities & msg::CAP_LARGE_MTU != 0;
                self.signing_required = n.security_mode & msg::SECURITY_SIGNING_REQUIRED != 0;
                if n.dialect == 0x0311 {
                    preauth_update(&mut self.conn_hash, body.msg);
                }
                self.session_hash = self.conn_hash;
                let blob = ntlm::spnego_init(&ntlm::negotiate_message());
                self.enqueue(op_id, Command::SessionSetup, 0, msg::session_setup_request(&blob), 1);
                Ok(Step::Continue(Op::Login { stage: LoginStage::Challenge, creds }))
            }
            LoginStage::Challenge => {
                if hdr.status != status::MORE_PROCESSING_REQUIRED {
                    return Err(Error::Status { code: hdr.status, context: "session setup" });
                }
                self.session_id = hdr.session_id;
                if self.dialect == 0x0311 {
                    preauth_update(&mut self.session_hash, body.msg);
                }
                let (_, blob) = msg::parse_session_setup(body)?;
                let ntlm_msg = ntlm::extract_ntlm(&blob)
                    .ok_or_else(|| Error::Auth("server offered no NTLM mechanism".into()))?;
                let challenge = ntlm::parse_challenge(ntlm_msg)?;
                let mut client_challenge = [0u8; 8];
                self.env.random(&mut client_challenge);
                let now = self.env.now_filetime();
                let auth = ntlm::authenticate_message(&creds, &challenge, client_challenge, now);
                let blob = ntlm::spnego_response(&auth.message);
                self.enqueue(op_id, Command::SessionSetup, 0, msg::session_setup_request(&blob), 1);
                Ok(Step::Continue(Op::Login {
                    stage: LoginStage::Authenticate { session_key: auth.session_key },
                    creds,
                }))
            }
            LoginStage::Authenticate { session_key } => {
                if hdr.status != status::SUCCESS {
                    return Err(Error::Status { code: hdr.status, context: "login" });
                }
                let (flags, _) = msg::parse_session_setup(body)?;
                if flags & msg::SESSION_FLAG_ENCRYPT_DATA != 0 {
                    return Err(Error::Unsupported("server requires SMB3 encryption for this session".into()));
                }
                let guest = flags & (msg::SESSION_FLAG_IS_GUEST | msg::SESSION_FLAG_IS_NULL) != 0;
                if !guest {
                    if let Some(key) = session_key {
                        self.signer = Some(Signer::for_session(self.dialect, &key, &self.session_hash));
                    }
                }
                self.sign_requests = self.signing_required && self.signer.is_some();
                if self.signing_required && self.signer.is_none() {
                    return Err(Error::Unsupported("server requires signing, which guest/anonymous sessions cannot do".into()));
                }
                self.state = State::Ready;
                Ok(Step::Complete(Ok(Output::LoggedIn {
                    dialect: self.dialect,
                    guest,
                    signing: self.sign_requests,
                })))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn step_shares(
        &mut self,
        op_id: OpId,
        stage: ShareStage,
        tree: TreeId,
        file_id: Option<FileId>,
        mut reasm: Reassembler,
        hdr: &ResponseHeader,
        body: &Body,
    ) -> Result<Step, Error> {
        let fail = |context: &'static str| Error::Status { code: hdr.status, context };
        match stage {
            ShareStage::TreeConnect => {
                if hdr.status != status::SUCCESS {
                    return Err(fail("connect to IPC$"));
                }
                let tree = hdr.tree_id;
                let req = msg::create_request("srvsvc", &msg::OPEN_PIPE);
                self.enqueue(op_id, Command::Create, tree, req, 1);
                Ok(Step::Continue(Op::ListShares { stage: ShareStage::OpenPipe, tree, file_id: None, reasm }))
            }
            ShareStage::OpenPipe => {
                if hdr.status != status::SUCCESS {
                    return Err(fail("open srvsvc pipe"));
                }
                let fid = msg::parse_create(body)?.file_id;
                let req = msg::ioctl_transceive_request(&fid, &rpc::bind(1), PIPE_MAX_OUTPUT);
                self.enqueue(op_id, Command::Ioctl, tree, req, 1);
                Ok(Step::Continue(Op::ListShares { stage: ShareStage::Bind, tree, file_id: Some(fid), reasm }))
            }
            ShareStage::Bind | ShareStage::Enumerate => {
                let fid = file_id.ok_or(Error::State("pipe not open"))?;
                let data = match (hdr.command, hdr.status) {
                    (c, status::SUCCESS | status::BUFFER_OVERFLOW) if c == Command::Ioctl as u16 => msg::parse_ioctl(body)?,
                    (c, status::SUCCESS | status::BUFFER_OVERFLOW) if c == Command::Read as u16 => msg::parse_read(body)?,
                    _ => return Err(fail("srvsvc pipe")),
                };
                match reasm.push(&data)? {
                    Pdu::Incomplete => {
                        let req = msg::read_request(&fid, 0, PIPE_MAX_OUTPUT);
                        self.enqueue(op_id, Command::Read, tree, req, 1);
                        Ok(Step::Continue(Op::ListShares { stage, tree, file_id, reasm }))
                    }
                    Pdu::BindAck if matches!(stage, ShareStage::Bind) => {
                        let input = rpc::share_enum_request(2, &self.cfg.server);
                        let req = msg::ioctl_transceive_request(&fid, &input, PIPE_MAX_OUTPUT);
                        self.enqueue(op_id, Command::Ioctl, tree, req, 1);
                        Ok(Step::Continue(Op::ListShares { stage: ShareStage::Enumerate, tree, file_id, reasm }))
                    }
                    Pdu::Response(stub) if matches!(stage, ShareStage::Enumerate) => {
                        self.close_internal(tree, fid);
                        self.disconnect_internal(tree);
                        let shares = rpc::parse_share_enum(&stub)?;
                        Ok(Step::Complete(Ok(Output::Shares(shares))))
                    }
                    _ => Err(Error::Rpc("unexpected RPC response".into())),
                }
            }
        }
    }

    fn close_internal(&mut self, tree: TreeId, file_id: FileId) {
        let op = self.alloc_op();
        self.ops.insert(op, Op::Internal);
        self.enqueue(op, Command::Close, tree, msg::close_request(&file_id), 1);
    }

    fn disconnect_internal(&mut self, tree: TreeId) {
        let op = self.alloc_op();
        self.ops.insert(op, Op::Internal);
        self.enqueue(op, Command::TreeDisconnect, tree, msg::tree_disconnect_request(), 1);
    }
}

/// `/Movies/a.mkv` -> `Movies\a.mkv` (share-relative, no leading separator).
pub fn smb_path(path: &str) -> String {
    path.split(['/', '\\']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\\")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::{utf16le, Writer};

    struct TestEnv;
    impl Env for TestEnv {
        fn random(&mut self, buf: &mut [u8]) {
            buf.fill(0x42);
        }
        fn now_filetime(&mut self) -> u64 {
            0
        }
    }

    fn response(command: Command, status: u32, message_id: u64, tree_id: u32, body: &[u8]) -> Vec<u8> {
        let mut w = Writer::new();
        w.bytes(&msg::PROTOCOL_ID).u16(64).u16(1).u32(status);
        w.u16(command as u16).u16(16).u32(msg::FLAG_SERVER_TO_REDIR).u32(0);
        w.u64(message_id).u32(0).u32(tree_id).u64(0x77).zeros(16);
        w.bytes(body);
        let mut framed = (w.len() as u32).to_be_bytes().to_vec();
        framed.extend_from_slice(&w.buf);
        framed
    }

    fn negotiate_body(dialect: u16) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(65).u16(1).u16(dialect).u16(0).zeros(16).u32(msg::CAP_LARGE_MTU);
        w.u32(8 << 20).u32(8 << 20).u32(8 << 20).u64(0).u64(0).u16(0).u16(0).u32(0);
        w.buf
    }

    fn challenge_blob() -> Vec<u8> {
        let ti = [&[0x02, 0x00, 0x04, 0x00][..], &utf16le("NS"), &[0, 0, 0, 0]].concat();
        let mut w = Writer::new();
        w.bytes(b"NTLMSSP\0").u32(2).u16(0).u16(0).u32(48).u32(0xe28a_8235);
        w.bytes(&[1, 2, 3, 4, 5, 6, 7, 8]).zeros(8).u16(ti.len() as u16).u16(ti.len() as u16).u32(48);
        w.bytes(&ti);
        w.buf
    }

    fn session_setup_body(flags: u16, blob: &[u8]) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(9).u16(flags).u16(72).u16(blob.len() as u16).bytes(blob);
        w.buf
    }

    fn logged_in_client() -> Client {
        let mut c = Client::new(ClientConfig::new("nas"), Box::new(TestEnv));
        let op = c.login("user", "pass", "");
        assert!(c.has_outgoing());
        c.take_outgoing();
        c.feed(&response(Command::Negotiate, 0, 0, 0, &negotiate_body(0x0311))).unwrap();
        c.take_outgoing();
        let ch = session_setup_body(0, &challenge_blob());
        c.feed(&response(Command::SessionSetup, status::MORE_PROCESSING_REQUIRED, 1, 0, &ch)).unwrap();
        c.take_outgoing();
        c.feed(&response(Command::SessionSetup, 0, 2, 0, &session_setup_body(0, &[]))).unwrap();
        let done = c.poll_completion().unwrap();
        assert_eq!(done.op, op);
        assert!(matches!(done.result, Ok(Output::LoggedIn { dialect: 0x0311, guest: false, .. })));
        c
    }

    #[test]
    fn login_flow() {
        let c = logged_in_client();
        assert!(c.is_ready());
        assert_eq!(c.max_read_size(), 1024 * 1024);
    }

    #[test]
    fn list_dir_flow() {
        let mut c = logged_in_client();
        let op = c.list_dir(5, "/Movies");
        let out = c.take_outgoing();
        // CREATE with name "Movies".
        assert!(out.windows(12).any(|w| w == utf16le("Movies").as_slice()));

        let mut create = Writer::new();
        create.u16(89).zeros(54).u32(msg::FILE_ATTRIBUTE_DIRECTORY).u32(0).bytes(&[9; 16]).u32(0).u32(0);
        c.feed(&response(Command::Create, 0, 3, 5, &create.buf)).unwrap();
        c.take_outgoing();

        let name = utf16le("film.mkv");
        let mut entry = Writer::new();
        entry.u32(0).u32(0).zeros(16).u64(133_000_000_000_000_000).zeros(8).u64(1234).u64(4096);
        entry.u32(0x20).u32(name.len() as u32).u32(0).u8(0).u8(0).zeros(24).u16(0).u64(0).bytes(&name);
        let mut qd = Writer::new();
        qd.u16(9).u16(72).u32(entry.len() as u32).bytes(&entry.buf);
        c.feed(&response(Command::QueryDirectory, 0, 4, 5, &qd.buf)).unwrap();
        c.take_outgoing();
        c.feed(&response(Command::QueryDirectory, status::NO_MORE_FILES, 5, 5, &[9, 0, 0, 0, 0, 0, 0, 0, 0])).unwrap();

        let done = c.poll_completion().unwrap();
        assert_eq!(done.op, op);
        let Ok(Output::Dir(entries)) = done.result else { panic!("{:?}", done.result) };
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "film.mkv");
        assert_eq!(entries[0].size, 1234);
        assert!(!entries[0].is_dir);
        // The directory handle is closed afterwards.
        assert!(c.has_outgoing());
    }

    #[test]
    fn ops_fail_before_login() {
        let mut c = Client::new(ClientConfig::new("nas"), Box::new(TestEnv));
        let op = c.tree_connect("x");
        let done = c.poll_completion().unwrap();
        assert_eq!(done.op, op);
        assert!(matches!(done.result, Err(Error::NotLoggedIn)));
    }

    #[test]
    fn path_normalisation() {
        assert_eq!(smb_path("/a/b//c/"), "a\\b\\c");
        assert_eq!(smb_path("/"), "");
    }
}
