//! Native driver for smb-core, used to test against a real NAS from a PC.
//!
//! ```text
//! smb-cli <host> [-u user] [-p pass] [-d domain] shares
//! smb-cli <host> [...] ls <share> [path]
//! smb-cli <host> [...] get <share> <path> <out-file>
//! ```
//! The password can also come from the SMB_PASS environment variable.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use smb_core::{Client, ClientConfig, Env, Error, OpId, Output};

struct NativeEnv;

impl Env for NativeEnv {
    fn random(&mut self, buf: &mut [u8]) {
        getrandom::fill(buf).expect("OS random source");
    }

    fn now_filetime(&mut self) -> u64 {
        let since_unix = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
        116_444_736_000_000_000 + since_unix.as_nanos() as u64 / 100
    }
}

struct Conn {
    client: Client,
    stream: TcpStream,
    buf: Vec<u8>,
}

impl Conn {
    fn connect(host: &str, port: u16) -> std::io::Result<Self> {
        let stream = TcpStream::connect((host, port))?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(30)))?;
        Ok(Self {
            client: Client::new(ClientConfig::new(host), Box::new(NativeEnv)),
            stream,
            buf: vec![0; 256 * 1024],
        })
    }

    /// Pumps the socket until `op` completes.
    fn wait(&mut self, op: OpId) -> Result<Output, Box<dyn std::error::Error>> {
        loop {
            let out = self.client.take_outgoing();
            if !out.is_empty() {
                self.stream.write_all(&out)?;
            }
            while let Some(c) = self.client.poll_completion() {
                if c.op == op {
                    return Ok(c.result?);
                }
            }
            let n = self.stream.read(&mut self.buf)?;
            if n == 0 {
                self.client.connection_closed();
                return Err(Box::new(Error::ConnectionClosed));
            }
            if let Err(e) = self.client.feed(&self.buf[..n]) {
                // Report the op's own error when it was among the failures.
                while let Some(c) = self.client.poll_completion() {
                    if c.op == op {
                        return Ok(c.result?);
                    }
                }
                return Err(Box::new(e));
            }
        }
    }

    fn tree(&mut self, share: &str) -> Result<u32, Box<dyn std::error::Error>> {
        let op = self.client.tree_connect(share);
        match self.wait(op)? {
            Output::Tree(t) => Ok(t),
            o => Err(format!("unexpected {o:?}").into()),
        }
    }
}

fn usage() -> ! {
    eprintln!(
        "usage:\n  smb-cli <host> [-u user] [-p pass] [-d domain] [--port 445] shares\n  \
         smb-cli <host> [...] ls <share> [path]\n  smb-cli <host> [...] get <share> <path> <out-file>"
    );
    std::process::exit(2)
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let host = args.next().unwrap_or_else(|| usage());
    let (mut user, mut pass, mut domain, mut port) =
        (String::new(), std::env::var("SMB_PASS").unwrap_or_default(), String::new(), 445u16);
    let mut rest = Vec::new();
    while let Some(a) = args.next() {
        match a.as_str() {
            "-u" => user = args.next().unwrap_or_else(|| usage()),
            "-p" => pass = args.next().unwrap_or_else(|| usage()),
            "-d" => domain = args.next().unwrap_or_else(|| usage()),
            "--port" => port = args.next().and_then(|p| p.parse().ok()).unwrap_or_else(|| usage()),
            _ => rest.push(a),
        }
    }

    let mut conn = Conn::connect(&host, port)?;
    let op = conn.client.login(&user, &pass, &domain);
    if let Output::LoggedIn { dialect, guest, signing } = conn.wait(op)? {
        eprintln!("logged in: dialect 0x{dialect:04x}, guest={guest}, signing={signing}");
    }

    match rest.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["shares"] => {
            let op = conn.client.list_shares();
            if let Output::Shares(shares) = conn.wait(op)? {
                for s in shares {
                    let kind = if s.is_browsable_disk() { "disk" } else { "other" };
                    println!("{:<24} {:<6} {}", s.name, kind, s.comment);
                }
            }
        }
        ["ls", share, path @ ..] => {
            let tree = conn.tree(share)?;
            let op = conn.client.list_dir(tree, path.first().copied().unwrap_or(""));
            if let Output::Dir(mut entries) = conn.wait(op)? {
                entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then(a.name.to_lowercase().cmp(&b.name.to_lowercase())));
                for e in entries {
                    let size = if e.is_dir { "<DIR>".to_string() } else { e.size.to_string() };
                    println!("{size:>14}  {}", e.name);
                }
            }
        }
        ["get", share, path, out] => {
            let tree = conn.tree(share)?;
            let op = conn.client.open(tree, path);
            let Output::Opened { handle, size, .. } = conn.wait(op)? else { unreachable!() };
            let mut file = std::fs::File::create(out)?;
            let mut hasher = Sha256::new();
            let chunk = conn.client.max_read_size();
            let started = Instant::now();
            let mut offset = 0u64;
            while offset < size {
                let op = conn.client.read(handle, offset, chunk);
                let Output::Data(data) = conn.wait(op)? else { unreachable!() };
                if data.is_empty() {
                    break;
                }
                hasher.update(&data);
                file.write_all(&data)?;
                offset += data.len() as u64;
            }
            let op = conn.client.close(handle);
            conn.wait(op)?;
            let secs = started.elapsed().as_secs_f64().max(1e-3);
            println!("{offset} bytes in {secs:.1}s ({:.1} MB/s)", offset as f64 / secs / 1e6);
            let digest: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
            println!("sha256 {digest}");
        }
        _ => usage(),
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
