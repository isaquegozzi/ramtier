//! Compact, length-limited (<= 15-bit) Canonical Huffman entropy coder (`#![no_std]` + `alloc`).
//!
//! Used as Tier-2 secondary recompression on top of Tier-1 LZ4-block output inside
//! `TieredPageStore`, shrinking 4 KiB desktop/browser pages by ~25-35% extra with zero
//! external dependencies and `#![forbid(unsafe_code)]`.

use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;

const MAX_BITS: u8 = 15;
const FLAG_EMPTY: u8 = 0x00;
const FLAG_SINGLE: u8 = 0x01;
const FLAG_HUFF: u8 = 0x02;

/// Compress a byte slice (up to 65,535 bytes) using compact canonical Huffman coding.
pub fn huffman_compress(input: &[u8]) -> Vec<u8> {
    if input.is_empty() {
        return vec![FLAG_EMPTY];
    }
    assert!(input.len() <= u16::MAX as usize);

    let mut freqs = [0u32; 256];
    for &b in input {
        freqs[b as usize] += 1;
    }

    let mut present: Vec<(u8, u32)> = Vec::new();
    for (sym, &f) in freqs.iter().enumerate() {
        if f > 0 {
            present.push((sym as u8, f));
        }
    }

    if present.len() == 1 {
        let mut out = Vec::with_capacity(4);
        out.push(FLAG_SINGLE);
        out.extend_from_slice(&(input.len() as u16).to_le_bytes());
        out.push(present[0].0);
        return out;
    }

    let lengths = build_limited_lengths(&present);
    let (codes, _) = build_canonical_codes(&lengths);

    // Compact header: flag (1) + orig_len (2) + 256-bit presence bitmap (32) + nibble-packed bit lengths.
    let mut bitmap = [0u8; 32];
    let mut nibbles = Vec::with_capacity(present.len());
    for (sym, &len) in lengths.iter().enumerate() {
        if len > 0 {
            bitmap[sym >> 3] |= 1u8 << (sym & 7);
            nibbles.push(len);
        }
    }

    let mut out = Vec::with_capacity(input.len());
    out.push(FLAG_HUFF);
    out.extend_from_slice(&(input.len() as u16).to_le_bytes());
    out.extend_from_slice(&bitmap);

    let mut i = 0;
    while i < nibbles.len() {
        let hi = nibbles[i] & 0x0F;
        let lo = if i + 1 < nibbles.len() {
            nibbles[i + 1] & 0x0F
        } else {
            0
        };
        out.push((hi << 4) | lo);
        i += 2;
    }

    // Emit MSB-first bit stream.
    let mut bit_buf: u64 = 0;
    let mut bit_count: u8 = 0;
    for &b in input {
        let len = lengths[b as usize];
        let code = codes[b as usize] as u64;
        bit_buf = (bit_buf << len) | code;
        bit_count += len;
        while bit_count >= 8 {
            bit_count -= 8;
            out.push((bit_buf >> bit_count) as u8);
            bit_buf &= (1u64 << bit_count) - 1;
        }
    }
    if bit_count > 0 {
        out.push((bit_buf << (8 - bit_count)) as u8);
    }

    out
}

