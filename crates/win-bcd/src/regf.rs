//! Spec-compliant pure-Rust Windows Registry (`regf`) hive reader & writer.
//!
//! Supports creating fresh hives (for `bcdboot` BCD generation) and reading/mutating/writing
//! existing Windows Registry hives (for `bcdedit`, `dism /Apply-Unattend` `SanPolicy`,
//! and `boot.wim` `LabConfig` bypasses) with zero C dependencies.

use lufus_core::{LufusError, Result};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

const BASE_BLOCK_SIZE: usize = 4096;
const HBIN_PAGE_SIZE: usize = 4096;
const INVALID_OFFSET: u32 = 0xffff_ffff;

// Windows Registry value type constants
pub const REG_NONE: u32 = 0;
pub const REG_SZ: u32 = 1;
pub const REG_EXPAND_SZ: u32 = 2;
pub const REG_BINARY: u32 = 3;
pub const REG_DWORD: u32 = 4;
pub const REG_MULTI_SZ: u32 = 7;
pub const REG_QWORD: u32 = 11;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegValue {
    pub value_type: u32,
    pub data: Vec<u8>,
}

impl RegValue {
    pub fn dword(v: u32) -> Self {
        Self {
            value_type: REG_DWORD,
            data: v.to_le_bytes().to_vec(),
        }
    }

    pub fn qword(v: u64) -> Self {
        Self {
            value_type: REG_QWORD,
            data: v.to_le_bytes().to_vec(),
        }
    }

    pub fn sz(s: &str) -> Self {
        let mut data = Vec::with_capacity((s.len() + 1) * 2);
        for u in s.encode_utf16() {
            data.extend_from_slice(&u.to_le_bytes());
        }
        data.extend_from_slice(&0u16.to_le_bytes());
        Self {
            value_type: REG_SZ,
            data,
        }
    }

    pub fn multi_sz(items: &[&str]) -> Self {
        let mut data = Vec::new();
        for s in items {
            for u in s.encode_utf16() {
                data.extend_from_slice(&u.to_le_bytes());
            }
            data.extend_from_slice(&0u16.to_le_bytes());
        }
        data.extend_from_slice(&0u16.to_le_bytes());
        Self {
            value_type: REG_MULTI_SZ,
            data,
        }
    }

    pub fn binary(bytes: Vec<u8>) -> Self {
        Self {
            value_type: REG_BINARY,
            data: bytes,
        }
    }

    pub fn as_dword(&self) -> Option<u32> {
        if self.data.len() >= 4 {
            Some(u32::from_le_bytes(self.data[0..4].try_into().unwrap()))
        } else {
            None
        }
    }

    pub fn as_sz(&self) -> Option<String> {
        let units: Vec<u16> = self
            .data
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let trimmed = match units.iter().position(|&u| u == 0) {
            Some(pos) => &units[..pos],
            None => &units[..],
        };
        Some(String::from_utf16_lossy(trimmed))
    }

    pub fn as_multi_sz(&self) -> Vec<String> {
        let units: Vec<u16> = self
            .data
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        units
            .split(|&u| u == 0)
            .filter(|s| !s.is_empty())
            .map(String::from_utf16_lossy)
            .collect()
    }
}

#[derive(Debug, Clone, Default)]
pub struct RegKey {
    pub name: String,
    pub values: BTreeMap<String, RegValue>,
    pub subkeys: BTreeMap<String, RegKey>,
}

