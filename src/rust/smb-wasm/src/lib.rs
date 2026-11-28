//! wasm-bindgen surface of smb-core for the Node.js webOS service.
//!
//! The JS side owns the `net.Socket`: it writes `takeOutgoing()` to the
//! socket, passes received chunks to `feed()`, then drains `pollCompletion()`.

use js_sys::{Array, Function, Object, Reflect, Uint8Array};
use smb_core::{Client, ClientConfig, Completion, Env, FileHandle, Output};
use wasm_bindgen::prelude::*;

struct JsEnv {
    random_fill: Function,
}

impl Env for JsEnv {
    fn random(&mut self, buf: &mut [u8]) {
        // random_fill(n) must return a Uint8Array of n secure random bytes
        // (crypto.randomBytes in Node).
        let v = self
            .random_fill
            .call1(&JsValue::NULL, &JsValue::from(buf.len() as u32))
            .expect("randomFill threw");
        Uint8Array::new(&v).copy_to(buf);
    }

    fn now_filetime(&mut self) -> u64 {
        116_444_736_000_000_000 + (js_sys::Date::now() as u64) * 10_000
    }
}

#[wasm_bindgen]
pub struct SmbClient {
    inner: Client,
}

fn set(obj: &Object, key: &str, value: impl Into<JsValue>) {
    Reflect::set(obj, &JsValue::from_str(key), &value.into()).unwrap();
}

fn completion_to_js(c: Completion) -> JsValue {
    let o = Object::new();
    set(&o, "op", c.op);
    match c.result {
        Err(e) => {
            set(&o, "error", e.to_string());
            set(&o, "reconnect", e.needs_reconnect());
            if let Some(code) = e.ntstatus() {
                set(&o, "ntstatus", code);
            }
        }
        Ok(Output::LoggedIn { dialect, guest, signing }) => {
            set(&o, "kind", "loggedIn");
            set(&o, "dialect", format!("{}.{}.{}", dialect >> 8, (dialect >> 4) & 0xF, dialect & 0xF));
            set(&o, "guest", guest);
            set(&o, "signing", signing);
        }
        Ok(Output::Shares(shares)) => {
            let arr = Array::new();
            for s in shares.into_iter().filter(|s| s.is_browsable_disk()) {
                let so = Object::new();
                set(&so, "name", s.name);
                set(&so, "comment", s.comment);
                arr.push(&so);
            }
            set(&o, "kind", "shares");
            set(&o, "shares", arr);
        }
        Ok(Output::Tree(tree)) => {
            set(&o, "kind", "tree");
            set(&o, "tree", tree);
        }
        Ok(Output::Dir(entries)) => {
            let arr = Array::new();
            for e in entries {
                let eo = Object::new();
                set(&eo, "mtime", e.modified_unix_ms() as f64);
                set(&eo, "name", e.name);
                set(&eo, "isDir", e.is_dir);
                set(&eo, "hidden", e.hidden);
                set(&eo, "size", e.size as f64);
                arr.push(&eo);
            }
            set(&o, "kind", "dir");
            set(&o, "entries", arr);
        }
        Ok(Output::Opened { handle, size, modified }) => {
            set(&o, "kind", "opened");
            set(&o, "handle", handle.0);
            set(&o, "size", size as f64);
            set(&o, "mtime", smb_core::msg::filetime_to_unix_ms(modified) as f64);
        }
        Ok(Output::Data(data)) => {
            set(&o, "kind", "data");
            set(&o, "data", Uint8Array::from(data.as_slice()));
        }
        Ok(Output::Done) => set(&o, "kind", "done"),
    }
    o.into()
}

#[wasm_bindgen]
impl SmbClient {
    /// `server` is the host used in UNC paths; `randomFill(n)` returns n
    /// secure random bytes as a Uint8Array.
    #[wasm_bindgen(constructor)]
    pub fn new(server: String, random_fill: Function, max_read_chunk: Option<u32>) -> SmbClient {
        let mut cfg = ClientConfig::new(server);
        if let Some(n) = max_read_chunk {
            cfg.max_read_chunk = n;
        }
        SmbClient { inner: Client::new(cfg, Box::new(JsEnv { random_fill })) }
    }

    pub fn login(&mut self, user: &str, password: &str, domain: &str) -> u32 {
        self.inner.login(user, password, domain)
    }

    #[wasm_bindgen(js_name = listShares)]
    pub fn list_shares(&mut self) -> u32 {
        self.inner.list_shares()
    }

    #[wasm_bindgen(js_name = treeConnect)]
    pub fn tree_connect(&mut self, share: &str) -> u32 {
        self.inner.tree_connect(share)
    }

    #[wasm_bindgen(js_name = treeDisconnect)]
    pub fn tree_disconnect(&mut self, tree: u32) -> u32 {
        self.inner.tree_disconnect(tree)
    }

    #[wasm_bindgen(js_name = listDir)]
    pub fn list_dir(&mut self, tree: u32, path: &str) -> u32 {
        self.inner.list_dir(tree, path)
    }

    pub fn open(&mut self, tree: u32, path: &str) -> u32 {
        self.inner.open(tree, path)
    }

    /// `offset` is a JS number (exact up to 2^53, i.e. 8 PiB).
    pub fn read(&mut self, handle: u32, offset: f64, len: u32) -> u32 {
        self.inner.read(FileHandle(handle), offset as u64, len)
    }

    pub fn close(&mut self, handle: u32) -> u32 {
        self.inner.close(FileHandle(handle))
    }

    pub fn echo(&mut self) -> u32 {
        self.inner.echo()
    }

    pub fn logoff(&mut self) -> u32 {
        self.inner.logoff()
    }

    #[wasm_bindgen(js_name = maxReadSize)]
    pub fn max_read_size(&self) -> u32 {
        self.inner.max_read_size()
    }

    #[wasm_bindgen(js_name = isReady)]
    pub fn is_ready(&self) -> bool {
        self.inner.is_ready()
    }

    /// Framed bytes to write to the socket (empty when there is nothing).
    #[wasm_bindgen(js_name = takeOutgoing)]
    pub fn take_outgoing(&mut self) -> Uint8Array {
        Uint8Array::from(self.inner.take_outgoing().as_slice())
    }

    /// Feeds socket bytes. Returns an error string when the connection is
    /// corrupt (all pending ops are then failed), otherwise undefined.
    pub fn feed(&mut self, data: &[u8]) -> Option<String> {
        self.inner.feed(data).err().map(|e| e.to_string())
    }

    #[wasm_bindgen(js_name = connectionClosed)]
    pub fn connection_closed(&mut self) {
        self.inner.connection_closed()
    }

    /// Next finished operation as a plain object, or undefined.
    #[wasm_bindgen(js_name = pollCompletion)]
    pub fn poll_completion(&mut self) -> JsValue {
        self.inner.poll_completion().map(completion_to_js).unwrap_or(JsValue::UNDEFINED)
    }
}
