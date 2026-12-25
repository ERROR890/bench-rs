// SPDX-License-Identifier: GPL-3.0-only
//! Scans executable sections of the title's image for native handlers by their
//! 64-bit NativeDB hash.
//!
//! Method from ScriptHookVI (`github.com/nanoeray/ScriptHookVI`, `src/scan.h`,
//! commit `83607c3f`, MIT). Every script native handler in title build 1.0.2.1
//! begins on a 16-byte boundary with a short prologue, tests `[rcx+0x10] < 0`,
//! and jumps to a stub that loads its 64-bit hash with `movabs r64, imm64`,
//! stores it, and jumps back into the body.

use std::mem::size_of;

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery,
};

const IMAGE_SCN_MEM_EXECUTE: u32 = 0x2000_0000;

/// Length of one position-independent prologue instruction at `p`, or 0 if not
/// a known prologue instruction.
fn prologue_insn(p: &[u8]) -> usize {
    if p.is_empty() {
        return 0;
    }
    if (0x50..=0x57).contains(&p[0]) {
        return 1; // push r64
    }
    if p.len() >= 2 && p[0] == 0x41 && (0x50..=0x57).contains(&p[1]) {
        return 2; // push r8..r15
    }
    if p.len() >= 4 && p[0] == 0x48 && p[1] == 0x83 && p[2] == 0xEC {
        return 4; // sub rsp, imm8
    }
    if p.len() >= 7 && p[0] == 0x48 && p[1] == 0x81 && p[2] == 0xEC {
        return 7; // sub rsp, imm32
    }
    if p.len() >= 5
        && p[0] == 0xC5
        && (p[1] == 0xF8 || p[1] == 0x78)
        && p[2] == 0x29
        && (p[3] & 7) == 4
        && p[4] == 0x24
    {
        // vmovaps [rsp+d], xmm
        return match p[3] >> 6 {
            0 => 5,
            1 if p.len() >= 6 => 6,
            2 if p.len() >= 9 => 9,
            _ => 0,
        };
    }
    if p.len() >= 5 && p[0] == 0x48 && p[1] == 0x8D && p[2] == 0x6C && p[3] == 0x24 {
        return 5; // lea rbp, [rsp+d8]
    }
    if p.len() >= 8 && p[0] == 0x48 && p[1] == 0x8D && p[2] == 0xAC && p[3] == 0x24 {
        return 8; // lea rbp, [rsp+d32]
    }
    0
}

fn prologue_reaches(section: &[u8], start: usize, cmp: usize) -> bool {
    let mut p = start;
    while p < cmp {
        let n = prologue_insn(&section[p..cmp]);
        if n == 0 {
            return false;
        }
        p += n;
    }
    p == cmp
}

/// Scans `section` (which starts at `section_rva` in the image) for native
/// handlers whose 64-bit hash is in `want`. Returns `(hash, handler_rva)`.
pub fn scan_section(section: &[u8], section_rva: usize, want: &[u64]) -> Vec<(u64, usize)> {
    let mut out = Vec::new();
    if section.len() < 256 || want.is_empty() {
        return out;
    }
    let end = section.len() - 32;
    for p in 64..end {
        if (section[p] != 0x48 && section[p] != 0x49) || (section[p + 1] & 0xF8) != 0xB8 {
            continue; // movabs r64, imm64
        }
        let hash = u64::from_le_bytes(section[p + 2..p + 10].try_into().unwrap());
        if !want.contains(&hash) {
            continue;
        }
        let q = p + 10;
        if (section[q] & 0xF8) != 0x48 || section[q + 1] != 0x89 || section[q + 2] >= 0x40 {
            continue; // mov [reg], reg
        }
        let tgt: isize = if section[q + 3] == 0xE9 {
            let rel = i32::from_le_bytes(section[q + 4..q + 8].try_into().unwrap());
            (q + 8) as isize + rel as isize
        } else if section[q + 3] == 0xEB {
            let rel = section[q + 4] as i8;
            (q + 5) as isize + rel as isize
        } else {
            continue;
        };
        if tgt < 64 || tgt as usize >= p || p - (tgt as usize) > 0x40000 {
            continue;
        }
        let tgt = tgt as usize;
        // Instruction right before body is the `js` leading to this stub.
        let (js, js_dest): (usize, isize) = if section[tgt - 2] == 0x78 {
            let rel = section[tgt - 1] as i8;
            (tgt - 2, tgt as isize + rel as isize)
        } else if tgt >= 6 && section[tgt - 6] == 0x0F && section[tgt - 5] == 0x88 {
            let rel = i32::from_le_bytes(section[tgt - 4..tgt].try_into().unwrap());
            (tgt - 6, tgt as isize + rel as isize)
        } else {
            continue;
        };
        if js_dest < 0 || js_dest as usize > p || p - (js_dest as usize) > 8 {
            continue;
        }
        // `cmp dword ptr [rcx+10h], 0` shortly before `js`.
        let cmp_lo = js.saturating_sub(12);
        let cmp = (cmp_lo..=js.saturating_sub(4)).rev().find(|&c| {
            section[c] == 0x83
                && section[c + 1] == 0x79
                && section[c + 2] == 0x10
                && section[c + 3] == 0x00
        });
        let Some(cmp) = cmp else { continue };
        // Function start: 16-byte aligned in image RVA, at most 6 lines above `cmp`.
        let mut start = None;
        let mut soft = None;
        let mut a = (cmp + section_rva) & !15usize;
        if a < section_rva {
            continue;
        }
        a -= section_rva;
        for _ in 0..6 {
            if a < 16 {
                break;
            }
            if prologue_reaches(section, a, cmp) {
                start = Some(a);
            }
            if section[a - 1] == 0xCC && a != cmp {
                if start.is_none() {
                    soft = Some(a);
                }
                break;
            }
            a = match a.checked_sub(16) {
                Some(prev) => prev,
                None => break,
            };
        }
        if let Some(s) = start.or(soft) {
            out.push((hash, section_rva + s));
        }
    }
    out
}

