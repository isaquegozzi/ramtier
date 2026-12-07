#![no_std]
#![forbid(unsafe_code)]

//! Zero-dependency, `#![no_std]`, `#![forbid(unsafe_code)]` primitives for 4-tier RAM compression.
//!
//! - `--no-default-features`: pure `no_std` + `no_alloc` 4 KiB entropy pre-filter (`entropy`).
//! - Default `alloc` feature: adds canonical length-limited Huffman (`huffman`), LZ4-block codec,
//!   2-stage idle recompression (`LZ4 -> LZ4+Huffman`), and LRU budget eviction (`page_store`).

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod entropy;

#[cfg(feature = "alloc")]
pub mod huffman;

#[cfg(feature = "alloc")]
pub mod page_store;

#[cfg(feature = "alloc")]
pub mod folio;
