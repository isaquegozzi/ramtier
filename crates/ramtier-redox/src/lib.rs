#![no_std]
#![forbid(unsafe_code)]

//! Redox OS `memcomp:` scheme prototype backed by `ramtier-core`.
//!
//! Exposes `open`/`read`/`write`/`close` semantics over virtual paths (`page/<id>`, `ctl`, `stats`)
//! with automatic Tier-3 compressed writeback to a pluggable `BackingPager`.

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use ramtier_core::page_store::{STORE_PAGE_SIZE, StoredPage, TieredPageStore, decode_stored_page};

/// Backing store trait for Tier-3 evicted pages (writes compressed entries without decompressing!).
pub trait BackingPager {
    fn write_compressed(&mut self, page_id: u64, page: StoredPage) -> Result<(), String>;
    fn read_compressed(&self, page_id: u64) -> Option<&StoredPage>;
    fn remove_compressed(&mut self, page_id: u64);
    fn len(&self) -> usize;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// In-memory mock backing store for deterministic unit testing and simulation.
#[derive(Debug, Default)]
pub struct MemoryBackingPager {
    disk: BTreeMap<u64, StoredPage>,
    pub writebacks: usize,
    pub readbacks: usize,
}

impl BackingPager for MemoryBackingPager {
    fn write_compressed(&mut self, page_id: u64, page: StoredPage) -> Result<(), String> {
        self.writebacks += 1;
        self.disk.insert(page_id, page);
        Ok(())
    }

    fn read_compressed(&self, page_id: u64) -> Option<&StoredPage> {
        self.disk.get(&page_id)
    }

    fn remove_compressed(&mut self, page_id: u64) {
        self.disk.remove(&page_id);
    }

    fn len(&self) -> usize {
        self.disk.len()
    }
}

#[derive(Debug, Clone)]
enum HandleKind {
    Page(u64),
    Control,
    Stats { payload: Vec<u8>, offset: usize },
}

/// Redox-style `memcomp:` scheme handler.
pub struct MemCompScheme<B: BackingPager> {
    store: TieredPageStore,
    backing: B,
    handles: BTreeMap<usize, HandleKind>,
    next_fd: usize,
    max_ram_budget_bytes: Option<usize>,
}

impl<B: BackingPager> MemCompScheme<B> {
    pub fn new(backing: B, max_ram_budget_bytes: Option<usize>) -> Self {
        Self {
            store: TieredPageStore::new(true),
            backing,
            handles: BTreeMap::new(),
            next_fd: 1,
            max_ram_budget_bytes,
        }
    }

    pub fn backing(&self) -> &B {
        &self.backing
    }

    pub fn store(&self) -> &TieredPageStore {
        &self.store
    }

    pub fn open(&mut self, path: &str) -> Result<usize, String> {
        let trimmed = path.trim_start_matches('/');
        let kind = if trimmed == "ctl" {
            HandleKind::Control
        } else if trimmed == "stats" {
            let s = &self.store.stats;
            let text = format!(
                "pages={}\nraw_bytes={}\nstored_bytes={}\nratio={:.2}\ndense_pages={}\nbypass_prefilter={}\nevicted={}\nbacking_pages={}\n",
                s.pages_total,
                s.raw_bytes,
                s.stored_bytes,
                s.effective_ratio(),
                s.dense_recompressed_pages,
                s.bypass_prefilter_pages,
                s.evicted_pages,
                self.backing.len()
            );
            HandleKind::Stats {
                payload: text.into_bytes(),
                offset: 0,
            }
        } else if let Some(id_str) = trimmed.strip_prefix("page/") {
            let id = id_str
                .parse::<u64>()
                .map_err(|_| format!("invalid page id '{id_str}'"))?;
            HandleKind::Page(id)
        } else {
            return Err(format!("unknown memcomp: path '{path}'"));
        };

        let fd = self.next_fd;
        self.next_fd += 1;
        self.handles.insert(fd, kind);
        Ok(fd)
    }

    pub fn write(&mut self, fd: usize, buf: &[u8]) -> Result<usize, String> {
        let kind = self
            .handles
            .get(&fd)
            .cloned()
            .ok_or_else(|| format!("bad fd {fd}"))?;

        match kind {
            HandleKind::Page(page_id) => {
                if buf.len() != STORE_PAGE_SIZE {
                    return Err(format!(
                        "page writes must be exactly {STORE_PAGE_SIZE} bytes"
                    ));
                }
                self.backing.remove_compressed(page_id);
                self.store.store_page(page_id, buf);
                if let Some(budget) = self.max_ram_budget_bytes {
                    self.spill_to_budget(budget)?;
                }
                Ok(buf.len())
            }
            HandleKind::Control => {
                let cmd = core::str::from_utf8(buf)
                    .map_err(|_| "ctl command must be UTF-8".to_string())?
                    .trim();
                self.handle_ctl(cmd)?;
                Ok(buf.len())
            }
            HandleKind::Stats { .. } => Err("memcomp:stats is read-only".to_string()),
        }
    }

