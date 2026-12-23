//! Pure-Rust Windows AMD64 COFF `.rsrc` object emitter.
//!
//! Produces a deterministic COFF object file containing `RT_ICON`, `RT_GROUP_ICON`,
//! `RT_VERSION` (`VS_VERSION_INFO`), and `RT_MANIFEST` resources with zero external tool
//! dependencies (`windres`, `rc.exe`, or `cvtres.exe`). Works identically with GNU `ld`
//! (`x86_64-pc-windows-gnu`), MSVC `link.exe` (`x86_64-pc-windows-msvc`), and `lld-link`.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_SCN_CNT_INITIALIZED_DATA: u32 = 0x0000_0040;
const IMAGE_SCN_ALIGN_4BYTES: u32 = 0x0030_0000;
const IMAGE_SCN_MEM_READ: u32 = 0x4000_0000;
const RSRC_SECTION_FLAGS: u32 =
    IMAGE_SCN_CNT_INITIALIZED_DATA | IMAGE_SCN_ALIGN_4BYTES | IMAGE_SCN_MEM_READ;
const IMAGE_REL_AMD64_ADDR32NB: u16 = 0x0003;
const IMAGE_SYM_CLASS_STATIC: u8 = 3;

const COFF_HEADER_SIZE: usize = 20;
const SECTION_HEADER_SIZE: usize = 40;
const RELOC_SIZE: usize = 10;
const DIR_HEADER_SIZE: usize = 16;
const DIR_ENTRY_SIZE: usize = 8;
const DATA_ENTRY_SIZE: usize = 16;
const SUBDIR_FLAG: u32 = 0x8000_0000;

const ICON_TYPE: u16 = 1;
const DEFAULT_RESOURCE_ID: u16 = 1;
const RT_ICON: u16 = 3;
const RT_GROUP_ICON: u16 = 14;
const RT_VERSION: u16 = 16;
const RT_MANIFEST: u16 = 24;
const LANG_NEUTRAL: u16 = 0x0000;
const LANG_ENGLISH_US: u16 = 0x0409;
const IMAGE_FILE_LINE_NUMS_STRIPPED: u16 = 0x0004;

const TRANSLATION: [u8; 4] = [0x00, 0x00, 0xB0, 0x04];
const VS_FFI_SIGNATURE: u32 = 0xFEEF_04BD;
const VOS_NT_WINDOWS32: u32 = 0x0004_0004;
const VFT_APP: u32 = 1;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

/// String and numeric metadata embedded into `RT_VERSION` (`VS_VERSION_INFO`).
#[derive(Debug, Clone, Copy)]
pub struct VersionMetadata<'a> {
    pub version: &'a str,
    pub file_description: &'a str,
    pub product_name: &'a str,
    pub company_name: &'a str,
    pub original_filename: &'a str,
    pub internal_name: &'a str,
}

/// Builds a complete AMD64 COFF object file containing a `.rsrc` section with
/// icon frames (`RT_ICON` / `RT_GROUP_ICON`), `RT_VERSION`, and `RT_MANIFEST`.
pub fn build_coff_rsrc(
    ico_bytes: &[u8],
    manifest_bytes: &[u8],
    version: &VersionMetadata<'_>,
) -> Result<Vec<u8>, String> {
    let mut tree: BTreeMap<u16, BTreeMap<u16, BTreeMap<u16, Vec<u8>>>> = BTreeMap::new();

    let (icons, group_icon) = parse_ico(ico_bytes)?;
    for (id, frame) in icons {
        insert_resource(&mut tree, RT_ICON, id, LANG_NEUTRAL, frame);
    }
    insert_resource(
        &mut tree,
        RT_GROUP_ICON,
        DEFAULT_RESOURCE_ID,
        LANG_NEUTRAL,
        group_icon,
    );

    let version_info = build_version_info(version)?;
    insert_resource(
        &mut tree,
        RT_VERSION,
        DEFAULT_RESOURCE_ID,
        LANG_NEUTRAL,
        version_info,
    );

    if !manifest_bytes.is_empty() {
        insert_resource(
            &mut tree,
            RT_MANIFEST,
            DEFAULT_RESOURCE_ID,
            LANG_ENGLISH_US,
            manifest_bytes.to_vec(),
        );
    }

    let (rsrc, relocs) = build_rsrc_section(&tree)?;
    assemble_coff_object(&rsrc, &relocs)
}

