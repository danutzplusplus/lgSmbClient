# SMB Explorer for LG webOS TV

Browse a NAS over **SMB2/3** on an LG TV and play files with the TV's own media pipeline. There is no DLNA index, so directory listings are always live.

```
app/       web app (thin vanilla JS UI, remote-control navigation, <video> player)
service/   webOS JS service (Node): luna API + localhost HTTP streaming server
  pkg/     generated: Rust SMB client compiled to wasm (do not edit)
rust/
  smb-core/  sans-IO SMB2/3 client: NTLMv2, signing, dirs, reads, share enum
  smb-wasm/  wasm-bindgen wrapper used by the service
  smb-cli/   native test tool for trying smb-core against a NAS from the PC
scripts/build.ps1   wasm build + ares-package (+ optional install)
```

## How it fits together

webOS web pages can't open TCP sockets, so SMB runs inside the app's **JS service** (Node 16 on webOS 24/25). The Rust client is a pure state machine compiled to wasm. The service owns the `net.Socket`, feeds bytes in, and writes the bytes it produces.

To play a file, the service registers it with a **127.0.0.1 HTTP server**. That server translates `Range` requests into pipelined SMB READs. The URL goes to:

- the in-app `<video>` element, which uses the TV's hardware decoders: MKV/HEVC/AV1, AC3/EAC3/DTS, …
- or, with the **Green** key, LG's built-in media player app. This uses `com.webos.applicationManager/launch`, which is undocumented. If the TV refuses, the app falls back to the in-app player.

## Toolchain (one-time)

The following are already set up in `..\kits`:

- `node-v16.20.2-win-x64`: the same Node as the TV's JS service. Used to verify the wasm loads.
- `node-v22.*-win-x64` with `@webos-tools/cli` 3.2.6. The CLI needs Node ≥ 20, despite LG's docs saying 14–16.
- `webOS_TV_25_Simulator_1.4.4`.

Rust: stable for native builds, plus `nightly` with `rust-src` and `wasm-bindgen-cli 0.2.130`. Nightly is needed because Rust's prebuilt wasm std uses features that Node 16 (V8 9.4) rejects (`externref` / overlong `call_indirect`). `build.ps1` therefore rebuilds std for MVP with `-Z build-std`.

To use the CLI in a shell: `$env:PATH = "D:\___SoftDev\_projects\lgSmbClient\kits\node-v22.23.5-win-x64;$env:PATH"`

## Build

```powershell
.\scripts\build.ps1                # -> dist\com.dpp.smbexplorer_0.1.0_all.ipk
.\scripts\build.ps1 -Install tv    # also installs + launches on device "tv"
cargo test -p smb-core             # protocol unit tests (incl. MS-NLMP vectors)
```

## Test against the NAS from the PC

```powershell
cargo build -p smb-cli --release
$env:SMB_PASS = '...'
.\target\release\smb-cli.exe 192.168.1.20 -u admin shares
.\target\release\smb-cli.exe 192.168.1.20 -u admin ls Media /Movies
.\target\release\smb-cli.exe 192.168.1.20 -u admin get Media /Movies/x.mkv out.mkv   # prints MB/s + sha256
```

## Simulator (webOS TV 25)

```powershell
ares-launch -s 25 -sp D:\___SoftDev\_projects\lgSmbClient\kits\webOS_TV_25_Simulator_1.4.4 app
```

The simulator runs JS services from its own **JS Service** list, which is persisted in `%APPDATA%\webos-simulator\webos-tv-simulator-25.json` under `internal.jsServices`. This repo's `service` folder is already registered and active there. If it goes missing, add the `service` folder in the simulator's JS Service window.

The simulator's codec support is narrower than a real TV's, so use H.264/AAC MP4 files for simulator playback tests.

Browser-only UI development: run `node service\dev-server.js`, then open `app\index.html` in Chrome. The app falls back to `http://127.0.0.1:9900/luna/<method>` when it isn't running on webOS.

## Real TV (Developer Mode)

1. Install **Developer Mode** from the LG Content Store, sign in with your LG developer account, and turn on Dev Mode Status and Key Server.
2. `ares-setup-device` → add device `tv` with the TV's IP, port `9922`, user `prisoner`.
3. `ares-novacom --device tv --getkey`, then enter the passphrase shown in the Developer Mode app.
4. `.\scripts\build.ps1 -Install tv`
5. Debug with `ares-inspect -d tv --app com.dpp.smbexplorer --open` or `ares-inspect -d tv --service com.dpp.smbexplorer.service --open`.

Dev Mode sessions expire after 50 h unless you extend them in the Developer Mode app.

## Remote keys

| Screen | Keys |
|---|---|
| Lists | ▲▼ move, CH± page, OK open, Back up/out |
| Servers | Blue edit, Red delete |
| Folder | Red refresh, Green play in the system player |
| Player | OK/Play/Pause, ◀▶ ±10 s, ▲▼ ±1 min, FF/RW ±30 s, Yellow next audio track, Back/Stop close |

## Status / limits

- Supported: SMB 2.0.2–3.1.1, NTLMv2 (user/password or guest), message signing (HMAC-SHA256 / AES-CMAC), share listing via srvsvc, directory listing, ranged reads.
- Not supported yet: SMB3 **encryption**. Servers or shares that force it are reported as unsupported; on ASUSTOR, leave SMB encryption off. Kerberos is also not supported.
- `requiredACG: ["application.launcher"]` is declared for the system-player hand-off. ACG becomes mandatory for store submission on webOS 27.
- Saved passwords are kept in the app's localStorage, and only when "Remember password" is on.