    pub fn read(&mut self, fd: usize, out: &mut [u8]) -> Result<usize, String> {
        let kind = self
            .handles
            .get(&fd)
            .cloned()
            .ok_or_else(|| format!("bad fd {fd}"))?;

        match kind {
            HandleKind::Page(page_id) => {
                if out.len() < STORE_PAGE_SIZE {
                    return Err(format!("read buffer must be >= {STORE_PAGE_SIZE} bytes"));
                }
                let page_out = &mut out[..STORE_PAGE_SIZE];
                if self.store.load_page(page_id, page_out).is_ok() {
                    return Ok(STORE_PAGE_SIZE);
                }
                // Transparent Tier-3 readback from compressed backing pager!
                if let Some(evicted_slot) = self.backing.read_compressed(page_id).cloned() {
                    decode_stored_page(&evicted_slot, page_out)?;
                    // Promote back into RAM store on fault.
                    self.backing.remove_compressed(page_id);
                    self.store.store_page(page_id, page_out);
                    if let Some(budget) = self.max_ram_budget_bytes {
                        self.spill_to_budget(budget)?;
                    }
                    return Ok(STORE_PAGE_SIZE);
                }
                Err(format!("page {page_id} not found in RAM or backing store"))
            }
            HandleKind::Stats {
                mut payload,
                mut offset,
            } => {
                if offset >= payload.len() {
                    return Ok(0);
                }
                let n = out.len().min(payload.len() - offset);
                out[..n].copy_from_slice(&payload[offset..offset + n]);
                offset += n;
                if let Some(HandleKind::Stats {
                    payload: p,
                    offset: o,
                }) = self.handles.get_mut(&fd)
                {
                    *p = core::mem::take(&mut payload);
                    *o = offset;
                }
                Ok(n)
            }
            HandleKind::Control => Err("memcomp:ctl is write-only".to_string()),
        }
    }

    pub fn close(&mut self, fd: usize) -> Result<(), String> {
        self.handles
            .remove(&fd)
            .map(|_| ())
            .ok_or_else(|| format!("bad fd {fd}"))
    }

    fn handle_ctl(&mut self, cmd: &str) -> Result<(), String> {
        let mut parts = cmd.split_whitespace();
        match parts.next() {
            Some("recompress") => {
                let age = parts
                    .next()
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(0);
                let _ = self.store.recompress_cold_pages(age);
                Ok(())
            }
            Some("evict") => {
                let budget = parts
                    .next()
                    .and_then(|v| v.parse::<usize>().ok())
                    .ok_or("usage: evict <max_stored_bytes>")?;
                self.spill_to_budget(budget)
            }
            _ => Err(format!("unknown ctl command '{cmd}'")),
        }
    }

    fn spill_to_budget(&mut self, budget: usize) -> Result<(), String> {
        for (pid, slot) in self.store.evict_to_budget(budget) {
            self.backing.write_compressed(pid, slot)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheme_handles_4tier_lifecycle_and_transparent_backing_fault() {
        // Strict 4096-byte RAM budget: compressed text (~80 B) + incompressible 4096 B exceeds 4096 B
        // so incompressible page 20 must automatically spill to BackingPager!
        let mut scheme = MemCompScheme::new(MemoryBackingPager::default(), Some(4096));

        let mut text = [0u8; STORE_PAGE_SIZE];
        let pat = b"{\"os\":\"redox\",\"scheme\":\"memcomp:\",\"tier\":\"compressed\"}\n";
        for (i, b) in text.iter_mut().enumerate() {
            *b = pat[i % pat.len()];
        }

        let mut rand_page = [0u8; STORE_PAGE_SIZE];
        let mut x = 0xCAFE_BABE_1234_5678u64;
        for chunk in rand_page.as_chunks_mut::<8>().0 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            chunk.copy_from_slice(&x.to_le_bytes());
        }

        let fd1 = scheme.open("page/10").unwrap();
        let fd2 = scheme.open("page/20").unwrap();
        let fd_ctl = scheme.open("ctl").unwrap();

        scheme.write(fd1, &text).unwrap();
        scheme.write(fd2, &rand_page).unwrap();

        // Incompressible page 20 was automatically spilled to backing pager to respect 4 KiB RAM budget!
        assert_eq!(scheme.backing().len(), 1);
        assert!(scheme.store().stats.stored_bytes <= 4096);

        // Trigger Tier-2 idle recompression via memcomp:ctl
        scheme.write(fd_ctl, b"recompress 0").unwrap();

        // Reading both pages succeeds bit-exact (page 20 transparently faults back from backing store!)
        let mut out = [0u8; STORE_PAGE_SIZE];
        assert_eq!(scheme.read(fd1, &mut out).unwrap(), STORE_PAGE_SIZE);
        assert_eq!(out, text);
        assert_eq!(scheme.read(fd2, &mut out).unwrap(), STORE_PAGE_SIZE);
        assert_eq!(out, rand_page);

        // Verify memcomp:stats readable
        let fd_stats = scheme.open("stats").unwrap();
        let mut sbuf = [0u8; 512];
        let n = scheme.read(fd_stats, &mut sbuf).unwrap();
        let stext = core::str::from_utf8(&sbuf[..n]).unwrap();
        assert!(stext.contains("stored_bytes="));
        assert!(stext.contains("evicted="));

        scheme.close(fd1).unwrap();
        scheme.close(fd2).unwrap();
        scheme.close(fd_ctl).unwrap();
        scheme.close(fd_stats).unwrap();
    }
}
