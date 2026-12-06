# `ramtier-core`

Zero-dependency, zero-`unsafe`, `#![no_std]` core primitives for tiered RAM compression:

- **`entropy` (pure `#![no_std]`, zero heap allocation with `--no-default-features`):** 256-probe strided 4 KiB page classifier (`fast_classify_page`) running at ~300 ns/page (10–12 GiB/s) to fast-reject incompressible AI/media/encrypted pages before invoking a compressor.
- **`page_store` (`#![no_std]` + `alloc`):** Portable LZ4-format raw 4 KiB block compressor/decompressor (`lz_compress_block`, `lz_decompress_block`) and `TieredPageStore` (`BTreeMap`-backed, requiring no OS hash randomness) — designed for reuse in **Redox OS (`memcomp:`)**, **FreeBSD**, embedded systems, and kernel memory-management prototypes.

```bash
# Verify pure no_std / no_alloc build (entropy classifier only)
cargo check -p ramtier-core --no-default-features

# Verify full no_std + alloc build & tests (entropy + LZ4 + TieredPageStore)
cargo test -p ramtier-core
```
