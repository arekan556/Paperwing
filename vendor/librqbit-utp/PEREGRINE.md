# librqbit-utp 0.7.0 in Peregrine Falcon

This is the Rust uTP transport from [ikatson/librqbit-utp at 06e1c53c8df6edb2830d6aab64a6d4bed8479908](https://github.com/ikatson/librqbit-utp/tree/06e1c53c8df6edb2830d6aab64a6d4bed8479908). The [upstream notice](LICENSE) reads “Copyright 2021 Igor Katson”. The library retains the [Apache License, Version 2.0](https://www.apache.org/licenses/LICENSE-2.0). The [Windows notices](../../THIRD-PARTY-NOTICES.txt) include the license text.

[Mister Download Manager's manifest at d891c222688a5488372048307d20342723438534](https://github.com/anefzaoui/misterdownloadmanager/blob/d891c222688a5488372048307d20342723438534/Cargo.toml#L387-L390) pins this revision for its Windows UDP error handling. It includes fixes made after the 0.7.0 release while retaining that package version. The [application manifest](../../Cargo.toml) uses a local Cargo patch to supply this revision to [librqbit](../rqbit/PEREGRINE.md).

## Local changes

[src/congestion/cubic.rs](src/congestion/cubic.rs) drops the `std::f64` module import so `f64::INFINITY` resolves to the primitive type's associated constant. This leaves the congestion control algorithm unchanged. The source subset retains the crate manifest, library, examples, README and original license. The application supplies the lockfile.
