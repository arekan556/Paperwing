# librqbit 9.1.0 in Paperwing

Paperwing uses the Rust libraries from [anefzaoui/rqbit at 8b3065ba84a4b19f9e2d626a4e3f3795df5547a0](https://github.com/anefzaoui/rqbit/tree/8b3065ba84a4b19f9e2d626a4e3f3795df5547a0), a fork of [Igor Katson's rqbit](https://github.com/ikatson/rqbit). The [upstream notice](LICENSE) reads “Copyright 2021 Igor Katson”. These crates retain the [Apache License, Version 2.0](https://www.apache.org/licenses/LICENSE-2.0). The [Windows notices](../../THIRD-PARTY-NOTICES.txt) include the license text.

[Mister Download Manager's manifest at d891c222688a5488372048307d20342723438534](https://github.com/anefzaoui/misterdownloadmanager/blob/d891c222688a5488372048307d20342723438534/Cargo.toml#L376-L390) identifies this revision and the separate [uTP transport](../librqbit-utp/PEREGRINE.md). Its [torrent credits](https://github.com/anefzaoui/misterdownloadmanager/blob/d891c222688a5488372048307d20342723438534/ATTRIBUTION.md#torrents-mdm-torrent) identify the contributors whose upstream fixes the fork incorporates. Paperwing takes the libraries directly from their repositories. The MDM application is outside this distribution. Paperwing's own code retains its [MIT license](../../LICENSE).

## Build scope

The [application manifest](../../Cargo.toml) selects the local `librqbit` crate with default features disabled and `rust-tls` and `disable-upload` enabled. The Windows x64 dependency graph uses eleven crates from this directory. The optional `librqbit-upnp-serve` crate remains in the source workspace. The separate `librqbit-dualstack-sockets` package comes from crates.io.

## Local changes

* [Transport selection](crates/librqbit/src/stream_connect.rs) gives uTP a short head start on the next connection to a peer that accepted TCP but dropped the BitTorrent handshake. Hints expire with time or session shutdown. The same fallback also covers the transfer after metadata resolution. The [DHT](crates/dht/src/dht.rs) checks remaining cached contacts in bounded batches when the first routes do not find a peer.
* [Peer connections](crates/librqbit/src/peer_connection.rs) merge partial BEP 10 announcements and respect disabled extensions. The [handshake decoder](crates/peer_binary_protocol/src/extended/handshake.rs) represents omitted IDs as absent. The [BEP 9 decoder](crates/peer_binary_protocol/src/lib.rs) skips unrecognized metadata message types without accepting malformed known messages.
* [Cargo.toml](Cargo.toml) removes the command-line and desktop applications from the workspace. The source subset omits the web UI, test fixtures, benchmark and upstream project tooling. The application supplies the lockfile.
* [session.rs](crates/librqbit/src/session.rs) and [torrent_state/mod.rs](crates/librqbit/src/torrent_state/mod.rs) preserve per-torrent tracker settings, use read-only DHT queries during metadata lookup and support an outgoing uTP socket without opening a peer listener.
* [dht_utils.rs](crates/librqbit/src/dht_utils.rs) deduplicates peer attempts, limits retries after transient connection failures and places the peer that supplied verified metadata first for the subsequent download.
* [peer_info_reader/mod.rs](crates/librqbit/src/peer_info_reader/mod.rs) bounds outstanding metadata requests, checks sizes and requested pieces, and times out stalled transfers. [ut_metadata.rs](crates/peer_binary_protocol/src/extended/ut_metadata.rs) exposes the declared size. [read_buf.rs](crates/librqbit/src/read_buf.rs) reports a failed read as a read error.
* [torrent_state/live/mod.rs](crates/librqbit/src/torrent_state/live/mod.rs) disables the outgoing metadata extension and skips serving metadata pieces when uploads are disabled.
* [DHT changes](crates/dht/PEREGRINE.md) cover `crates/dht/src/lib.rs`, `dht.rs` and `routing_table.rs`, including bootstrap, read-only peer discovery, cancellation and routing hints.
