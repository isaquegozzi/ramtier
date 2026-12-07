# FreeBSD `md(4)`-Style Compressed Swap Pager Prototype (C99 + `ramtier-ffi`)

This standalone C99 example demonstrates how a FreeBSD (or any POSIX C) daemon or memory-disk prototype can embed `ramtier-core`'s 4-tier engine via `libramtier_ffi.a` and `ramtier_core.h`:

1. **Fast-reject pre-filter (~300 ns/4K):** skips incompressible ZFS/media/AI pages immediately.
2. **Tier-1 LZ4-block:** fast hot-path page-out compression (`ramtier_store_put`).
3. **Tier-2 Canonical Huffman:** idle background recompression (`ramtier_store_recompress_cold`).
4. **Tier-3 Incompressible-first LRU eviction:** enforces a hard RAM pool budget (`ramtier_store_evict_budget`) without LRU inversion.

## Build & Run

```bash
cargo build -p ramtier-ffi --release
make -C examples/freebsd-mdcomp test
```