fn insert_resource(
    tree: &mut BTreeMap<u16, BTreeMap<u16, BTreeMap<u16, Vec<u8>>>>,
    type_id: u16,
    name_id: u16,
    lang_id: u16,
    data: Vec<u8>,
) {
    tree.entry(type_id)
        .or_default()
        .entry(name_id)
        .or_default()
        .insert(lang_id, data);
}

/// Packs `major.minor.patch[.build | -preN][+meta]` into a 64-bit `VS_FIXEDFILEINFO` version word.
pub fn pack_version(version: &str) -> u64 {
    let without_build = version.split_once('+').map_or(version, |(v, _)| v);
    let (core, pre) = without_build.split_once('-').unwrap_or((without_build, ""));
    let mut parts = core.split('.').map(|p| p.parse::<u16>().unwrap_or(0));
    let mut next = || u64::from(parts.next().unwrap_or(0));
    let major = next();
    let minor = next();
    let patch = next();
    let explicit_build = parts.next();
    let build = if let Some(b) = explicit_build {
        u64::from(b)
    } else {
        let digit_count = pre
            .as_bytes()
            .iter()
            .rev()
            .take_while(|b| b.is_ascii_digit())
            .count();
        u64::from(pre[pre.len() - digit_count..].parse::<u16>().unwrap_or(0))
    };
    (major << 48) | (minor << 32) | (patch << 16) | build
}

type ParsedIco = (Vec<(u16, Vec<u8>)>, Vec<u8>);

fn parse_ico(bytes: &[u8]) -> Result<ParsedIco, String> {
    let trunc = || "invalid .ico: truncated header".to_owned();
    let reserved = u16_le(bytes, 0).ok_or_else(trunc)?;
    let kind = u16_le(bytes, 2).ok_or_else(trunc)?;
    let count = u16_le(bytes, 4).ok_or_else(trunc)?;
    if reserved != 0 || kind != ICON_TYPE {
        return Err(format!("invalid .ico: bad header ({reserved}, {kind})"));
    }
    if count == 0 {
        return Err("invalid .ico: contains no icon images".to_owned());
    }
    let n = usize::from(count);
    let Some(dir_end) = n
        .checked_mul(16)
        .and_then(|v| v.checked_add(6))
        .filter(|&e| e <= bytes.len())
    else {
        return Err("invalid .ico: directory exceeds file length".to_owned());
    };

    let max_payload = bytes.len() - dir_end;
    let mut spans = Vec::with_capacity(n);
    let mut total = 0usize;
    for idx in 0..n {
        let off = 6 + idx * 16;
        let data_len = u32_le(bytes, off + 8).unwrap_or(0);
        let img_off = u32_le(bytes, off + 12).unwrap_or(0);
        if data_len == 0 {
            return Err(format!("invalid .ico: entry {idx} has zero length"));
        }
        let Some((s, e)) = usize::try_from(img_off)
            .ok()
            .zip(usize::try_from(data_len).ok())
            .and_then(|(s, l)| s.checked_add(l).map(|e| (s, e)))
            .filter(|&(s, e)| s >= dir_end && e <= bytes.len())
        else {
            return Err(format!("invalid .ico: entry {idx} out of bounds"));
        };
        total = total
            .checked_add(e - s)
            .filter(|&t| t <= max_payload)
            .ok_or("invalid .ico: overlapping icon entries")?;
        spans.push((s, e, data_len));
    }

    let mut sorted = spans.clone();
    sorted.sort_unstable();
    if sorted.windows(2).any(|w| w[0].1 > w[1].0) {
        return Err("invalid .ico: overlapping icon entries".to_owned());
    }

    let mut icons = Vec::with_capacity(n);
    let mut group = Vec::with_capacity(6 + n * 14);
    for w in [0u16, ICON_TYPE, count] {
        push_u16(&mut group, w);
    }
    for (idx, (s, e, data_len)) in spans.into_iter().enumerate() {
        let off = 6 + idx * 16;
        let data = &bytes[s..e];
        let id = u16::try_from(idx + 1).map_err(|_| "icon id exceeds u16::MAX")?;
        icons.push((id, data.to_vec()));

        let p = u16_le(bytes, off + 4).unwrap_or(0);
        let b = u16_le(bytes, off + 6).unwrap_or(0);
        let (planes, bpp) = resolve_icon_metrics(p, b, data);
        group.extend_from_slice(&[bytes[off], bytes[off + 1], bytes[off + 2], 0]);
        push_u16(&mut group, planes);
        push_u16(&mut group, bpp);
        push_u32(&mut group, data_len);
        push_u16(&mut group, id);
    }
    Ok((icons, group))
}

