This is librqbit-tracker-comms 9.1.0 with one change, in
`src/tracker_comms_udp.rs` (`UdpTrackerClient::new`): fall back to an IPv4
socket when the host has no IPv6. Without it the torrent client can't start
there at all. Used through `[patch.crates-io]` in godl's Cargo.toml; drop it
once upstream does the same.