impl RegKey {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            values: BTreeMap::new(),
            subkeys: BTreeMap::new(),
        }
    }

    /// Navigate or create a backslash-delimited subkey path (case-insensitive match on existing keys).
    pub fn ensure_path(&mut self, path: &str) -> &mut RegKey {
        let mut cur = self;
        for part in path.split(['\\', '/']).filter(|s| !s.is_empty()) {
            let existing_key = cur
                .subkeys
                .keys()
                .find(|k| k.eq_ignore_ascii_case(part))
                .cloned();
            let key_name = existing_key.unwrap_or_else(|| part.to_string());
            cur = cur
                .subkeys
                .entry(key_name.clone())
                .or_insert_with(|| RegKey::new(key_name));
        }
        cur
    }

    /// Navigate to an existing backslash-delimited subkey path (case-insensitive).
    pub fn get_path(&self, path: &str) -> Option<&RegKey> {
        let mut cur = self;
        for part in path.split(['\\', '/']).filter(|s| !s.is_empty()) {
            let next = cur
                .subkeys
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(part))
                .map(|(_, v)| v)?;
            cur = next;
        }
        Some(cur)
    }

    /// Mutable navigation to an existing backslash-delimited subkey path (case-insensitive).
    pub fn get_path_mut(&mut self, path: &str) -> Option<&mut RegKey> {
        let mut cur = self;
        for part in path.split(['\\', '/']).filter(|s| !s.is_empty()) {
            let key = cur
                .subkeys
                .keys()
                .find(|k| k.eq_ignore_ascii_case(part))
                .cloned()?;
            cur = cur.subkeys.get_mut(&key)?;
        }
        Some(cur)
    }

    pub fn set_value(&mut self, name: impl Into<String>, value: RegValue) {
        let name_s = name.into();
        if let Some(existing) = self
            .values
            .keys()
            .find(|k| k.eq_ignore_ascii_case(&name_s))
            .cloned()
        {
            self.values.insert(existing, value);
        } else {
            self.values.insert(name_s, value);
        }
    }

    pub fn get_value(&self, name: &str) -> Option<&RegValue> {
        self.values
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    pub fn remove_value(&mut self, name: &str) -> Option<RegValue> {
        let key = self
            .values
            .keys()
            .find(|k| k.eq_ignore_ascii_case(name))
            .cloned()?;
        self.values.remove(&key)
    }
}

/// In-memory Windows Registry (`regf`) hive.
#[derive(Debug, Clone)]
pub struct RegHive {
    pub root: RegKey,
    pub sequence: u32,
}

impl RegHive {
    pub fn new(root_name: impl Into<String>) -> Self {
        Self {
            root: RegKey::new(root_name),
            sequence: 1,
        }
    }

    pub fn open(path: &Path) -> Result<Self> {
        let bytes = fs::read(path)?;
        Self::from_bytes(&bytes)
    }

    pub fn save(&mut self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        self.sequence = self.sequence.wrapping_add(1);
        let bytes = self.to_bytes();
        fs::write(path, bytes)?;
        Ok(())
    }

    /// Parse a Windows `regf` hive binary into an in-memory `RegHive`.
    pub fn from_bytes(data: &[u8]) -> Result<Self> {
        if data.len() < BASE_BLOCK_SIZE + 32 || &data[0..4] != b"regf" {
            return Err(LufusError::InvalidArgument(
                "not a valid Windows Registry (regf) hive".into(),
            ));
        }
        let seq1 = read_u32(data, 4);
        let root_off = read_u32(data, 36);
        let hbins = &data[BASE_BLOCK_SIZE..];
        let root = parse_nk(hbins, root_off)?;
        Ok(Self {
            root,
            sequence: seq1,
        })
    }

    /// Serialize this `RegHive` to a valid Windows `regf` binary with `hbin` pages and XOR-32 checksum.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut alloc = HbinBuilder::new();
        let root_offset = alloc.write_key(&self.root, INVALID_OFFSET, true);
        let hbin_data = alloc.finish();

        let mut base = vec![0u8; BASE_BLOCK_SIZE];
        base[0..4].copy_from_slice(b"regf");
        base[4..8].copy_from_slice(&self.sequence.to_le_bytes()); // Primary sequence
        base[8..12].copy_from_slice(&self.sequence.to_le_bytes()); // Secondary sequence
        base[12..20].copy_from_slice(&0x01db_0000_0000_0000u64.to_le_bytes()); // FILETIME
        base[20..24].copy_from_slice(&1u32.to_le_bytes()); // Major version 1
        base[24..28].copy_from_slice(&5u32.to_le_bytes()); // Minor version 5 (WinXP+ / Win10/11)
        base[28..32].copy_from_slice(&0u32.to_le_bytes()); // File type: primary
        base[32..36].copy_from_slice(&1u32.to_le_bytes()); // File format: direct memory load
        base[36..40].copy_from_slice(&root_offset.to_le_bytes()); // Root cell offset
        base[40..44].copy_from_slice(&(hbin_data.len() as u32).to_le_bytes()); // Hive bins data size
        base[44..48].copy_from_slice(&1u32.to_le_bytes()); // Clustering factor

