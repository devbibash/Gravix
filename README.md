<p align="center">
  <img src="assets/gravix-logo.svg" alt="Gravix logo" width="96">
</p>

<h1 align="center">Gravix Downloader</h1>

<p align="center">
  A fast, resumable download manager that splits files across many connections and many networks at once, with post-quantum hybrid TLS built in.
</p>

<p align="center">
  <a href="https://github.com/devbibash/Gravix/actions/workflows/ci.yml"><img src="https://github.com/devbibash/Gravix/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT">
  <img src="https://img.shields.io/badge/rust-1.85%2B-orange" alt="Rust 1.85+">
</p>

---

## Features

- **Multi-connection downloads.** Each file is split into chunks, with up to 32 connections per network. The chunk count adapts to how fast the server responds.
- **Multi-network bonding.** Wi-Fi, Ethernet and a phone hotspot can all download the same file at the same time. Each adapter is health-checked live, and Gravix reacts when you switch networks.
- **Safe resume.** Progress is saved in a checksummed sidecar file. A paused, crashed or expired download picks up where it stopped, and an expired link can be swapped for a new one without losing progress.
- **Google Drive links.** Paste a Drive share link (`/file/d/<id>/view`, `open?id=`, `uc?id=`) and Gravix fetches the file directly. Large files skip Google's virus-scan page.
- **Torrents.** Magnet links, `.torrent` links and local `.torrent` files download alongside everything else, with pause and resume.
- **Browser extension.** Chrome and Firefox can send their downloads to Gravix, or you can right-click a link and choose **Download with Gravix**. Your browser login comes along, so downloads that need you to be signed in still work. You can skip small files and exclude sites.
- **Bulk actions.** Ctrl+click or Ctrl+A to select several downloads, then resume, retry, pause or remove them together.
- **Reconnect after sleep.** Downloads that were running when the computer went to sleep reconnect on their own when it wakes.
- **Post-quantum hybrid TLS 1.3.** HTTPS connections offer `X25519MLKEM768` (ML-KEM-768 + X25519, IANA `0x11ec`) first. Servers that don't support it fall back to plain X25519 with no extra round trip.
- **Encryption at rest (optional).** Finished files can be sealed with X25519 + ML-KEM-768 + ChaCha20-Poly1305 and opened again with `gravix decrypt`.
- **Control.** Queues, schedule windows, a global speed limit, slow mode (256 KiB/s for calls and streaming), HTTPS-only mode, SHA-256 checks, and a block on `https` → `http` redirects.
- **Desktop app and CLI.** A native egui app with light and dark themes and screen-reader support through AccessKit, plus a `gravix` command-line tool.

## Install

### Windows installer

Download `Gravix-Setup-<version>.exe` from [Releases](https://github.com/devbibash/Gravix/releases).

### Build from source

You need [Rust](https://rustup.rs) 1.85 or newer.

```bash
git clone https://github.com/devbibash/Gravix.git
cd Gravix
cargo build --release
```

This produces two binaries in `target/release/`:

| Binary | What it is |
| :--- | :--- |
| `gravix-ui` | Desktop app |
| `gravix` | Command-line tool |

On Linux, install the GUI libraries first:

```bash
sudo apt-get install -y libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libgtk-3-dev
```

To build the Windows installer (needs [NSIS](https://nsis.sourceforge.io)), run `scripts/build-installer.ps1`.

## Usage

### Desktop app

Run `gravix-ui`, paste a URL or magnet link and press **Add**. Network, security and schedule settings are in the sidebar.

### Browser extension

The extension lives in [`extension/`](extension). To install it from source:

- **Chrome, Edge or Brave:** open `chrome://extensions`, turn on **Developer mode**, click **Load unpacked** and pick the `extension` folder.
- **Firefox:** open `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on** and pick `extension/manifest.json`. Then, under the add-on's **Permissions**, allow access to all sites so it can read cookies.

Keep the Gravix app running. The extension talks to it on `127.0.0.1:17892`, which only accepts requests from browser extensions, not from websites. If Gravix isn't running, downloads stay in the browser.

### Command line

```bash
# Download a file into the current folder
gravix add https://example.com/big.iso

# Torrents: magnet links or .torrent files
gravix add "magnet:?xt=urn:btih:<hash>&dn=<name>"
gravix add ./ubuntu.iso.torrent

# Google Drive share links work as-is
gravix add "https://drive.google.com/file/d/<file-id>/view?usp=sharing" --dir ~/Downloads

# Verify a checksum, limit speed, HTTPS only
gravix --limit-kbps 2048 --https-only add https://example.com/big.iso --sha256 <hex>

gravix list                    # show all downloads
gravix pause <id>
gravix resume <id>
gravix replace-url <id> <new-url> --resume
gravix adapters                # list networks and run health checks
gravix bench <url>             # single vs multi-connection vs multi-network
gravix security-info           # crypto suite and vault key fingerprint
gravix decrypt file.gxenc file # decrypt a file encrypted at rest
```

Run `gravix --help` or `gravix <command> --help` for every option.

## Project layout

| Crate | Purpose |
| :--- | :--- |
| `crates/core-engine` | Download engine: scheduling, chunking, adaptive streams, limits, queue, torrents |
| `extension` | Chrome and Firefox extension that sends links to the app |
| `crates/protocols` | HTTP/1.1 and HTTP/2 client, range handling, PQ hybrid TLS, Google Drive links |
| `crates/net-bind` | Lists network adapters, binds sockets to an adapter, health probes |
| `crates/storage` | SQLite state, resume sidecars, PQ hybrid encryption at rest |
| `crates/app-ui` | Desktop app (egui) |
| `crates/cli` | `gravix` command-line tool |
| `crates/test-harness` | Fault-injecting HTTP server for integration tests |

## Security

- **In transit:** TLS 1.3 key exchange is `X25519MLKEM768` from [draft-ietf-tls-ecdhe-mlkem](https://datatracker.ietf.org/doc/draft-ietf-tls-ecdhe-mlkem/). ML-KEM-768 is NIST [FIPS 203](https://csrc.nist.gov/pubs/fips/203/final). The connection stays secure as long as either X25519 or ML-KEM-768 is unbroken.
- **At rest:** each file gets a random 256-bit key. That key is wrapped with an X25519 + ML-KEM-768 hybrid KEM, combined through HKDF-SHA256, and the file is encrypted in authenticated 64 KiB ChaCha20-Poly1305 frames, with an authenticated end-of-file frame so a cut-off file is detected.
- The vault key (`vault.gxkey`) stays on your machine. Never commit it, and back it up if you rely on encryption at rest, because without it the files can't be recovered.

To report a vulnerability, see [SECURITY.md](SECURITY.md).

## Contributing

Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and follow the [Code of Conduct](CODE_OF_CONDUCT.md).

## License

Licensed under the [MIT License](LICENSE). Third-party crates and their licenses are listed in [THIRD_PARTY.md](THIRD_PARTY.md).
