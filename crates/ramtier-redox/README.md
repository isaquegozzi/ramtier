# `ramtier-redox` (`memcomp:` scheme prototype)

A `#![no_std]` + `alloc`, `#![forbid(unsafe_code)]` prototype of a **Redox OS compressed-memory scheme (`memcomp:`)** built directly on [`ramtier-core`](../ramtier-core).

## Scheme Paths

| Path | Operations | Behavior |
| :--- | :--- | :--- |
| `memcomp:page/<id>` | `write` (4096 B), `read` (4096 B) | Stores a 4 KiB page via 300 ns entropy pre-filter + Tier-1 LZ4; transparently loads from Tier-1, Tier-2 (`LZ4+Huffman`), or compressed `BackingPager`. |
| `memcomp:ctl` | `write` | Control commands: `recompress <min_age>` (Tier-2 idle recompression), `evict <max_bytes>` (Tier-3 incompressible-first LRU spill to backing store). |
| `memcomp:stats` | `read` | Live key-value telemetry (`pages`, `stored_bytes`, `ratio`, `dense_pages`, `backing_pages`). |

This keeps the scheme logic decoupled from Redox's `redox_syscall` transport so it builds and tests cleanly in Linux CI while mapping 1:1 to a native Redox `SchemeMut` daemon.
