# DHT changes for Peregrine Falcon

This crate builds from the same librqbit 9.1.0 source as the rest of the vendored MDM engine. The [Apache 2.0 license](../../LICENSE) applies. Changes to `src/lib.rs`, `src/dht.rs` and `src/routing_table.rs` are marked in each file.

## Discovery

* Both IPv4 and IPv6 keep their own routing tables and lookup tasks. Each request uses its first response for callbacks and discovery. The MDM receive loop continues after Windows UDP errors 10040, 10052 and 10054.
* `DhtState::get_peers_for_metadata` performs a read-only lookup without announcing a listener. The resolver can drop the stream as soon as a peer supplies verified metadata.
* `DhtState::set_routing_hints` provides fallback addresses without inserting them into the live tables. Queries from other clients never receive those hints. A newly added route wakes open lookups while requests to earlier hints may still be pending.
* Each address family starts with up to eight roots and expands to sixteen after two seconds and twenty-four after six seconds. Returning an address does not establish that it is reachable. A lookup keeps expanding until it is dropped, even after receiving candidates. The deadlines are measured from the start of the round so routing changes cannot postpone them.
* Queries and peer results are deduplicated by endpoint within a round. Peer addresses with port zero, unspecified or multicast IPs, or the IPv4 broadcast address are discarded. `requery_now` starts a fresh round immediately. Referrals beyond four hops must move strictly closer to the target, with an eight-hop maximum for peer discovery.
* A request times out after five seconds. Bootstrap retries use exponential backoff starting at two seconds with jitter. An empty response is retried while both tables are empty. A responding server stops retries to silent servers. Explicit lists replace the defaults, including an empty list that disables bootstrap. Defaults add `router.bittorrent.com:6881` and `router.bt.ouinet.work:6881` to the MDM list. Bootstrap only sends `find_node` for the session's DHT ID.
* Dropping a lookup withdraws unanswered transactions without removing another live request that reused the same ID. Network activity and timeout counters remain available to the MDM network monitor.

## Routing cache

`DhtState::responsive_nodes` exports remote contacts that answered a routing check within the last fifteen minutes and have no subsequent failed check. The node ID and endpoint must both match. A protocol error counts as network activity but cannot verify a contact. Replacing a bad contact leaves the table size unchanged.

The application owns the optional profile-local `bt/dht-nodes-v1.json` cache. It stores at most 32 public IPv4 ID and UDP address pairs, one per /24, and ignores files larger than 4096 bytes or older than 24 hours. Empty snapshots leave existing files untouched. Live IPv6 discovery does not change the v1 format.

## Offline regression tests

Run `cargo test --locked --offline engine::bt::dht_cache::` at the application root. Tests use temporary profiles, numeric loopback addresses and Tokio's test clock. Coverage includes single-response discovery, late or silent hints, stale peers, invalid replies, cancellation, network recovery, oversized UDP datagrams and a chain of six referrals. The crate tests also cover endpoint verification, expiration and replacement of a failed routing contact.
