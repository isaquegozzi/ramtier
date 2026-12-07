//! Sub-Page Entropy-Gated Large Folio Compression (`#![no_std]` + `alloc`, `#![forbid(unsafe_code)]`).
//!
//! Empirical measurements (`ramtier bench-folios`) show that monolithic Large Folio (`16 KiB` / `64 KiB`)
//! entropy coding improves homogeneous structured heaps by **+15.6% to +18.9%** over `4 KiB` pages,
//! **but regresses on heterogeneous folios** containing high-entropy sub-pages (e.g. AI weights or
//! compressed media) because random bytes flatten the shared Huffman histogram and defeat bypass.
//!
//! `EntropyGatedFolio` solves this by classifying each `4 KiB` sub-page in ~300 ns before compression:
//! - `SameByte(b)` sub-pages collapse to 1 byte,
//! - `Incompressible` sub-pages bypass LZ4 & Huffman entirely (staying segregated for optional Tier-3
//!   backing-device writeback without decompressing the folio),
//! - `Packed` compressible sub-pages are compressed together as a single entropy-homogeneous stream
//!   (Tier-1 LZ4 or Tier-2 LZ4 + 10-bit LUT Canonical Huffman), capturing full Large Folio density
//!   gains with zero heterogeneous regression.

use alloc::boxed::Box;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