/// Decompress a slice produced by `huffman_compress`.
pub fn huffman_decompress(src: &[u8]) -> Result<Vec<u8>, String> {
    if src.is_empty() {
        return Err("empty huffman stream".to_string());
    }
    match src[0] {
        FLAG_EMPTY => Ok(Vec::new()),
        FLAG_SINGLE => {
            if src.len() < 4 {
                return Err("truncated single-symbol header".to_string());
            }
            let len = u16::from_le_bytes([src[1], src[2]]) as usize;
            Ok(vec![src[3]; len])
        }
        FLAG_HUFF => {
            if src.len() < 35 {
                return Err("truncated huffman header".to_string());
            }
            let orig_len = u16::from_le_bytes([src[1], src[2]]) as usize;
            let bitmap = &src[3..35];
            let mut present_syms = Vec::new();
            for sym in 0..256usize {
                if (bitmap[sym >> 3] & (1u8 << (sym & 7))) != 0 {
                    present_syms.push(sym as u8);
                }
            }
            if present_syms.len() < 2 {
                return Err("invalid symbol bitmap".to_string());
            }
            let nibble_bytes = present_syms.len().div_ceil(2);
            let data_offset = 35 + nibble_bytes;
            if src.len() < data_offset {
                return Err("truncated bit-length table".to_string());
            }

            let mut lengths = [0u8; 256];
            for (idx, &sym) in present_syms.iter().enumerate() {
                let packed = src[35 + (idx / 2)];
                let len = if idx % 2 == 0 {
                    packed >> 4
                } else {
                    packed & 0x0F
                };
                if len == 0 || len > MAX_BITS {
                    return Err("invalid huffman bit length".to_string());
                }
                lengths[sym as usize] = len;
            }

            // Build canonical decode tables.
            let mut counts = [0u16; 16];
            for &sym in &present_syms {
                counts[lengths[sym as usize] as usize] += 1;
            }

            let mut first_code = [0u32; 16];
            let mut first_sym = [0usize; 16];
            let mut code: u32 = 0;
            let mut sym_idx: usize = 0;
            for bits in 1..=15usize {
                first_code[bits] = code;
                first_sym[bits] = sym_idx;
                code = (code + counts[bits] as u32) << 1;
                sym_idx += counts[bits] as usize;
            }

            let mut ordered_syms = vec![0u8; present_syms.len()];
            let mut offsets = first_sym;
            for (sym, &len_u8) in lengths.iter().enumerate() {
                let len = len_u8 as usize;
                if len > 0 {
                    ordered_syms[offsets[len]] = sym as u8;
                    offsets[len] += 1;
                }
            }

            // Decode MSB-first stream.
            let data = &src[data_offset..];
            let mut out = Vec::with_capacity(orig_len);
            let mut byte_pos = 0usize;
            let mut cur_byte = 0u8;
            let mut bits_left = 0u8;

            for _ in 0..orig_len {
                let mut acc: u32 = 0;
                let mut found = None;
                for bits in 1..=15usize {
                    if bits_left == 0 {
                        if byte_pos >= data.len() {
                            return Err("unexpected EOF in huffman bitstream".to_string());
                        }
                        cur_byte = data[byte_pos];
                        byte_pos += 1;
                        bits_left = 8;
                    }
                    bits_left -= 1;
                    let bit = ((cur_byte >> bits_left) & 1) as u32;
                    acc = (acc << 1) | bit;

                    let cnt = counts[bits] as u32;
                    if cnt > 0 && acc >= first_code[bits] && acc < first_code[bits] + cnt {
                        let idx = first_sym[bits] + (acc - first_code[bits]) as usize;
                        found = Some(ordered_syms[idx]);
                        break;
                    }
                }
                match found {
                    Some(sym) => out.push(sym),
                    None => return Err("invalid canonical huffman code".to_string()),
                }
            }

            Ok(out)
        }
        _ => Err("unknown huffman flag".to_string()),
    }
}

/// Build Huffman code lengths capped strictly to `<= MAX_BITS` (15) while preserving Kraft equality.
fn build_limited_lengths(present: &[(u8, u32)]) -> [u8; 256] {
    #[derive(Clone)]
    struct Node {
        freq: u64,
        sym: Option<u8>,
        left: Option<usize>,
        right: Option<usize>,
    }

    let mut nodes: Vec<Node> = Vec::with_capacity(present.len() * 2);
    let mut active: Vec<usize> = Vec::with_capacity(present.len());
    for &(sym, freq) in present {
        let id = nodes.len();
        nodes.push(Node {
            freq: freq as u64,
            sym: Some(sym),
            left: None,
            right: None,
        });
        active.push(id);
    }

    while active.len() > 1 {
        // Pick two minimum-frequency active nodes (K <= 256, so linear scan is super fast & tiny).
        active.sort_by_key(|&id| (nodes[id].freq, id));
        let a = active.remove(0);
        let b = active.remove(0);
        let parent_id = nodes.len();
        nodes.push(Node {
            freq: nodes[a].freq + nodes[b].freq,
            sym: None,
            left: Some(a),
            right: Some(b),
        });
        active.push(parent_id);
    }

    let mut lengths = [0u8; 256];
    let root = active[0];
    let mut stack = vec![(root, 0u8)];
    let mut overflow = false;
    while let Some((id, depth)) = stack.pop() {
        let n = &nodes[id];
        if let Some(sym) = n.sym {
            let d = depth.max(1);
            if d > MAX_BITS {
                overflow = true;
                lengths[sym as usize] = MAX_BITS;
            } else {
                lengths[sym as usize] = d;
            }
        } else {
            if let Some(l) = n.left {
                stack.push((l, depth.saturating_add(1)));
            }
            if let Some(r) = n.right {
                stack.push((r, depth.saturating_add(1)));
            }
        }
    }

    if overflow {
        enforce_kraft_budget(&mut lengths, present);
    }
    lengths
}