        // Compute XOR-32 checksum over first 508 bytes (127 u32s)
        let mut xor_sum: u32 = 0;
        for chunk in base[0..508].chunks_exact(4) {
            xor_sum ^= u32::from_le_bytes(chunk.try_into().unwrap());
        }
        if xor_sum == 0 {
            xor_sum = 1;
        } else if xor_sum == u32::MAX {
            xor_sum = u32::MAX - 1;
        }
        base[508..512].copy_from_slice(&xor_sum.to_le_bytes());

        let mut out = Vec::with_capacity(BASE_BLOCK_SIZE + hbin_data.len());
        out.extend_from_slice(&base);
        out.extend_from_slice(&hbin_data);
        out
    }
}

fn read_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

fn read_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

fn cell_slice(hbins: &[u8], offset: u32) -> Result<&[u8]> {
    let off = offset as usize;
    if off + 4 > hbins.len() {
        return Err(LufusError::InvalidArgument(format!(
            "regf cell offset 0x{offset:x} out of bounds"
        )));
    }
    let raw_size = i32::from_le_bytes(hbins[off..off + 4].try_into().unwrap());
    let size = raw_size.unsigned_abs() as usize;
    if size < 4 || off + size > hbins.len() {
        return Err(LufusError::InvalidArgument(format!(
            "regf cell at 0x{offset:x} has invalid size {raw_size}"
        )));
    }
    Ok(&hbins[off + 4..off + size])
}

fn parse_nk(hbins: &[u8], offset: u32) -> Result<RegKey> {
    let cell = cell_slice(hbins, offset)?;
    if cell.len() < 76 || &cell[0..2] != b"nk" {
        return Err(LufusError::InvalidArgument(format!(
            "expected 'nk' key node at 0x{offset:x}"
        )));
    }
    let flags = read_u16(cell, 2);
    let num_subkeys = read_u32(cell, 20);
    let subkeys_off = read_u32(cell, 28);
    let num_values = read_u32(cell, 36);
    let values_off = read_u32(cell, 40);
    let name_len = read_u16(cell, 72) as usize;

    let name_bytes = cell.get(76..76 + name_len).unwrap_or(&[]);
    let name = if (flags & 0x0020) != 0 {
        // KEY_COMP_NAME (ASCII / Latin-1)
        name_bytes.iter().map(|&b| b as char).collect()
    } else {
        let units: Vec<u16> = name_bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    };

    let mut key = RegKey::new(name);

    // Parse values list
    if num_values > 0 && values_off != INVALID_OFFSET {
        let vlist = cell_slice(hbins, values_off)?;
        for i in 0..(num_values as usize) {
            if i * 4 + 4 > vlist.len() {
                break;
            }
            let vk_off = read_u32(vlist, i * 4);
            if let Ok((vname, val)) = parse_vk(hbins, vk_off) {
                key.values.insert(vname, val);
            }
        }
    }

    // Parse subkeys list (lh / lf / li / ri)
    if num_subkeys > 0 && subkeys_off != INVALID_OFFSET {
        let mut sub_offsets = Vec::new();
        collect_subkey_offsets(hbins, subkeys_off, &mut sub_offsets)?;
        for sk_off in sub_offsets {
            let sub = parse_nk(hbins, sk_off)?;
            key.subkeys.insert(sub.name.clone(), sub);
        }
    }

    Ok(key)
}

