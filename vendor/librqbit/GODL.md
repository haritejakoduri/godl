This is librqbit 9.1.0, without its web interface and examples, with these
changes, the first two in `src/torrent_state/live/mod.rs`:

- What a peer sends is written to disk and checksummed by a task of its own
  (`task_write_chunks`), in batches, with a limit on how much may be waiting
  per peer and altogether. It used to happen in between reads from the peer,
  16 KiB at a time, each with a `block_in_place`. That roughly halved the
  speed of a fast peer and cost about as much processor time again.
- The number of requests outstanding with a peer (`PeerFlowControl`) grows
  with its speed, from the usual 128 up to 512, if the peer's reqq allows.
  128 is 2 MiB, which over a round trip of 80 ms means 25 MB/s at most.
- With a SOCKS5 proxy, trackers that speak UDP are left out (`src/session.rs`):
  they were asked directly, around the proxy.

Used through `[patch.crates-io]` in godl's Cargo.toml; drop it once upstream
does the same.