fn resolve_icon_metrics(planes: u16, bpp: u16, data: &[u8]) -> (u16, u16) {
    if planes != 0 && bpp != 0 {
        return (planes, bpp);
    }
    let (fp, fb) = if data.starts_with(PNG_MAGIC) {
        (1, 32)
    } else if u32_le(data, 0).is_some_and(|s| s >= 40) && data.len() >= 40 {
        (u16_le(data, 12).unwrap_or(1), u16_le(data, 14).unwrap_or(0))
    } else {
        (planes, bpp)
    };
    let p = if planes != 0 { planes } else { fp };
    let b = if bpp != 0 { bpp } else { fb };
    (p, b)
}

fn build_version_info(meta: &VersionMetadata<'_>) -> Result<Vec<u8>, String> {
    let props = [
        ("CompanyName", meta.company_name),
        ("FileDescription", meta.file_description),
        ("FileVersion", meta.version),
        ("InternalName", meta.internal_name),
        ("OriginalFilename", meta.original_filename),
        ("ProductName", meta.product_name),
        ("ProductVersion", meta.version),
    ];

    let mut strings = Vec::with_capacity(props.len());
    for (key, value) in props {
        if value.is_empty() {
            continue;
        }
        if value.contains('\0') {
            return Err(format!("version string `{key}` must not contain NUL bytes"));
        }
        let mut raw = Vec::with_capacity((value.len() + 1) * 2);
        for u in value.encode_utf16().chain([0]) {
            push_u16(&mut raw, u);
        }
        let w_len = u16::try_from(raw.len() / 2)
            .map_err(|_| format!("version string `{key}` exceeds 65535 UTF-16 units"))?;
        strings.push(version_node(key, 1, w_len, &raw, &[])?);
    }

    let table = version_node("000004b0", 1, 0, &[], &strings)?;
    let str_info = version_node("StringFileInfo", 1, 0, &[], &[table])?;
    let var_node = version_node("Translation", 0, 4, &TRANSLATION, &[])?;
    let var_info = version_node("VarFileInfo", 1, 0, &[], &[var_node])?;

    let packed = pack_version(meta.version);
    let ms = (packed >> 32) as u32;
    let ls = packed as u32;
    let mut fixed = Vec::with_capacity(52);
    for w in [VS_FFI_SIGNATURE, 0x0001_0000, ms, ls, ms, ls] {
        push_u32(&mut fixed, w);
    }
    for w in [0x3F, 0, VOS_NT_WINDOWS32, VFT_APP, 0, 0, 0] {
        push_u32(&mut fixed, w);
    }
    version_node("VS_VERSION_INFO", 0, 52, &fixed, &[str_info, var_info])
}

