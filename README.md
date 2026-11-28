# SMB Explorer for LG webOS TV

A file explorer for LG webOS TVs (webOS 24/25) that browses a NAS over **SMB2/3** and plays files with the TV's own hardware media pipeline.

Unlike DLNA, it doesn't depend on a media index on the server. Every directory listing is read live from the share, so files you add, rename or delete on the NAS show up right away. The SMB client is written in **Rust**, compiled to **WebAssembly**, and runs inside the app's Node.js service on the TV.

- [Architecture](#architecture)
- [Repository layout](#repository-layout)
- [Web frontend (`app/`)](#web-frontend-app)
- [Node.js service (`service/`)](#nodejs-service-service)
- [Rust SMB client (`rust/`)](#rust-smb-client-rust)
- [Toolchain](#toolchain)
- [Building the .ipk](#building-the-ipk)
- [Running in the webOS TV simulator](#running-in-the-webos-tv-simulator)
- [Installing on a TV in Developer Mode](#installing-on-a-tv-in-developer-mode)
- [Rebuilding and updating the app on the TV](#rebuilding-and-updating-the-app-on-the-tv)
- [Debugging](#debugging)
- [Remote control keys](#remote-control-keys)
- [Status and limitations](#status-and-limitations)

---

## Architecture

Third-party webOS TV apps can only be **web apps** (HTML/JS) plus optional **JS services**, which run on Node.js 16 on webOS 24/25. A web page can't open raw TCP sockets, and native add-ons aren't allowed. So the design is:

- the web app is only the UI;
- the JS service owns the TCP socket to the NAS;
- the SMB protocol itself is Rust code compiled to wasm, which the service loads like any other module.

```mermaid
flowchart LR
    subgraph TV["LG webOS TV"]
        subgraph APP["Web app (com.dpp.smbexplorer)"]
            UI["Screens + remote navigation<br/>main.js"]
            PL["&lt;video&gt; player<br/>player.js"]
        end
        subgraph SVC["JS service (com.dpp.smbexplorer.service, Node 16)"]
            API["Luna API<br/>index.js / api.js"]
            CONN["SmbConnection<br/>net.Socket pump"]
            WASM["smb_wasm.wasm<br/>(Rust smb-core)"]
            HTTP["Stream server<br/>http://127.0.0.1:52345"]
        end
        SYS["LG media player app<br/>(experimental hand-off)"]
    end
    NAS[("NAS<br/>SMB 445/tcp")]

    UI -- "luna:// calls<br/>(PalmServiceBridge)" --> API
    API --> CONN
    CONN <-- "bytes in / bytes out" --> WASM
    CONN <-- "TCP" --> NAS
    API -- "getStreamUrl" --> HTTP
    HTTP --> CONN
    PL -- "HTTP Range requests" --> HTTP
    SYS -. "HTTP Range requests" .-> HTTP
```

### Browsing a folder

1. The UI calls `luna://com.dpp.smbexplorer.service/listDir {sessionId, share, path}`.
2. The service makes sure there's a logged-in SMB connection (reconnecting if needed) and a tree connect for the share.
3. It asks the wasm client for `listDir(tree, path)`. The Rust state machine queues CREATE, QUERY_DIRECTORY (repeated until the listing is complete) and CLOSE requests.
4. The service writes the queued bytes to the socket and feeds every received chunk back into the wasm client until the operation reports completion.
5. The entries (name, size, times, flags) go back to the UI.

### Playing a file

1. The UI calls `getStreamUrl`. The service registers the file under a random token and returns `http://127.0.0.1:<port>/s/<token>/<name>`.
2. The URL is handed to the TV's system media player app by default, or to the in-app `<video>` element when you press Green. Either way, the TV's media pipeline decodes it in hardware: MKV/MP4/TS, HEVC/H.264/VP9/AV1, AC3/EAC3/DTS/AAC.
3. Each HTTP `Range` request (including those for seeking) becomes a series of SMB READs, pipelined 4 deep in chunks of up to 1 MiB, with backpressure from the HTTP response.
4. While playback runs, the app holds a `keepAlive` subscription on the service so that webOS doesn't stop the service process.

### Why "sans-IO"

`smb-core` never touches the network. Its only interface is "here are the bytes I received" and "give me the bytes to send", plus completion events. That's why the same Rust code can run in two places:

- natively, in `smb-cli`, driven by a `std::net::TcpStream`, to test quickly against the NAS from the PC;
- in Node on the TV, where JavaScript owns the socket.

---

## Repository layout

```
README.md               this file
kits/                   portable tools (git-ignored; see Toolchain for how to fill it)
  node-v16.20.2-win-x64/      same Node as the TV's JS service (wasm load check)
  node-v22.23.5-win-x64/      Node 22 + @webos-tools/cli (ares-* commands)
  webOS_TV_25_Simulator_1.4.4/
src/                    the project; all build commands below run from here
  Cargo.toml            Rust workspace (smb-core, smb-wasm, smb-cli)
  rust/
    smb-core/           sans-IO SMB2/3 client library
    smb-wasm/           wasm-bindgen wrapper (target: nodejs) used by the service
    smb-cli/            native command-line test tool
  service/              webOS JS service: com.dpp.smbexplorer.service
    index.js            luna method registration + keepAlive subscription
    api.js              transport-independent API (sessions, reconnect, idle close)
    smb-connection.js   one TCP connection driving one wasm SmbClient
    stream-server.js    127.0.0.1 HTTP server: Range -> pipelined SMB READs
    dev-server.js       HTTP bridge to api.js for browser-only UI development
    package.json, services.json
    pkg/                GENERATED wasm + JS glue (by scripts/build.ps1)
  app/                  webOS web app: com.dpp.smbexplorer
    appinfo.json        app manifest (id, version, icons, ACG)
    index.html, css/app.css, img/
    js/luna.js          luna calls via PalmServiceBridge (+ dev HTTP fallback)
    js/store.js         saved servers in localStorage
    js/main.js          screens, focus lists, remote-control handling
    js/player.js        full-screen player with OSD, system-player hand-off
  scripts/build.ps1     wasm build -> wasm-bindgen -> Node 16 check -> ares-package
  runme.ps1             shortcut: launch the app in Simulator 25
  dist/                 GENERATED .ipk packages (git-ignored)
```

Paths in the rest of this README (`app/`, `service/`, `scripts/build.ps1`, `dist\`, …) are relative to `src/`, and commands are meant to be run from `src/`.

---

## Web frontend (`app/`)

A thin, dependency-free vanilla JS app built for 1920×1080 and the LG remote. All SMB work happens in the service; the frontend only renders lists and plays URLs.

**Screens** (`js/main.js`), managed as a stack. **Back** pops a screen, and Back on the root screen exits the app:

| Screen | Purpose |
|---|---|
| `ServersScreen` | Saved NAS entries plus "Add server". |
| `ServerFormScreen` | Host, user, password, domain, and a "Remember password" option. |
| `SharesScreen` | Shares from srvsvc enumeration, plus "Enter share name" in case enumeration is blocked. |
| `ShareNameScreen` | Manual share name entry. |
| `DirScreen` | Folders first, then files. Shows sizes and highlights playable media. Refresh re-reads the folder live. |

**Remote navigation.** `FocusList` handles ▲▼, CH± paging and OK.

- The global key handler ignores Backspace and Esc while a text input has focus, so editing a field doesn't navigate away.
- `appinfo.json` sets `disableBackHistoryAPI: true`, so the app handles Back (keyCode 461) itself.

**Service calls** (`js/luna.js`):

- On webOS, calls go through `PalmServiceBridge`, the API that `webOSTV.js` wraps, to `luna://com.dpp.smbexplorer.service/<method>`.
- In a desktop browser (no bridge), the same calls are sent as `POST http://127.0.0.1:9900/luna/<method>` to `service/dev-server.js`.

**Saved servers** (`js/store.js`) live in the app's `localStorage`. A password is stored only when "Remember password" is checked. Nothing is hard-coded, as the LG store checklist requires.

**Playback** (`js/player.js`). Pressing **OK** on a media file opens it in the TV's **system player**. Pressing **Green** plays it in the app's **built-in player** instead.

- **System player (default, experimental):** OK calls `luna://com.webos.applicationManager/launch` with `com.webos.app.mediadiscovery`, then `com.webos.app.photovideo`, passing a DLNA-renderer–style payload that points at the localhost stream URL. This API is undocumented. If the TV refuses, or the app isn't running on webOS (for example in a desktop browser), it shows a toast and falls back to the built-in player. `appinfo.json` declares `requiredACG: ["application.launcher"]` for this call.
  - **Subtitles:** a `.srt` with the same name as the video (`Movie.srt`, otherwise `Movie.<lang>.srt`) is passed to the player as a stream URL in the payload's `subtitle` field. The stream server also serves any subtitle file (`.srt`, `.vtt`, `.ass`, `.ssa`, `.smi`, `.sub`) requested next to the video URL, for example `/s/<token>/Movie.srt`, from the same SMB folder.
- **Built-in player (Green):** plays full screen in a `<video>` element, with an OSD showing the title, time, progress, buffered range, resolution and audio track.
  - Seeking: ◀▶ ±10 s, ▲▼ ±1 min, FF/RW ±30 s.
  - Yellow cycles through audio tracks via `video.audioTracks` where the TV exposes them.

---

## Node.js service (`service/`)

A webOS JS service named `com.dpp.smbexplorer.service`. The name must start with the app ID. It is packaged into the same `.ipk` as the app and runs on the TV's Node 16 (16.19/16.20 on webOS 24/25).

### Luna API

All methods take and return JSON. On failure they return `returnValue: false`, an `errorCode` (an NTSTATUS where available) and an `errorText`.

| Method | Parameters | Returns |
|---|---|---|
| `connect` | `host`, `port` (445), `user`, `password`, `domain` | `sessionId`, `dialect`, `guest`, `signing` |
| `listShares` | `sessionId` | `shares: [{name, comment}]` (browsable disk shares only) |
| `listDir` | `sessionId`, `share`, `path` (`/`), `showHidden` | `entries: [{name, isDir, size, mtime, hidden, …}]` |
| `getStreamUrl` | `sessionId`, `share`, `path` | `url` (`http://127.0.0.1:…`) |
| `disconnect` | `sessionId` | `{}` |
| `ping` | none | `sessions`, `time` |
| `keepAlive` | `subscribe: true` | A message every 20 s. Keeps the service process alive while subscribed. |

### Modules

- **`index.js`**: registers every method of `api.js` with `webos-service`, plus the `keepAlive` subscription.
- **`api.js`**: session management, independent of the transport.
  - Sessions are keyed by host, port, domain and user. A repeated `connect` call reuses the existing session.
  - Logins and tree connects are cached.
  - If an operation fails with a connection-level error, it is retried once on a fresh connection. This covers the TV suspending the service or the NAS dropping the socket.
  - Connections idle for 10 minutes are closed, unless a stream is active. This follows LG's guidance against long-lived service resources.
- **`smb-connection.js`**: one `net.Socket` per SMB connection, driving one wasm `SmbClient`.
  - Each operation (`client.listDir(...)` and so on) returns an op id.
  - After each call, the module writes `client.takeOutgoing()` to the socket.
  - Every received chunk goes through `client.feed()`.
  - Finished operations from `client.pollCompletion()` resolve their pending promises.
  - Timeouts: 8 s to connect, 30 s per operation.
  - Random bytes for NTLM come from Node's `crypto.randomBytes`.
- **`stream-server.js`**: the localhost HTTP server.
  - It binds to `127.0.0.1:52345`, or a random free port if that one is taken.
  - It supports `Range`/`206`, `Content-Length`, and a MIME type chosen from the file extension.
  - Tokens are random and expire after 30 idle minutes.
  - It reads ahead with 4 SMB READs in flight, in chunks of up to 1 MiB (limited by the server's MaxReadSize).
- **`dev-server.js`**: exposes `api.js` over HTTP on `127.0.0.1:9900` for browser-only UI work.
- **`pkg/`**: the output of `wasm-bindgen --target nodejs`: `smb_wasm.js` and `smb_wasm_bg.wasm`. It is generated by `scripts/build.ps1`. Don't edit it by hand.

---

## Rust SMB client (`rust/`)

### `smb-core`: sans-IO SMB2/3 client

A pure protocol state machine with no sockets, threads or async runtime. It depends only on the RustCrypto crates (`md4`, `md-5`, `hmac`, `sha2`, `cmac`, `aes`) and `thiserror`, all of which build for `wasm32-unknown-unknown`.

| File | Contents |
|---|---|
| `client.rs` | The `Client` state machine. It tracks credits and message IDs, splits large reads into multi-credit (LARGE_MTU) requests, and signs and verifies messages. |
| `msg.rs` | SMB2 header and request/response codecs: NEGOTIATE (with the 3.1.1 preauth context), SESSION_SETUP, TREE_CONNECT/DISCONNECT, CREATE, CLOSE, QUERY_DIRECTORY (`FileIdBothDirectoryInformation`), READ, IOCTL, ECHO, LOGOFF. |
| `ntlm.rs` | NTLMSSP Negotiate/Challenge/Authenticate (NTLMv2), wrapped in SPNEGO. Guest and anonymous logins are supported. |
| `crypto.rs` | NT hash, HMAC-MD5, HMAC-SHA256 and AES-CMAC signers, the SP800-108 KDF for SMB 3.x keys, and the SHA-512 preauth integrity hash for 3.1.1. |
| `rpc.rs` | DCE/RPC over `\PIPE\srvsvc` (bind + `NetrShareEnum` level 1) through `FSCTL_PIPE_TRANSCEIVE`, plus fragment reassembly. |
| `wire.rs` | Little-endian reader/writer and UTF-16 helpers. |
| `status.rs` | NTSTATUS constants and readable descriptions. |
| `lib.rs` | Public types (`Client`, `ClientConfig`, `Completion`, `DirEntry`, `ShareInfo`, …) and `Error`, which includes `ntstatus()` and `needs_reconnect()`. |

**API shape.** Each request returns an `OpId` immediately. The caller runs the I/O:

```rust
let op = client.list_dir(tree, "/Movies")?;     // queue the request(s)
socket.write_all(&client.take_outgoing())?;    // send what was produced
client.feed(&bytes_from_socket)?;              // as data arrives
while let Some((id, result)) = client.poll_completion() { /* id == op → entries */ }
```

Operations: `login`, `tree_connect`, `tree_disconnect`, `list_shares`, `list_dir`, `open`, `read`, `close`, `echo`, `logoff`.

**Protocol support:**

- Dialects 2.0.2, 2.1, 3.0, 3.0.2 and 3.1.1.
- NTLMv2 authentication.
- Signing: HMAC-SHA256 for 2.x and AES-CMAC for 3.x.
- Share enumeration over srvsvc, directory listing and ranged reads.

Tests use the MS-NLMP NTLMv2 vectors, signing/KDF vectors and message round-trips:

```powershell
cargo test -p smb-core
```

### `smb-wasm`: wasm-bindgen wrapper

Exposes `SmbClient` to JavaScript:

- **Constructor:** `new SmbClient(server, randomFill, maxReadChunk)`.
- **Operations:** `login`, `listShares`, `treeConnect`, `treeDisconnect`, `listDir`, `open`, `read`, `close`, `echo` and `logoff`. Each returns a numeric op id. File offsets are passed as `f64`.
- **Transport:** `takeOutgoing()` returns a `Uint8Array`, and `feed(bytes)` takes the received data. Also `connectionClosed()`, `isReady()` and `maxReadSize()`.
- **`pollCompletion()`** returns `{op, kind, …}`, `{op, error, reconnect, ntstatus}`, or `undefined` when nothing has finished.

The module is built for **Node 16 (V8 9.4)**, which rejects the `externref` and overlong `call_indirect` encodings that Rust's prebuilt wasm `std` uses. `build.ps1` therefore rebuilds `std` on nightly for the wasm MVP feature set, plus the post-MVP features V8 9.4 supports:

```
RUSTFLAGS="-C target-cpu=mvp -C target-feature=+mutable-globals,+sign-ext,+nontrapping-fptoint,+bulk-memory"
cargo +nightly build -Z build-std=std,panic_abort -p smb-wasm --target wasm32-unknown-unknown --release
```

### `smb-cli`: native test tool

Runs `smb-core` over a blocking `TcpStream`, so you can test the protocol from the PC without the TV:

```powershell
cargo build -p smb-cli --release
$env:SMB_PASS = '...'                       # or -p <password>
.\target\release\smb-cli.exe <nas-ip> -u <user> shares
.\target\release\smb-cli.exe <nas-ip> -u <user> ls Media /Movies
.\target\release\smb-cli.exe <nas-ip> -u <user> get Media /Movies/x.mkv out.mkv   # prints MB/s + SHA-256
```

Other options: `-d <domain>` and `--port <port>`.

---

## Toolchain

Needed on the **build PC**:

| Tool | Version | Why |
|---|---|---|
| Rust stable | any recent | Native builds and tests (`smb-core`, `smb-cli`). |
| Rust nightly + `rust-src` | any recent | Rebuilding `std` for the Node 16–compatible wasm. |
| `wasm32-unknown-unknown` target | for nightly | The wasm build. |
| `wasm-bindgen-cli` | **exactly 0.2.130** | Must match the `wasm-bindgen` crate version pinned in `rust/smb-wasm/Cargo.toml`. |
| Node.js | **16.20.2** | The same major version as the JS service runtime on webOS 24/25 (16.19/16.20). `build.ps1` uses it to check that the wasm loads. |
| Node.js | **≥ 20** (tested with 22.x) | Runs the webOS CLI. `@webos-tools/cli` 3.x needs Node ≥ 20, even though LG's docs say 14–16. |
| `@webos-tools/cli` | 3.x (tested 3.2.6) | `ares-package`, `ares-install`, `ares-launch` and the other `ares-*` tools. |
| webOS TV 25 Simulator | tested 1.4.4 | Testing without a TV. |

Two Node versions are needed because the TV's service runtime is Node 16, while the current LG CLI won't run on anything older than Node 20.

### Rust

Install from [rustup.rs](https://rustup.rs), then:

```powershell
rustup toolchain install nightly --component rust-src
rustup target add wasm32-unknown-unknown --toolchain nightly
cargo install wasm-bindgen-cli --version 0.2.130
```

### `kits/` folder (Node, webOS CLI, simulator)

`build.ps1` looks for portable tools in a `kits\` folder next to `src\`. That folder is **git-ignored**, so after cloning, create it and fill it like this:

```
kits\
  node-v16.20.2-win-x64\            Node 16 (wasm load check)
  node-v22.x.y-win-x64\             Node 20+/22 with @webos-tools/cli installed into it
  webOS_TV_25_Simulator_1.4.4\      LG webOS TV 25 simulator
```

1. **Node 16.20.2.** Download [`node-v16.20.2-win-x64.zip`](https://nodejs.org/dist/v16.20.2/node-v16.20.2-win-x64.zip) and extract it into `kits\`. If it's missing, `build.ps1` falls back to `node` on the PATH, so the load check then runs on whatever Node that is.
2. **Node 22 (or 20).** Download the Windows x64 `.zip` for the latest v22 from [nodejs.org/dist/latest-v22.x](https://nodejs.org/dist/latest-v22.x/) and extract it into `kits\`. `build.ps1` picks the newest `kits\node-v2*-win-x64` folder.
3. **webOS CLI.** Install it into that portable Node:
   ```powershell
   $env:PATH = "$(Resolve-Path ..\kits\node-v22.*-win-x64);$env:PATH"   # from src\
   npm install -g @webos-tools/cli
   ares --version
   ```
   With a portable Node on Windows, `npm install -g` puts `ares-*.cmd` directly into the Node folder, so adding that folder to the PATH is all you need.
4. **webOS TV Simulator.**
   1. Go to the [LG webOS TV developer site](https://webostv.developer.lge.com), open **Develop → Tools → Simulator**, and go to its installation page: [webostv.developer.lge.com/develop/tools/simulator-installation](https://webostv.developer.lge.com/develop/tools/simulator-installation).
   2. Download the **webOS TV 25** simulator for Windows and accept LG's license. The download is free; the site may ask you to sign in with an LG developer account.
   3. Extract it into `kits\` so that the folder is named like `webOS_TV_25_Simulator_1.4.4`.

   The simulator is one desktop app per webOS version, so for other TV generations download the matching one (for example webOS TV 24). LG's license doesn't allow redistributing it, which is one reason `kits\` isn't committed.

You can also install Node globally (for example with nvm-windows), as long as an `ares` that runs on Node ≥ 20 is on the PATH and `node` 16 is available for the check.

To use the `ares-*` commands in a shell, from `src\`:

```powershell
$env:PATH = "$(Resolve-Path ..\kits\node-v22.*-win-x64);$env:PATH"
```

---

## Building the .ipk

```powershell
.\scripts\build.ps1                 # full build -> dist\com.dpp.smbexplorer_<version>_all.ipk
.\scripts\build.ps1 -SkipWasm       # repackage only (reuse service\pkg), e.g. after UI-only changes
.\scripts\build.ps1 -Install tv     # build, then ares-install + ares-launch on device "tv"
```

The script runs these steps:

1. Builds `smb-wasm` with nightly `build-std` and the MVP target flags, into `target/wasm-mvp`.
2. Runs `wasm-bindgen --target nodejs`, which writes to `service/pkg`.
3. Loads the module with Node 16 to make sure it works on the TV's runtime.
4. Runs `ares-package --no-minify -o dist app service`, which puts the app and service into one `.ipk`.

---

## Running in the webOS TV simulator

The simulator runs the web app in its own Chromium and starts the JS service with its own Node runtime. It talks to the NAS directly from the PC, so use the NAS address that **the PC** can reach.

1. Build once so `service/pkg` exists:
   ```powershell
   .\scripts\build.ps1
   ```
2. Put the CLI on the PATH (see [Toolchain](#toolchain)). Launch the app folder in Simulator 25:
   ```powershell
   ares-launch -s 25 -sp ..\kits\webOS_TV_25_Simulator_1.4.4 app
   ```
   `src\runme.ps1` does exactly this (PATH + launch). You can also start `webOS_TV_25_Simulator_1.4.4.exe` and open the `app` folder from its menu.
3. Register the service. The simulator doesn't run services from the `.ipk`; it runs them from its **JS Service** list.
   - In the simulator, open the **JS Service** window.
   - Add this repo's `service` folder and make sure it is active.
   - The list is stored in `%APPDATA%\webos-simulator\webos-tv-simulator-25.json` under `internal.jsServices`, so you only need to do this once.
4. In the app, choose **Add server**. Enter the NAS IP, user and password, then browse.
5. After changing the code:
   - For UI changes, relaunch with step 2.
   - For service or Rust changes, run `.\scripts\build.ps1` (Rust) and then restart the service in the JS Service window, or restart the simulator.

> The simulator supports fewer codecs than a real TV. Test playback there with H.264/AAC MP4 files, and test MKV/HEVC on the TV.

**Browser-only UI development:** run `node service\dev-server.js` and open `app\index.html` in Chrome. When no webOS bridge is present, `luna.js` sends its calls to `http://127.0.0.1:9900/luna/<method>`.

---

## Installing on a TV in Developer Mode

Installing goes over the network: SSH on port 9922 as user `prisoner`. The machine you install from must be on the **same network as the TV**. It doesn't need Rust or the source code, only the `.ipk` and the webOS CLI.

### 1. Prepare the installing machine

- Copy `dist\com.dpp.smbexplorer_<version>_all.ipk` to it.
- Install the CLI there in one of two ways:
  - On Windows, copy the portable `kits\node-v22.23.5-win-x64` folder, which already contains the CLI.
  - Or install Node ≥ 20 and run `npm install -g @webos-tools/cli`.

```powershell
$env:PATH = "C:\webos\node-v22.23.5-win-x64;$env:PATH"    # if using the portable copy
ares --version                                              # sanity check
```

### 2. Enable Developer Mode on the TV (one time)

1. Create a free account at [webostv.developer.lge.com](https://webostv.developer.lge.com).
2. On the TV, install the **Developer Mode** app from the LG Content Store and sign in with that account.
3. Switch **Dev Mode Status** on. The TV restarts.
4. Open Developer Mode again and switch **Key Server** on. Note the **IP address** and **passphrase** it shows.

### 3. Register the TV with the CLI (one time per installing machine)

```powershell
ares-setup-device -a tv -i "host=<TV-IP>" -i "port=9922" -i "username=prisoner"
ares-novacom --device tv --getkey      # enter the passphrase shown on the TV
ares-device -i --device tv             # should print the TV's model / webOS version
```

After `--getkey` succeeds, you can switch the Key Server off again.

### 4. Install and launch

```powershell
ares-install --device tv com.dpp.smbexplorer_0.1.0_all.ipk
ares-launch  --device tv com.dpp.smbexplorer
```

The app appears in the TV's app list as **SMB Explorer**. When you add the server in the app, use the NAS's IP address **on the TV's network**. If the NAS has several network interfaces, that may differ from the address the build PC uses.

From the build PC itself, if it's on the TV's network, `.\scripts\build.ps1 -Install tv` does the build, install and launch in one go.

### Developer Mode session expiry

The Dev Mode session lasts about **50 hours**. Extend it with **Extend** in the Developer Mode app. If it expires, webOS removes developer-installed apps; re-enable Dev Mode and run `ares-install` again.

---

## Rebuilding and updating the app on the TV

1. **Bump the version** so you can tell builds apart on the TV. Keep these two files in sync:
   - `app/appinfo.json`: `"version": "0.1.1"` (this sets the `.ipk` file name)
   - `service/package.json`: `"version": "0.1.1"`
2. **Rebuild** on the build PC:
   ```powershell
   .\scripts\build.ps1            # or -SkipWasm if only app/ or service/*.js changed
   ```
   The output is `dist\com.dpp.smbexplorer_0.1.1_all.ipk`.
3. **Copy** the new `.ipk` to the installing machine, if that isn't the build PC.
4. **Install over the existing app.** You don't need to uninstall first, and the device registration and key from the first install still work:
   ```powershell
   ares-install --device tv com.dpp.smbexplorer_0.1.1_all.ipk
   ares-launch  --device tv com.dpp.smbexplorer
   ```
5. **Check** what's installed:
   ```powershell
   ares-install --device tv --list
   ```

If the TV still runs the old service code after an update, close the app fully, or restart the TV. To start clean, run `ares-install --device tv --remove com.dpp.smbexplorer` and install again. Removing the app also deletes the saved servers.

---

## Debugging

```powershell
ares-inspect --device tv --app com.dpp.smbexplorer --open                 # Web Inspector for the UI
ares-inspect --device tv --service com.dpp.smbexplorer.service --open     # Node inspector for the service
ares-log --device tv                                                      # system log (if supported)
```

`ares-inspect` works the same way with the simulator: `-s 25` instead of `--device tv`.

---

## Remote control keys

| Screen | Keys |
|---|---|
| Lists | ▲▼ move, CH± page, OK open, Back go up / exit |
| Servers | Blue edit, Red delete |
| Folder | OK open folder / play in the system player, Green play in the built-in player, Red refresh |
| Built-in player | OK / Play / Pause, ◀▶ ±10 s, ▲▼ ±1 min, FF/RW ±30 s, Yellow next audio track, Back/Stop close |

---

## Status and limitations

**Working:**

- SMB 2.0.2–3.1.1 with NTLMv2 (user/password).
- Message signing.
- srvsvc share listing, live directory listing, ranged streaming.
- Tested in the simulator against an ASUSTOR NAS and a Windows SMB server.

**Not implemented:**

- **SMB3 encryption.** Shares that require it are reported as unsupported. On ASUSTOR, leave SMB encryption off.
- Kerberos.
- Writing, renaming or deleting files. The app is read-only.

**Known issues:**

- Anonymous login against Windows servers returns `STATUS_INVALID_PARAMETER`. Use a real account.
- Not yet verified on a real TV: MKV/HEVC playback, seeking, and the system-player hand-off.

**Store notes:**

- `requiredACG: ["application.launcher"]` is declared for the hand-off. ACG declarations are mandatory for LG Content Store submission from webOS 27.
- Passwords are saved only on request, in the app's `localStorage`.

## License

MIT