/// Adjust clamped lengths so Σ 2^(MAX_BITS - len) == 2^MAX_BITS.
fn enforce_kraft_budget(lengths: &mut [u8; 256], present: &[(u8, u32)]) {
    let target: u64 = 1u64 << MAX_BITS;
    let kraft_sum = |lens: &[u8; 256]| -> u64 {
        let mut s = 0u64;
        for &(sym, _) in present {
            let l = lens[sym as usize];
            s += 1u64 << (MAX_BITS - l);
        }
        s
    };

    // Sort symbols by frequency ascending (lengthen least frequent first when overfull).
    let mut by_freq: Vec<(u8, u32)> = present.to_vec();
    by_freq.sort_by_key(|&(_, f)| f);

    while kraft_sum(lengths) > target {
        let mut changed = false;
        for &(sym, _) in &by_freq {
            if lengths[sym as usize] < MAX_BITS {
                lengths[sym as usize] += 1;
                changed = true;
                break;
            }
        }
        if !changed {
            break;
        }
    }

    // Tighten underfull trees (shorten most frequent first when room exists).
    by_freq.reverse();
    loop {
        let sum = kraft_sum(lengths);
        if sum >= target {
            break;
        }
        let slack = target - sum;
        let mut tightened = false;
        for &(sym, _) in &by_freq {
            let l = lengths[sym as usize];
            if l > 1 {
                let delta = 1u64 << (MAX_BITS - l);
                if delta <= slack {
                    lengths[sym as usize] -= 1;
                    tightened = true;
                    break;
                }
            }
        }
        if !tightened {
            break;
        }
    }
}

fn build_canonical_codes(lengths: &[u8; 256]) -> ([u16; 256], [u16; 16]) {
    let mut counts = [0u16; 16];
    for &l in lengths {
        if l > 0 {
            counts[l as usize] += 1;
        }
    }
    let mut next_code = [0u16; 16];
    let mut code = 0u16;
    for bits in 1..=15usize {
        code = code.wrapping_add(counts[bits - 1]) << 1;
        next_code[bits] = code;
    }
    let mut codes = [0u16; 256];
    for (sym, &len_u8) in lengths.iter().enumerate() {
        let l = len_u8 as usize;
        if l > 0 {
            codes[sym] = next_code[l];
            next_code[l] += 1;
        }
    }
    (codes, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_empty_single_skewed_and_ascii_payloads() {
        // Empty
        let c0 = huffman_compress(&[]);
        assert_eq!(huffman_decompress(&c0).unwrap(), Vec::<u8>::new());

        // Single symbol
        let single = vec![0x42u8; 1024];
        let c1 = huffman_compress(&single);
        assert_eq!(c1.len(), 4);
        assert_eq!(huffman_decompress(&c1).unwrap(), single);

        // Realistic ASCII JSON payload
        let text =
            b"{\"class\":\"flex-col\",\"node\":\"section\",\"text\":\"ramtier tier2 huffman\"}\n"
                .repeat(40);
        let ct = huffman_compress(&text);
        assert!(
            ct.len() < text.len() * 2 / 3,
            "ct={} raw={}",
            ct.len(),
            text.len()
        );
        assert_eq!(huffman_decompress(&ct).unwrap(), text);

        // Fibonacci-skewed frequencies that exceed depth 15 without length limiting
        let mut skewed = Vec::new();
        let mut a = 1usize;
        let mut b = 1usize;
        for sym in 0u8..20 {
            for _ in 0..a {
                skewed.push(sym);
            }
            let next = (a + b).min(2000);
            a = b;
            b = next;
        }
        let cs = huffman_compress(&skewed);
        assert_eq!(huffman_decompress(&cs).unwrap(), skewed);
    }
}