fn version_node(
    key: &str,
    w_type: u16,
    value_len: u16,
    value: &[u8],
    children: &[Vec<u8>],
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for w in [0u16, value_len, w_type] {
        push_u16(&mut out, w);
    }
    for u in key.encode_utf16().chain([0]) {
        push_u16(&mut out, u);
    }
    align4(&mut out);
    out.extend_from_slice(value);
    for (idx, child) in children.iter().enumerate() {
        if idx > 0 || !value.is_empty() {
            align4(&mut out);
        }
        out.extend_from_slice(child);
    }
    let len = u16::try_from(out.len())
        .map_err(|_| format!("version node `{key}` exceeds 65535 bytes"))?;
    out[0..2].copy_from_slice(&len.to_le_bytes());
    Ok(out)
}

fn build_rsrc_section(
    tree: &BTreeMap<u16, BTreeMap<u16, BTreeMap<u16, Vec<u8>>>>,
) -> Result<(Vec<u8>, Vec<u32>), String> {
    // Pass 1: compute exact offsets for every directory, data entry, and payload.
    let mut cursor = DIR_HEADER_SIZE + tree.len() * DIR_ENTRY_SIZE;

    let mut type_dir_offsets = Vec::with_capacity(tree.len());
    for names in tree.values() {
        type_dir_offsets.push(to_u32(cursor, "type directory offset")?);
        cursor += DIR_HEADER_SIZE + names.len() * DIR_ENTRY_SIZE;
    }

    let mut lang_dir_offsets = Vec::new();
    for names in tree.values() {
        for langs in names.values() {
            lang_dir_offsets.push(to_u32(cursor, "language directory offset")?);
            cursor += DIR_HEADER_SIZE + langs.len() * DIR_ENTRY_SIZE;
        }
    }

    let mut leaves: Vec<(u32, u32, &[u8])> = Vec::new();
    for names in tree.values() {
        for langs in names.values() {
            for data in langs.values() {
                let entry_off = to_u32(cursor, "resource data entry offset")?;
                cursor += DATA_ENTRY_SIZE;
                leaves.push((entry_off, 0, data.as_slice()));
            }
        }
    }

    cursor = align4_usize(cursor);
    for leaf in &mut leaves {
        leaf.1 = to_u32(cursor, "resource payload offset")?;
        let end = cursor
            .checked_add(leaf.2.len())
            .ok_or("resource section size overflow")?;
        cursor = align4_usize(end);
    }
    let total_size = cursor;

    // Pass 2: emit bytes strictly in offset order.
    let mut rsrc = Vec::with_capacity(total_size);
    let mut relocs = Vec::with_capacity(leaves.len());

    // Level 1: Root directory (resource types, ascending).
    write_dir_header(&mut rsrc, tree.len())?;
    for (&type_id, &type_off) in tree.keys().zip(&type_dir_offsets) {
        push_u32(&mut rsrc, u32::from(type_id));
        push_u32(&mut rsrc, type_off | SUBDIR_FLAG);
    }

    // Level 2: Type directories (resource IDs, ascending).
    let mut lang_idx = 0usize;
    for names in tree.values() {
        write_dir_header(&mut rsrc, names.len())?;
        for &name_id in names.keys() {
            push_u32(&mut rsrc, u32::from(name_id));
            push_u32(&mut rsrc, lang_dir_offsets[lang_idx] | SUBDIR_FLAG);
            lang_idx += 1;
        }
    }

    // Level 3: Language directories (language IDs, ascending).
    let mut leaf_idx = 0usize;
    for names in tree.values() {
        for langs in names.values() {
            write_dir_header(&mut rsrc, langs.len())?;
            for &lang_id in langs.keys() {
                push_u32(&mut rsrc, u32::from(lang_id));
                push_u32(&mut rsrc, leaves[leaf_idx].0);
                leaf_idx += 1;
            }
        }
    }

    // IMAGE_RESOURCE_DATA_ENTRY records + ADDR32NB relocations on OffsetToData.
    for &(entry_off, payload_off, data) in &leaves {
        debug_assert_eq!(rsrc.len(), entry_off as usize);
        relocs.push(entry_off);
        push_u32(&mut rsrc, payload_off);
        push_u32(&mut rsrc, to_u32(data.len(), "resource payload size")?);
        push_u32(&mut rsrc, 0); // CodePage
        push_u32(&mut rsrc, 0); // Reserved
    }

    align4(&mut rsrc);
    for &(_, payload_off, data) in &leaves {
        debug_assert_eq!(rsrc.len(), payload_off as usize);
        rsrc.extend_from_slice(data);
        align4(&mut rsrc);
    }

    if rsrc.len() != total_size {
        return Err(format!(
            "internal error: rsrc size mismatch ({} != {total_size})",
            rsrc.len()
        ));
    }

    Ok((rsrc, relocs))
}

