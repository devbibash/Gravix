# Third-Party Dependencies

Gravix Downloader uses only permissively licensed dependencies (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0).
This file is updated at each milestone as crates are added.

## M1 Dependencies

| Crate | License | Purpose |
| :--- | :--- | :--- |
| `tokio` | MIT | Async runtime |
| `bytes` | MIT | Zero-copy byte buffers |
| `futures-util` | MIT OR Apache-2.0 | Async stream utilities |
| `http` | MIT OR Apache-2.0 | HTTP types |
| `http-body-util` | MIT | HTTP body combinators |
| `hyper` | MIT | HTTP/1.1 & HTTP/2 client/server |
| `hyper-util` | MIT | Tokio integration for hyper |
| `rustls` | Apache-2.0 OR ISC OR MIT | TLS implementation |
| `tokio-rustls` | MIT OR Apache-2.0 | Async TLS streams |
| `rustls-native-certs` | Apache-2.0 OR ISC OR MIT | OS native TLS root CA store |
| `url` | MIT OR Apache-2.0 | RFC 3986 URL parser |
| `socket2` | MIT OR Apache-2.0 | Low-level cross-platform socket binding |
| `libc` | MIT OR Apache-2.0 | Unix network interface enumeration & `setsockopt` |
| `windows-sys` | MIT OR Apache-2.0 | Windows `GetAdaptersAddresses` & Winsock bindings |
| `serde` / `serde_json` | MIT OR Apache-2.0 | Serialization |
| `rusqlite` | MIT (SQLite itself is Public Domain) | Embedded SQLite database |
| `crc32fast` | MIT OR Apache-2.0 | Sidecar integrity checksum |
| `sha2` | MIT OR Apache-2.0 | Optional file SHA-256 verification |
| `hex` | MIT OR Apache-2.0 | Hex encoding |
| `uuid` | Apache-2.0 OR MIT | Download identifiers |
| `chrono` | MIT OR Apache-2.0 | Timestamps |
| `clap` | MIT OR Apache-2.0 | CLI argument parsing |
| `thiserror` | MIT OR Apache-2.0 | Structured error types |
| `anyhow` | MIT OR Apache-2.0 | Application error handling |
| `tracing` / `tracing-subscriber` | MIT | Structured logging |
| `directories` | MIT OR Apache-2.0 | Standard OS config/data directories |
| `eframe` / `egui` | MIT OR Apache-2.0 | Cross-platform immediate-mode desktop GUI (with AccessKit) |
| `fips203` | MIT OR Apache-2.0 | Pure-Rust NIST FIPS 203 ML-KEM-768 post-quantum KEM |
| `x25519-dalek` | BSD-3-Clause | Classical X25519 elliptic-curve Diffie-Hellman |
| `chacha20poly1305` | Apache-2.0 OR MIT | Authenticated encryption (AEAD) for hybrid vault & file encryption |
| `hkdf` | MIT OR Apache-2.0 | RFC 5869 HKDF key combiner for classical + post-quantum shared secrets |
| `zeroize` | Apache-2.0 OR MIT | Deterministic secret key memory zeroization |
| `rand_core` | MIT OR Apache-2.0 | OS CSPRNG traits |
| `tempfile` | MIT OR Apache-2.0 | Temporary directories in tests |
| `librqbit` | Apache-2.0 | BitTorrent engine for magnet links and `.torrent` files |