fn readable_range(base: usize, len: usize) -> bool {
    let end = match base.checked_add(len) {
        Some(e) => e,
        None => return false,
    };
    let mut cur = base;
    while cur < end {
        let mut mi: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: queries one committed range.
        let got = unsafe {
            VirtualQuery(cur as *const _, &mut mi, size_of::<MEMORY_BASIC_INFORMATION>())
        };
        if got == 0
            || mi.State != MEM_COMMIT
            || (mi.Protect & (PAGE_GUARD | PAGE_NOACCESS)) != 0
            || mi.RegionSize == 0
        {
            return false;
        }
        cur = (mi.BaseAddress as usize).saturating_add(mi.RegionSize);
    }
    true
}

/// Scans all readable executable PE sections of the image at `base` and
/// resolves each hash in `want`. A hash resolves to `Some(rva)` only when it
/// matches **uniquely** (exactly one handler in the image).
///
/// # Safety
/// `base` is the checked PE image of the title.
pub unsafe fn resolve_in_image(base: usize, want: &[u64]) -> Vec<Option<usize>> {
    let mut counts = vec![0usize; want.len()];
    let mut rvas = vec![0usize; want.len()];
    // SAFETY: `base` was verified by `check_image` to have a valid PE64 header.
    unsafe {
        let u16_at = |at: usize| (at as *const u16).read_unaligned();
        let u32_at = |at: usize| (at as *const u32).read_unaligned();
        let pe = base + u32_at(base + 0x3c) as usize;
        if u32_at(pe) != 0x4550 {
            return vec![None; want.len()];
        }
        let num_sections = u16_at(pe + 6) as usize;
        let opt_size = u16_at(pe + 20) as usize;
        let image_size = u32_at(pe + 0x50) as usize;
        let first_sec = pe + 24 + opt_size;
        for i in 0..num_sections {
            let sec = first_sec + i * 40;
            let vsize = u32_at(sec + 8) as usize;
            let vaddr = u32_at(sec + 12) as usize;
            let chars = u32_at(sec + 36);
            if (chars & IMAGE_SCN_MEM_EXECUTE) == 0 || vsize == 0 {
                continue;
            }
            if vaddr.saturating_add(vsize) > image_size {
                continue;
            }
            let addr = base + vaddr;
            if !readable_range(addr, vsize) {
                continue;
            }
            let bytes = std::slice::from_raw_parts(addr as *const u8, vsize);
            for (hash, rva) in scan_section(bytes, vaddr, want) {
                if let Some(idx) = want.iter().position(|h| *h == hash) {
                    counts[idx] += 1;
                    rvas[idx] = rva;
                }
            }
        }
    }
    counts.into_iter().zip(rvas).map(|(c, r)| (c == 1).then_some(r)).collect()
}

/// Builds a valid executable x86-64 stub matching the Series native handler
/// pattern:
/// `push rbx; cmp dword ptr [rcx+10h], 0; js stub; pop rbx; movabs rax, to; jmp rax;`
/// `stub: movabs rax, hash; mov [rcx], rax; jmp body`
/// Used by unit tests and the stand-in game (`dummy`).
pub fn make_test_handler(hash: u64, target: usize) -> Vec<u8> {
    let mut code = Vec::with_capacity(48);
    code.push(0x53); // 0: push rbx
    code.extend([0x83, 0x79, 0x10, 0x00]); // 1..5: cmp dword ptr [rcx+10h], 0
    code.extend([0x78, 0x0D]); // 5..7: js +13 -> offset 20 (stub)
    // 7: body:
    code.push(0x5B); // 7: pop rbx
    code.extend([0x48, 0xB8]); // 8..10: movabs rax, target
    code.extend(target.to_le_bytes()); // 10..18
    code.extend([0xFF, 0xE0]); // 18..20: jmp rax
    // 20: stub:
    code.extend([0x48, 0xB8]); // 20..22: movabs rax, hash
    code.extend(hash.to_le_bytes()); // 22..30
    code.extend([0x48, 0x89, 0x01]); // 30..33: mov [rcx], rax
    code.extend([0xEB, (-28i8) as u8]); // 33..35: jmp body (35 - 28 = 7)
    code
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanner_finds_handlers_and_rejects_duplicates() {
        let mut sec = vec![0xCCu8; 512];
        let h1 = 0x11DC_91E6_D75B_42D3;
        let h2 = 0x03D8_4ECC_9F9C_8B14;
        let h3 = 0xDEAD_BEEF_CAFE_BABE;
        let s1 = make_test_handler(h1, 0x1234_5678);
        let s2 = make_test_handler(h2, 0x8765_4321);
        sec[0x80..0x80 + s1.len()].copy_from_slice(&s1);
        sec[0x100..0x100 + s2.len()].copy_from_slice(&s2);
        let found = scan_section(&sec, 0x1000, &[h1, h2, h3]);
        assert_eq!(found, [(h1, 0x1080), (h2, 0x1100)]);

        // A second copy of h1 produces two hits so resolve_in_image rejects it.
        sec[0x180..0x180 + s1.len()].copy_from_slice(&s1);
        let found = scan_section(&sec, 0x1000, &[h1]);
        assert_eq!(found.len(), 2);
    }
}
