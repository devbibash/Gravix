# Security Policy

## Supported versions

Security fixes go into the latest release on `main`.

## Reporting a vulnerability

Please **don't** report vulnerabilities in public issues.

Report them privately through [GitHub private vulnerability reporting](https://github.com/devbibash/Gravix/security/advisories/new). Include:

- what is affected (a crate, file or feature, such as PQ TLS, encryption at rest, or redirect handling)
- steps to reproduce or a proof of concept
- the impact you expect

You'll get an acknowledgement within 7 days. Once a fix is released, we'll credit you in the advisory unless you'd rather stay anonymous.

## Scope

These are especially in scope:

- the `X25519MLKEM768` TLS key exchange (`crates/protocols/src/pq_tls.rs`)
- encryption at rest and the vault key format (`crates/storage/src/pq_crypto.rs`)
- writing files outside the chosen save folder (path traversal)
- HTTPS downgrades and redirect handling
- credentials leaking through logs, the database or the UI