fn write_dir_header(out: &mut Vec<u8>, id_entries: usize) -> Result<(), String> {
    let count = u16::try_from(id_entries).map_err(|_| "resource directory exceeds u16::MAX")?;
    push_u32(out, 0); // Characteristics
    push_u32(out, 0); // TimeDateStamp
    push_u16(out, 0); // MajorVersion
    push_u16(out, 0); // MinorVersion
    push_u16(out, 0); // NumberOfNamedEntries
    push_u16(out, count); // NumberOfIdEntries
    Ok(())
}

fn assemble_coff_object(rsrc: &[u8], relocs: &[u32]) -> Result<Vec<u8>, String> {
    let raw_data_ptr = COFF_HEADER_SIZE + SECTION_HEADER_SIZE;
    let reloc_ptr = raw_data_ptr
        .checked_add(rsrc.len())
        .ok_or("COFF relocation offset overflow")?;
    let reloc_bytes = relocs
        .len()
        .checked_mul(RELOC_SIZE)
        .ok_or("COFF relocation table overflow")?;
    let symtab_ptr = reloc_ptr
        .checked_add(reloc_bytes)
        .ok_or("COFF symbol table offset overflow")?;
    let reloc_count =
        u16::try_from(relocs.len()).map_err(|_| "COFF relocation count exceeds u16::MAX")?;

    let mut out = Vec::with_capacity(symtab_ptr + 18 + 4);

    // IMAGE_FILE_HEADER (20 bytes)
    push_u16(&mut out, IMAGE_FILE_MACHINE_AMD64);
    push_u16(&mut out, 1); // NumberOfSections
    push_u32(&mut out, 0); // TimeDateStamp
    push_u32(&mut out, to_u32(symtab_ptr, "PointerToSymbolTable")?);
    push_u32(&mut out, 1); // NumberOfSymbols
    push_u16(&mut out, 0); // SizeOfOptionalHeader
    push_u16(&mut out, IMAGE_FILE_LINE_NUMS_STRIPPED); // Characteristics

    // IMAGE_SECTION_HEADER (40 bytes)
    out.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut out, 0); // VirtualSize
    push_u32(&mut out, 0); // VirtualAddress
    push_u32(&mut out, to_u32(rsrc.len(), "SizeOfRawData")?);
    push_u32(&mut out, to_u32(raw_data_ptr, "PointerToRawData")?);
    push_u32(&mut out, to_u32(reloc_ptr, "PointerToRelocations")?);
    push_u32(&mut out, 0); // PointerToLinenumbers
    push_u16(&mut out, reloc_count);
    push_u16(&mut out, 0); // NumberOfLinenumbers
    push_u32(&mut out, RSRC_SECTION_FLAGS);

    // .rsrc raw data
    debug_assert_eq!(out.len(), raw_data_ptr);
    out.extend_from_slice(rsrc);

    // COFF relocations (10 bytes each)
    debug_assert_eq!(out.len(), reloc_ptr);
    for &va in relocs {
        push_u32(&mut out, va);
        push_u32(&mut out, 0); // SymbolTableIndex (.rsrc section symbol)
        push_u16(&mut out, IMAGE_REL_AMD64_ADDR32NB);
    }

    // COFF symbol table: 1 section symbol (18 bytes)
    debug_assert_eq!(out.len(), symtab_ptr);
    out.extend_from_slice(b".rsrc\0\0\0");
    push_u32(&mut out, 0); // Value
    push_u16(&mut out, 1); // SectionNumber (1-based)
    push_u16(&mut out, 0); // Type
    out.push(IMAGE_SYM_CLASS_STATIC);
    out.push(0); // NumberOfAuxSymbols

    // Empty COFF string table (4-byte length = 4)
    push_u32(&mut out, 4);

    Ok(out)
}

