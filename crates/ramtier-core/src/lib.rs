#![no_std]
#![forbid(unsafe_code)]

//! Zero-dependency, `#![no_std]`, `#![forbid(unsafe_code)]` primitives for tiered RAM compression.
//!
//! - With `--no-default-features`: pure `no_std` + `no_alloc` 4 KiB entropy pre-filter (`entropy`).
//! - With default `alloc` feature: adds the LZ4-block codec and `TieredPageStore` (`page_store`).

#[cfg(feature = "alloc")]
extern crate alloc;

pub mod entropy;

#[cfg(feature = "alloc")]
pub mod page_store;
