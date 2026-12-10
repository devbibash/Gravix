<p align="center">
  <img src="assets/app-logo.png" alt="Gravix logo" width="140">
</p>

<h1 align="center">Gravix Downloader</h1>

<p align="center">
  <b>Download big files faster by using every internet connection you have.</b><br>
  Wi-Fi, cable and your phone's hotspot, all working on the same file at once.
</p>

<p align="center">
  <a href="https://github.com/devbibash/Gravix/releases/latest/download/Gravix-Setup.exe">
    <img src="https://img.shields.io/badge/Download%20for%20Windows-Gravix--Setup.exe-E11D48?style=for-the-badge&logo=windows&logoColor=white" alt="Download Gravix for Windows" height="48">
  </a>
</p>

<p align="center">
  Free and open source &middot; Windows 10 and 11 &middot;
  <a href="https://github.com/devbibash/Gravix/releases/latest/download/Gravix-Extension.zip">Browser extension</a> &middot;
  <a href="https://github.com/devbibash/Gravix/releases">All releases</a>
</p>

<p align="center">
  <a href="https://github.com/devbibash/Gravix/actions/workflows/ci.yml"><img src="https://github.com/devbibash/Gravix/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT">
</p>

---

## Why Gravix?

Most downloads use one connection on one network, so they crawl even when you have more bandwidth sitting idle. Gravix splits each file into pieces and pulls them in parallel, over every network your computer is connected to. When a download stops halfway, it picks up right where it left off.

## What it does

- **Faster downloads.** Many connections per file, spread across all your networks.
- **Never start over.** Pause, close the app, lose Wi-Fi or let the laptop sleep. Gravix resumes from where it stopped.
- **Works with your browser.** Add the extension and your downloads go straight to Gravix, still signed in to the site.
- **Google Drive and torrents.** Paste a Drive share link or a magnet link and it just works.
- **You stay in control.** Queues, schedules, speed limits and per-network data limits, so your mobile data doesn't run out.
- **Private by design.** No account, no ads, no tracking. Everything stays on your computer.

## Get started

1. Click **Download for Windows** above.
2. Open `Gravix-Setup.exe` and follow the steps. No admin rights needed.
3. Start Gravix, click **Add link**, paste a URL and watch it go.

> **"Windows protected your PC"?** If Windows shows this when you open the installer, click **More info** and then **Run anyway**. It appears for new apps that Windows hasn't seen many people install yet.

### Browser extension (optional)

The extension sends your browser's downloads to Gravix, still signed in to the site.

1. [Download **Gravix-Extension.zip**](https://github.com/devbibash/Gravix/releases/latest/download/Gravix-Extension.zip) and unzip it into a folder you'll keep (for example `Documents\Gravix-Extension`).
2. Load it in your browser:
   - **Chrome, Edge or Brave:** go to `chrome://extensions`, turn on **Developer mode**, click **Load unpacked** and pick the unzipped folder.
   - **Firefox:** go to `about:debugging#/runtime/this-firefox`, click **Load Temporary Add-on** and pick `manifest.json` in the unzipped folder. Then allow it access to all sites under the add-on's **Permissions**. Firefox removes temporary add-ons when it closes.

Keep Gravix running while you browse. The extension only talks to Gravix on your own computer, never to the internet. If Gravix isn't open, downloads simply stay in the browser.

## For developers

### Build from source

You need [Rust](https://rustup.rs) 1.85 or newer.

```bash
git clone https://github.com/devbibash/Gravix.git
cd Gravix
cargo build --release
```

This gives you `target/release/gravix-ui` (the desktop app) and `target/release/gravix` (the command-line tool).

On Linux, install the GUI libraries first:

```bash
sudo apt-get install -y libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libgtk-3-dev
```

To build the Windows installer (needs [NSIS](https://nsis.sourceforge.io)), run `scripts/build-installer.ps1`. Set `GRAVIX_SIGN_THUMBPRINT` to your code-signing certificate's thumbprint to sign it.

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

## License and legal

Gravix is free and open source under the [MIT License](LICENSE). Third-party libraries are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

By installing or using Gravix you agree to the [Terms of Service](docs/terms-of-service.md). The [Privacy Policy](docs/privacy-policy.md) explains how your data is handled: no accounts, no tracking, everything stays on your computer.