fn to_u32(v: usize, label: &str) -> Result<u32, String> {
    u32::try_from(v).map_err(|_| format!("{label} exceeds u32::MAX"))
}

fn align4_usize(n: usize) -> usize {
    (n + 3) & !3
}

fn align4(buf: &mut Vec<u8>) {
    while !buf.len().is_multiple_of(4) {
        buf.push(0);
    }
}

fn push_u16(buf: &mut Vec<u8>, v: u16) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn push_u32(buf: &mut Vec<u8>, v: u32) {
    buf.extend_from_slice(&v.to_le_bytes());
}

fn u16_le(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        b.get(i..i.checked_add(2)?)?.try_into().ok()?,
    ))
}

fn u32_le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        b.get(i..i.checked_add(4)?)?.try_into().ok()?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ico(images: &[(u8, u8, u16, u16, &[u8])]) -> Vec<u8> {
        let count = u16::try_from(images.len()).expect("count");
        let mut out = Vec::new();
        for w in [0u16, ICON_TYPE, count] {
            push_u16(&mut out, w);
        }
        let mut off = 6 + images.len() * 16;
        for &(w, h, planes, bpp, data) in images {
            out.extend_from_slice(&[w, h, 0, 0]);
            push_u16(&mut out, planes);
            push_u16(&mut out, bpp);
            push_u32(&mut out, u32::try_from(data.len()).expect("len"));
            push_u32(&mut out, u32::try_from(off).expect("off"));
            off += data.len();
        }
        for &(_, _, _, _, data) in images {
            out.extend_from_slice(data);
        }
        out
    }

    fn walk_rsrc(rsrc: &[u8]) -> Vec<(u16, u16, u16, usize, &[u8])> {
        let read_dir = |off: usize| -> Vec<(u32, u32)> {
            let named = u16_le(rsrc, off + 12).unwrap();
            let id_count = u16_le(rsrc, off + 14).unwrap();
            assert_eq!(named, 0);
            let mut entries = Vec::with_capacity(usize::from(id_count));
            for i in 0..usize::from(id_count) {
                let e = off + DIR_HEADER_SIZE + i * DIR_ENTRY_SIZE;
                entries.push((u32_le(rsrc, e).unwrap(), u32_le(rsrc, e + 4).unwrap()));
            }
            // PE/COFF spec requires ascending numeric IDs.
            assert!(entries.windows(2).all(|w| w[0].0 < w[1].0));
            entries
        };

        let mut out = Vec::new();
        for (type_id, type_ref) in read_dir(0) {
            assert_ne!(type_ref & SUBDIR_FLAG, 0);
            let type_off = (type_ref & !SUBDIR_FLAG) as usize;
            for (name_id, name_ref) in read_dir(type_off) {
                assert_ne!(name_ref & SUBDIR_FLAG, 0);
                let lang_off = (name_ref & !SUBDIR_FLAG) as usize;
                for (lang_id, data_entry_ref) in read_dir(lang_off) {
                    assert_eq!(data_entry_ref & SUBDIR_FLAG, 0);
                    let entry_off = data_entry_ref as usize;
                    let data_off = u32_le(rsrc, entry_off).unwrap() as usize;
                    let data_len = u32_le(rsrc, entry_off + 4).unwrap() as usize;
                    let code_page = u32_le(rsrc, entry_off + 8).unwrap();
                    let reserved = u32_le(rsrc, entry_off + 12).unwrap();
                    assert_eq!((code_page, reserved), (0, 0));
                    assert!(data_off + data_len <= rsrc.len());
                    out.push((
                        type_id as u16,
                        name_id as u16,
                        lang_id as u16,
                        entry_off,
                        &rsrc[data_off..data_off + data_len],
                    ));
                }
            }
        }
        out
    }

    #[test]
    fn coff_header_sections_relocs_and_resource_tree_valid() {
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(&[0x11, 0x22, 0x33]); // odd length tests 4-byte padding
        let mut dib = vec![0u8; 40];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes());
        dib[12..14].copy_from_slice(&1u16.to_le_bytes());
        dib[14..16].copy_from_slice(&32u16.to_le_bytes());

        let ico = make_ico(&[(16, 16, 0, 0, &dib), (0, 0, 0, 0, &png)]);
        let manifest =
            b"<?xml version=\"1.0\" encoding=\"utf-8\"?><assembly manifestVersion=\"1.0\"/>";
        let meta = VersionMetadata {
            version: "0.1.0",
            file_description: "Zeroframe",
            product_name: "Zeroframe",
            company_name: "Zeroframe",
            original_filename: "Zeroframe.App.exe",
            internal_name: "Zeroframe.App",
        };

        let obj = build_coff_rsrc(&ico, manifest, &meta).expect("build coff");

        // Validate COFF header
        assert_eq!(u16_le(&obj, 0), Some(IMAGE_FILE_MACHINE_AMD64));
        assert_eq!(u16_le(&obj, 2), Some(1));
        let symtab_ptr = u32_le(&obj, 8).unwrap() as usize;
        assert_eq!(u32_le(&obj, 12), Some(1));
        assert_eq!(u16_le(&obj, 16), Some(0));

        // Validate .rsrc section header
        assert_eq!(&obj[20..28], b".rsrc\0\0\0");
        let raw_size = u32_le(&obj, 36).unwrap() as usize;
        let raw_ptr = u32_le(&obj, 40).unwrap() as usize;
        let reloc_ptr = u32_le(&obj, 44).unwrap() as usize;
        let reloc_count = u16_le(&obj, 52).unwrap() as usize;
        let flags = u32_le(&obj, 56).unwrap();
        assert_eq!(raw_ptr, 60);
        assert_eq!(raw_size % 4, 0);
        assert_eq!(reloc_ptr, raw_ptr + raw_size);
        assert_eq!(flags, RSRC_SECTION_FLAGS);
        assert_eq!(symtab_ptr, reloc_ptr + reloc_count * RELOC_SIZE);

        // Validate symbol table & empty string table
        assert_eq!(&obj[symtab_ptr..symtab_ptr + 8], b".rsrc\0\0\0");
        assert_eq!(u32_le(&obj, symtab_ptr + 8), Some(0));
        assert_eq!(u16_le(&obj, symtab_ptr + 12), Some(1));
        assert_eq!(obj[symtab_ptr + 16], IMAGE_SYM_CLASS_STATIC);
        assert_eq!(obj[symtab_ptr + 17], 0);
        assert_eq!(u32_le(&obj, symtab_ptr + 18), Some(4));
        assert_eq!(obj.len(), symtab_ptr + 22);

        // Walk resource tree and verify exact payloads + relocations
        let rsrc = &obj[raw_ptr..raw_ptr + raw_size];
        let entries = walk_rsrc(rsrc);
        // 2 RT_ICON + 1 RT_GROUP_ICON + 1 RT_VERSION + 1 RT_MANIFEST = 5
        assert_eq!(entries.len(), 5);
        assert_eq!(reloc_count, 5);

        for (idx, &(_, _, _, entry_off, _)) in entries.iter().enumerate() {
            let r_off = reloc_ptr + idx * RELOC_SIZE;
            assert_eq!(u32_le(&obj, r_off), Some(entry_off as u32));
            assert_eq!(u32_le(&obj, r_off + 4), Some(0));
            assert_eq!(u16_le(&obj, r_off + 8), Some(IMAGE_REL_AMD64_ADDR32NB));
        }

        // RT_ICON 1 & 2
        assert_eq!(
            (entries[0].0, entries[0].1, entries[0].4),
            (RT_ICON, 1, dib.as_slice())
        );
        assert_eq!(
            (entries[1].0, entries[1].1, entries[1].4),
            (RT_ICON, 2, png.as_slice())
        );

        // RT_GROUP_ICON 1: 6-byte header + 2 * 14-byte entries = 34 bytes
        assert_eq!((entries[2].0, entries[2].1), (RT_GROUP_ICON, 1));
        assert_eq!(entries[2].4.len(), 34);
        assert_eq!(u16_le(entries[2].4, 4), Some(2));
        assert_eq!(u16_le(entries[2].4, 18), Some(1)); // first icon resource ID
        assert_eq!(u16_le(entries[2].4, 32), Some(2)); // second icon resource ID

        // RT_VERSION 1 contains VS_FFI_SIGNATURE
        assert_eq!((entries[3].0, entries[3].1), (RT_VERSION, 1));
        assert!(
            entries[3]
                .4
                .windows(4)
                .any(|w| w == VS_FFI_SIGNATURE.to_le_bytes())
        );

        // RT_MANIFEST 1 exact byte identity
        assert_eq!(
            (entries[4].0, entries[4].1, entries[4].4),
            (RT_MANIFEST, 1, manifest.as_slice())
        );
    }

    #[test]
    fn builds_from_repo_zeroframe_ico_and_manifests() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let ico = std::fs::read(root.join("../../assets/zeroframe.ico")).expect("read ico");
        let manifest = std::fs::read(root.join("manifests/app.manifest")).expect("read manifest");
        let meta = VersionMetadata {
            version: "0.1.0",
            file_description: "Zeroframe",
            product_name: "Zeroframe",
            company_name: "Zeroframe",
            original_filename: "Zeroframe.App.exe",
            internal_name: "Zeroframe.App",
        };
        let obj = build_coff_rsrc(&ico, &manifest, &meta).expect("build coff from real assets");
        let raw_size = u32_le(&obj, 36).unwrap() as usize;
        let rsrc = &obj[60..60 + raw_size];
        let entries = walk_rsrc(rsrc);
        let icon_count = entries.iter().filter(|e| e.0 == RT_ICON).count();
        assert!(icon_count >= 1);
        let embedded_manifest = entries
            .iter()
            .find(|e| e.0 == RT_MANIFEST && e.1 == 1)
            .expect("manifest present")
            .4;
        assert_eq!(embedded_manifest, manifest.as_slice());
    }

    #[test]
    fn rejects_corrupt_ico_and_nul_version_strings() {
        let meta = VersionMetadata {
            version: "1.0.0",
            file_description: "Zeroframe",
            product_name: "Zeroframe",
            company_name: "Zeroframe",
            original_filename: "Zeroframe.App.exe",
            internal_name: "Zeroframe.App",
        };
        assert!(build_coff_rsrc(&[0, 0], b"<a/>", &meta).is_err());
        assert!(build_coff_rsrc(&[0, 0, 1, 0, 0, 0], b"<a/>", &meta).is_err());

        let ico = make_ico(&[(16, 16, 1, 32, PNG_MAGIC)]);
        let bad_meta = VersionMetadata {
            file_description: "bad\0desc",
            ..meta
        };
        assert!(build_coff_rsrc(&ico, b"<a/>", &bad_meta).is_err());
    }

    #[test]
    fn pack_version_strips_build_metadata_before_parsing_patch_and_prerelease() {
        assert_eq!(
            pack_version("1.2.3+20261223"),
            (1u64 << 48) | (2u64 << 32) | (3u64 << 16)
        );
        assert_eq!(
            pack_version("1.2.3-rc.4+abc999"),
            (1u64 << 48) | (2u64 << 32) | (3u64 << 16) | 4
        );
        assert_eq!(
            pack_version("2.5.7.9+meta"),
            (2u64 << 48) | (5u64 << 32) | (7u64 << 16) | 9
        );
        assert_eq!(pack_version("0.1.0"), 1u64 << 32);
    }
}