fn collect_subkey_offsets(hbins: &[u8], list_off: u32, out: &mut Vec<u32>) -> Result<()> {
    let cell = cell_slice(hbins, list_off)?;
    if cell.len() < 4 {
        return Ok(());
    }
    let sig = &cell[0..2];
    let count = read_u16(cell, 2) as usize;
    match sig {
        b"lh" | b"lf" => {
            for i in 0..count {
                let off = 4 + i * 8;
                if off + 4 <= cell.len() {
                    out.push(read_u32(cell, off));
                }
            }
        }
        b"li" => {
            for i in 0..count {
                let off = 4 + i * 4;
                if off + 4 <= cell.len() {
                    out.push(read_u32(cell, off));
                }
            }
        }
        b"ri" => {
            for i in 0..count {
                let off = 4 + i * 4;
                if off + 4 <= cell.len() {
                    let sub_list = read_u32(cell, off);
                    collect_subkey_offsets(hbins, sub_list, out)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

fn parse_vk(hbins: &[u8], offset: u32) -> Result<(String, RegValue)> {
    let cell = cell_slice(hbins, offset)?;
    if cell.len() < 20 || &cell[0..2] != b"vk" {
        return Err(LufusError::InvalidArgument(format!(
            "expected 'vk' value node at 0x{offset:x}"
        )));
    }
    let name_len = read_u16(cell, 2) as usize;
    let data_len_raw = read_u32(cell, 4);
    let data_off = read_u32(cell, 8);
    let value_type = read_u32(cell, 12);
    let flags = read_u16(cell, 16);

    let name_bytes = cell.get(20..20 + name_len).unwrap_or(&[]);
    let name = if name_len == 0 {
        String::new()
    } else if (flags & 0x0001) != 0 {
        name_bytes.iter().map(|&b| b as char).collect()
    } else {
        let units: Vec<u16> = name_bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        String::from_utf16_lossy(&units)
    };

    let inline = (data_len_raw & 0x8000_0000) != 0;
    let data_len = (data_len_raw & 0x7fff_ffff) as usize;
    let data = if data_len == 0 {
        Vec::new()
    } else if inline {
        data_off.to_le_bytes()[..data_len.min(4)].to_vec()
    } else {
        let raw_cell = cell_slice(hbins, data_off)?;
        raw_cell[..data_len.min(raw_cell.len())].to_vec()
    };

    Ok((name, RegValue { value_type, data }))
}

/// Computes the Windows `lh` hash leaf value for a subkey name.
fn lh_hash(name: &str) -> u32 {
    let mut h: u32 = 0;
    for ch in name.chars() {
        h = h
            .wrapping_mul(37)
            .wrapping_add(ch.to_ascii_uppercase() as u32);
    }
    h
}

/// Page-aware `hbin` allocator that guarantees no cell crosses an `hbin` boundary.
struct HbinBuilder {
    buf: Vec<u8>,
    cur_bin_start: usize,
    cur_bin_size: usize,
    cursor: usize,
}

impl HbinBuilder {
    fn new() -> Self {
        let mut b = Self {
            buf: Vec::new(),
            cur_bin_start: 0,
            cur_bin_size: 0,
            cursor: 0,
        };
        b.start_new_bin(HBIN_PAGE_SIZE);
        b
    }

    fn start_new_bin(&mut self, bin_size: usize) {
        // Fill remaining space in previous bin with a free-cell marker
        if self.cur_bin_size > 0 {
            let rem = (self.cur_bin_start + self.cur_bin_size) - self.cursor;
            if rem >= 4 {
                self.buf[self.cursor..self.cursor + 4]
                    .copy_from_slice(&(rem as i32).to_le_bytes());
            }
        }

        let start = self.buf.len();
        self.buf.resize(start + bin_size, 0);
        // Write 32-byte `hbin` header
        self.buf[start..start + 4].copy_from_slice(b"hbin");
        self.buf[start + 4..start + 8].copy_from_slice(&(start as u32).to_le_bytes());
        self.buf[start + 8..start + 12].copy_from_slice(&(bin_size as u32).to_le_bytes());

        self.cur_bin_start = start;
        self.cur_bin_size = bin_size;
        self.cursor = start + 32;
    }

    fn alloc_cell(&mut self, payload: &[u8]) -> u32 {
        let raw_len = (4 + payload.len()).div_ceil(8) * 8;
        let bin_end = self.cur_bin_start + self.cur_bin_size;
        if self.cursor + raw_len > bin_end {
            let needed_bin = (32 + raw_len).div_ceil(HBIN_PAGE_SIZE) * HBIN_PAGE_SIZE;
            self.start_new_bin(needed_bin);
        }
        let cell_off = self.cursor;
        let neg_size = -(raw_len as i32);
        self.buf[cell_off..cell_off + 4].copy_from_slice(&neg_size.to_le_bytes());
        self.buf[cell_off + 4..cell_off + 4 + payload.len()].copy_from_slice(payload);
        self.cursor += raw_len;
        cell_off as u32
    }

    fn write_key(&mut self, key: &RegKey, parent_off: u32, is_root: bool) -> u32 {
        // 1. Write values and value list
        let mut vk_offsets = Vec::with_capacity(key.values.len());
        let mut max_vname_len = 0u32;
        let mut max_vdata_len = 0u32;

        for (vname, val) in &key.values {
            let vk_off = self.write_vk(vname, val);
            vk_offsets.push(vk_off);
            max_vname_len = max_vname_len.max((vname.len() * 2) as u32);
            max_vdata_len = max_vdata_len.max(val.data.len() as u32);
        }

        let values_list_off = if vk_offsets.is_empty() {
            INVALID_OFFSET
        } else {
            let mut list = Vec::with_capacity(vk_offsets.len() * 4);
            for off in &vk_offsets {
                list.extend_from_slice(&off.to_le_bytes());
            }
            self.alloc_cell(&list)
        };

        // 2. Allocate `nk` cell first so we know its offset as `parent_off` for children
        let name_bytes = key.name.as_bytes();
        let mut nk = vec![0u8; 76 + name_bytes.len()];
        nk[0..2].copy_from_slice(b"nk");
        let flags: u16 = if is_root { 0x002c } else { 0x0020 }; // KEY_COMP_NAME (+ ROOT/NO_DELETE)
        nk[2..4].copy_from_slice(&flags.to_le_bytes());
        nk[4..12].copy_from_slice(&0x01db_0000_0000_0000u64.to_le_bytes());
        nk[16..20].copy_from_slice(&parent_off.to_le_bytes());
        nk[20..24].copy_from_slice(&(key.subkeys.len() as u32).to_le_bytes());
        nk[28..32].copy_from_slice(&INVALID_OFFSET.to_le_bytes()); // patched after writing subkeys
        nk[32..36].copy_from_slice(&INVALID_OFFSET.to_le_bytes()); // volatile subkeys
        nk[36..40].copy_from_slice(&(key.values.len() as u32).to_le_bytes());
        nk[40..44].copy_from_slice(&values_list_off.to_le_bytes());
        nk[44..48].copy_from_slice(&INVALID_OFFSET.to_le_bytes()); // security cell (optional offline)
        nk[48..52].copy_from_slice(&INVALID_OFFSET.to_le_bytes()); // class name
        let max_sub_len = key
            .subkeys
            .keys()
            .map(|k| (k.len() * 2) as u32)
            .max()
            .unwrap_or(0);
        nk[52..56].copy_from_slice(&max_sub_len.to_le_bytes());
        nk[60..64].copy_from_slice(&max_vname_len.to_le_bytes());
        nk[64..68].copy_from_slice(&max_vdata_len.to_le_bytes());
        nk[72..74].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        nk[76..76 + name_bytes.len()].copy_from_slice(name_bytes);

        let nk_off = self.alloc_cell(&nk);

        // 3. Write subkeys and `lh` hash leaf, then patch `nk[28..32]`
        if !key.subkeys.is_empty() {
            // Sort subkeys case-insensitively (Windows Registry invariant)
            let mut sorted: Vec<(&String, &RegKey)> = key.subkeys.iter().collect();
            sorted.sort_by(|(a, _), (b, _)| a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase()));

            let mut lh = Vec::with_capacity(4 + sorted.len() * 8);
            lh.extend_from_slice(b"lh");
            lh.extend_from_slice(&(sorted.len() as u16).to_le_bytes());
            for (sname, skey) in sorted {
                let child_off = self.write_key(skey, nk_off, false);
                lh.extend_from_slice(&child_off.to_le_bytes());
                lh.extend_from_slice(&lh_hash(sname).to_le_bytes());
            }
            let lh_off = self.alloc_cell(&lh);
            let patch_at = nk_off as usize + 4 + 28;
            self.buf[patch_at..patch_at + 4].copy_from_slice(&lh_off.to_le_bytes());
        }

        nk_off
    }

    fn write_vk(&mut self, name: &str, val: &RegValue) -> u32 {
        let (data_len_field, data_off_field) = if val.data.is_empty() {
            (0u32, INVALID_OFFSET)
        } else if val.data.len() <= 4 {
            let mut inline_bytes = [0u8; 4];
            inline_bytes[..val.data.len()].copy_from_slice(&val.data);
            (
                (val.data.len() as u32) | 0x8000_0000,
                u32::from_le_bytes(inline_bytes),
            )
        } else {
            let off = self.alloc_cell(&val.data);
            (val.data.len() as u32, off)
        };

        let name_bytes = name.as_bytes();
        let mut vk = vec![0u8; 20 + name_bytes.len()];
        vk[0..2].copy_from_slice(b"vk");
        vk[2..4].copy_from_slice(&(name_bytes.len() as u16).to_le_bytes());
        vk[4..8].copy_from_slice(&data_len_field.to_le_bytes());
        vk[8..12].copy_from_slice(&data_off_field.to_le_bytes());
        vk[12..16].copy_from_slice(&val.value_type.to_le_bytes());
        let flags: u16 = if name_bytes.is_empty() { 0 } else { 0x0001 }; // VALUE_COMP_NAME
        vk[16..18].copy_from_slice(&flags.to_le_bytes());
        vk[20..20 + name_bytes.len()].copy_from_slice(name_bytes);
        self.alloc_cell(&vk)
    }

    fn finish(mut self) -> Vec<u8> {
        let rem = (self.cur_bin_start + self.cur_bin_size) - self.cursor;
        if rem >= 4 {
            self.buf[self.cursor..self.cursor + 4].copy_from_slice(&(rem as i32).to_le_bytes());
        }
        self.buf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_regf_hive_creation_and_mutation() {
        let mut hive = RegHive::new("BCD00000000");
        let desc = hive.root.ensure_path("Description");
        desc.set_value("KeyName", RegValue::sz("BCD00000000"));
        desc.set_value("System", RegValue::dword(1));

        let lab = hive.root.ensure_path("Setup\\LabConfig");
        lab.set_value("BypassTPMCheck", RegValue::dword(1));
        lab.set_value("BypassRAMCheck", RegValue::dword(1));
        lab.set_value("CustomBin", RegValue::binary(vec![1, 2, 3, 4, 5, 6, 7, 8]));

        let bytes = hive.to_bytes();
        assert_eq!(&bytes[0..4], b"regf");
        assert_eq!(bytes.len() % 4096, 0);

        let parsed = RegHive::from_bytes(&bytes).unwrap();
        assert_eq!(parsed.root.name, "BCD00000000");
        assert_eq!(
            parsed
                .root
                .get_path("description")
                .unwrap()
                .get_value("keyname")
                .unwrap()
                .as_sz()
                .as_deref(),
            Some("BCD00000000")
        );
        assert_eq!(
            parsed
                .root
                .get_path("Setup\\LabConfig")
                .unwrap()
                .get_value("BypassTPMCheck")
                .unwrap()
                .as_dword(),
            Some(1)
        );
        assert_eq!(
            parsed
                .root
                .get_path("Setup\\LabConfig")
                .unwrap()
                .get_value("CustomBin")
                .unwrap()
                .data,
            vec![1, 2, 3, 4, 5, 6, 7, 8]
        );
    }
}
