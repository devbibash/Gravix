# Contributing to Gravix

Thanks for helping. Bug reports, fixes, translations and docs are all welcome.

## Before you start

- For a bug, open an issue with steps to reproduce, your OS, and the output of `gravix --version`.
- For a larger feature, open an issue first so we can agree on the approach before you write code.
- For a security problem, **don't** open a public issue. Follow [SECURITY.md](SECURITY.md) instead.

## Development setup

```bash
git clone https://github.com/devbibash/Gravix.git
cd Gravix
cargo build
cargo test --workspace
```

You need Rust 1.85 or newer. On Linux, also install the GUI libraries listed in the [README](README.md#build-from-source).

## Before opening a pull request

CI runs these on Linux, macOS and Windows. Run them locally first:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

- Keep each pull request focused on one change.
- Add or update tests for any behavior you change. For network edge cases, `crates/test-harness` provides a fault-injecting server.
- Use the existing style. Write clear commit messages in the imperative mood, for example "Resume downloads after adapter switch".
- New dependencies must use a permissive license (MIT, Apache-2.0, BSD, ISC, Zlib). Add them to [THIRD_PARTY.md](THIRD_PARTY.md).
- Never commit databases, `*.gxkey` vault keys, certificates or other secrets. `.gitignore` already covers the common ones.
- Changes to cryptography (`pq_tls.rs`, `pq_crypto.rs`) need a test and a short explanation of the design in the PR.

## Translations

UI strings live in `i18n/`. Copy `en-US.json` to your locale (for example `ne-NP.json`) and translate the values, not the keys.

## License

By contributing, you agree that your work is dual-licensed under MIT OR Apache-2.0, the same terms as the project.
