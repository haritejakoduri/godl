This is librqbit-dualstack-sockets 0.7.0 with one change, in
`src/bind_device.rs`: iOS binds to a network device as macOS does. Without
it, it doesn't compile for iPhones.

Used through `[patch.crates-io]` in godl's Cargo.toml; drop it once upstream
does the same.