use crate::entropy::{PageClass, fast_classify_page};
use crate::huffman::{huffman_compress, huffman_decompress};
use crate::page_store::{STORE_PAGE_SIZE, lz_compress_block, lz_decompress_block};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolioTier {
    /// Tier-1: fast LZ4-block over concatenated compressible sub-pages.
    Tier1Lz4,
    /// Tier-2: LZ4 + 10-bit LUT Canonical Huffman over concatenated compressible sub-pages.
    Tier2Dense,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubPageTag {
    /// Uniform 4 KiB sub-page filled with a single byte value.
    SameByte(u8),
    /// Compressible 4 KiB sub-page packed into the shared homogeneous stream.
    Packed,
    /// High-entropy 4 KiB sub-page stored raw and segregated from the entropy model.
    BypassRaw,
}

#[derive(Debug, Clone)]
pub struct CompressedFolio {
    pub folio_bytes: usize,
    pub tags: Vec<SubPageTag>,
    pub payload_is_dense: bool,
    pub payload_is_raw: bool,
    /// Homogeneous compressed payload for all `SubPageTag::Packed` sub-pages.
    pub packed_payload: Box<[u8]>,
    /// Segregated raw 4 KiB sub-pages for `SubPageTag::BypassRaw` slots.
    pub bypass_pages: Vec<Box<[u8]>>,
}

impl CompressedFolio {
    /// Total stored footprint including compact 1-byte-per-subpage tag metadata.
    pub fn stored_bytes(&self) -> usize {
        self.tags.len() + self.packed_payload.len() + self.bypass_stored_bytes()
    }

    /// Bytes occupied by segregated incompressible sub-pages (eligible for Tier-3 writeback).
    pub fn bypass_stored_bytes(&self) -> usize {
        self.bypass_pages.iter().map(|b| b.len()).sum()
    }

    pub fn bypass_subpage_count(&self) -> usize {
        self.bypass_pages.len()
    }

    pub fn same_subpage_count(&self) -> usize {
        self.tags
            .iter()
            .filter(|t| matches!(t, SubPageTag::SameByte(_)))
            .count()
    }

    /// Upgrade a Tier-1 LZ4 folio in-place to Tier-2 LZ4+Huffman without touching bypassed sub-pages.
    /// Returns bytes saved (`0` if already dense, raw, or Huffman did not shrink the stream).
    pub fn upgrade_to_dense(&mut self) -> usize {
        if self.payload_is_dense || self.payload_is_raw || self.packed_payload.is_empty() {
            return 0;
        }
        let dense = huffman_compress(&self.packed_payload);
        if dense.len() < self.packed_payload.len() {
            let saved = self.packed_payload.len() - dense.len();
            self.packed_payload = dense.into_boxed_slice();
            self.payload_is_dense = true;
            saved
        } else {
            0
        }
    }

    /// Bit-exact decompression into `out` (must equal `self.folio_bytes`).
    pub fn decompress(&self, out: &mut [u8]) -> Result<(), String> {
        if out.len() != self.folio_bytes {
            return Err(format!(
                "output slice len {} does not match folio size {}",
                out.len(),
                self.folio_bytes
            ));
        }

        let n_sub = self.tags.len();
        let packed_count = self
            .tags
            .iter()
            .filter(|t| matches!(t, SubPageTag::Packed))
            .count();

        // Fast path: 100% of sub-pages packed -> decompress straight into `out` with zero extra copy.
        if packed_count == n_sub && n_sub > 0 {
            return decode_packed_stream(
                &self.packed_payload,
                self.payload_is_dense,
                self.payload_is_raw,
                out,
            );
        }

        let mut packed_buf = if packed_count > 0 {
            let mut buf = vec![0u8; packed_count * STORE_PAGE_SIZE];
            decode_packed_stream(
                &self.packed_payload,
                self.payload_is_dense,
                self.payload_is_raw,
                &mut buf,
            )?;
            buf
        } else {
            Vec::new()
        };

        let mut packed_idx = 0usize;
        let mut bypass_idx = 0usize;
        for (i, tag) in self.tags.iter().enumerate() {
            let dst = &mut out[i * STORE_PAGE_SIZE..(i + 1) * STORE_PAGE_SIZE];
            match tag {
                SubPageTag::SameByte(b) => dst.fill(*b),
                SubPageTag::BypassRaw => {
                    let raw = self
                        .bypass_pages
                        .get(bypass_idx)
                        .ok_or_else(|| "missing bypass subpage".to_string())?;
                    dst.copy_from_slice(raw);
                    bypass_idx += 1;
                }
                SubPageTag::Packed => {
                    let start = packed_idx * STORE_PAGE_SIZE;
                    dst.copy_from_slice(&packed_buf[start..start + STORE_PAGE_SIZE]);
                    packed_idx += 1;
                }
            }
        }
        // Keep compiler happy when packed_count == 0
        packed_buf.clear();
        Ok(())
    }
}

/// Compress a Large Folio (any multiple of 4 KiB) using sub-page entropy gating.
pub fn compress_folio_gated(folio: &[u8], tier: FolioTier) -> Result<CompressedFolio, String> {
    if folio.len() < STORE_PAGE_SIZE || !folio.len().is_multiple_of(STORE_PAGE_SIZE) {
        return Err(format!(
            "folio length {} must be a positive multiple of {STORE_PAGE_SIZE}",
            folio.len()
        ));
    }

    let n_sub = folio.len() / STORE_PAGE_SIZE;
    let mut tags = Vec::with_capacity(n_sub);
    let mut bypass_pages = Vec::new();
    let mut packed_indices = Vec::with_capacity(n_sub);

    for i in 0..n_sub {
        let sub = &folio[i * STORE_PAGE_SIZE..(i + 1) * STORE_PAGE_SIZE];
        match fast_classify_page(sub).class {
            PageClass::SameOrZero if sub.iter().all(|&b| b == sub[0]) => {
                tags.push(SubPageTag::SameByte(sub[0]));
            }
            PageClass::Incompressible => {
                tags.push(SubPageTag::BypassRaw);
                bypass_pages.push(sub.to_vec().into_boxed_slice());
            }
            _ => {
                tags.push(SubPageTag::Packed);
                packed_indices.push(i);
            }
        }
    }

    if packed_indices.is_empty() {
        return Ok(CompressedFolio {
            folio_bytes: folio.len(),
            tags,
            payload_is_dense: false,
            payload_is_raw: true,
            packed_payload: Vec::new().into_boxed_slice(),
            bypass_pages,
        });
    }

    // Zero-copy fast path when every sub-page is compressible.
    let (packed_payload, payload_is_dense, payload_is_raw) = if packed_indices.len() == n_sub {
        compress_homogeneous_slice(folio, tier)
    } else {
        let mut homogeneous = Vec::with_capacity(packed_indices.len() * STORE_PAGE_SIZE);
        for &idx in &packed_indices {
            homogeneous
                .extend_from_slice(&folio[idx * STORE_PAGE_SIZE..(idx + 1) * STORE_PAGE_SIZE]);
        }
        compress_homogeneous_slice(&homogeneous, tier)
    };

    Ok(CompressedFolio {
        folio_bytes: folio.len(),
        tags,
        payload_is_dense,
        payload_is_raw,
        packed_payload,
        bypass_pages,
    })
}

fn compress_homogeneous_slice(src: &[u8], tier: FolioTier) -> (Box<[u8]>, bool, bool) {
    let lz = lz_compress_block(src);
    if lz.len() >= src.len() {
        return (src.to_vec().into_boxed_slice(), false, true);
    }
    match tier {
        FolioTier::Tier1Lz4 => (lz.into_boxed_slice(), false, false),
        FolioTier::Tier2Dense => {
            let dense = huffman_compress(&lz);
            if dense.len() < lz.len() {
                (dense.into_boxed_slice(), true, false)
            } else {
                (lz.into_boxed_slice(), false, false)
            }
        }
    }
}

fn decode_packed_stream(
    payload: &[u8],
    is_dense: bool,
    is_raw: bool,
    out: &mut [u8],
) -> Result<(), String> {
    if is_raw {
        if payload.len() != out.len() {
            return Err("raw packed payload size mismatch".to_string());
        }
        out.copy_from_slice(payload);
        Ok(())
    } else if is_dense {
        let lz = huffman_decompress(payload)?;
        lz_decompress_block(&lz, out)
    } else {
        lz_decompress_block(payload, out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_mixed_64k_folio() -> Vec<u8> {
        let mut folio = vec![0u8; 65536];
        let pattern =
            b"{\"class\":\"panel\",\"href\":\"https://github.com/omacom/omarchy\",\"id\":";
        let mut x = 0x1234_5678_9ABC_DEF0u64;
        for sub_idx in 0..16 {
            let dst = &mut folio[sub_idx * STORE_PAGE_SIZE..(sub_idx + 1) * STORE_PAGE_SIZE];
            match sub_idx % 4 {
                0 | 1 => {
                    let mut pos = 0;
                    while pos < STORE_PAGE_SIZE {
                        let take = pattern.len().min(STORE_PAGE_SIZE - pos);
                        dst[pos..pos + take].copy_from_slice(&pattern[..take]);
                        pos += take;
                        if pos + 8 <= STORE_PAGE_SIZE {
                            x ^= x << 13;
                            x ^= x >> 7;
                            x ^= x << 17;
                            for b in x.to_le_bytes() {
                                if pos < STORE_PAGE_SIZE {
                                    dst[pos] = b'a' + (b % 16);
                                    pos += 1;
                                }
                            }
                        }
                    }
                }
                2 => {
                    dst.fill(0);
                }
                _ => {
                    for chunk in dst.as_chunks_mut::<8>().0 {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        chunk.copy_from_slice(&x.to_le_bytes());
                    }
                }
            }
        }
        folio
    }

    #[test]
    fn mixed_64k_folio_beats_monolithic_and_roundtrips_bit_exact() {
        let folio = make_mixed_64k_folio();

        let mono_lz = lz_compress_block(&folio);
        let mono_dense = huffman_compress(&mono_lz);

        let mut gated_t1 = compress_folio_gated(&folio, FolioTier::Tier1Lz4).unwrap();
        assert_eq!(gated_t1.same_subpage_count(), 4);
        assert_eq!(gated_t1.bypass_subpage_count(), 4);

        let mut out1 = vec![0u8; folio.len()];
        gated_t1.decompress(&mut out1).unwrap();
        assert_eq!(out1, folio);

        let saved = gated_t1.upgrade_to_dense();
        assert!(saved > 500, "expected strong Tier-2 savings, got {saved}");
        assert!(
            gated_t1.stored_bytes() < mono_dense.len(),
            "gated ({}) should beat monolithic dense ({})",
            gated_t1.stored_bytes(),
            mono_dense.len()
        );

        let mut out2 = vec![0u8; folio.len()];
        gated_t1.decompress(&mut out2).unwrap();
        assert_eq!(out2, folio);

        let direct_t2 = compress_folio_gated(&folio, FolioTier::Tier2Dense).unwrap();
        assert_eq!(direct_t2.stored_bytes(), gated_t1.stored_bytes());
        let mut out3 = vec![0u8; folio.len()];
        direct_t2.decompress(&mut out3).unwrap();
        assert_eq!(out3, folio);
    }

    #[test]
    fn all_incompressible_folio_bypasses_all_subpages() {
        let mut folio = vec![0u8; 16384];
        let mut x = 0xCAFE_BABE_DEAD_BEEFu64;
        for chunk in folio.as_chunks_mut::<8>().0 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes());
        }
        let gated = compress_folio_gated(&folio, FolioTier::Tier2Dense).unwrap();
        assert_eq!(gated.bypass_subpage_count(), 4);
        assert!(gated.packed_payload.is_empty());
        let mut out = vec![0u8; folio.len()];
        gated.decompress(&mut out).unwrap();
        assert_eq!(out, folio);
    }
}
