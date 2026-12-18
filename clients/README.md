# Kaarya Windows client (Rust)

Two crates: `core` (shared, OS-neutral: the session, the overlay, the safety
rules, the protocol) and `windows` (screen capture, input, UI Automation,
hooks, the overlay window). Details of the Windows backends: `windows/README.md`.

```
cd clients
cargo test --locked -p kaarya-client-core -p kaarya-windows                 # on any OS
cargo build --release --locked -p kaarya-windows --bins                     # on Windows
```

Users never need these commands: `Install.cmd` builds and tests everything.
Dependencies are pinned exactly in `Cargo.toml`, with checksums in `Cargo.lock`.
