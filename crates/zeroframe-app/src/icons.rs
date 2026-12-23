use crate::theme::Palette;
use rune::{Color, El, LineCap, Path, Pixels, Shape, SurfaceFit, canvas, el};
use std::sync::OnceLock;

const APP_ICON_ICO: &[u8] = include_bytes!("../../../assets/zeroframe.ico");

/// Decodes the largest uncompressed 32bpp BGRA DIB frame inside a Windows `.ico` container.
fn decode_ico_rgba(ico: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    if ico.len() < 6 {
        return None;
    }
    let reserved = u16::from_le_bytes([ico[0], ico[1]]);
    let icon_type = u16::from_le_bytes([ico[2], ico[3]]);
    let count = usize::from(u16::from_le_bytes([ico[4], ico[5]]));
    if reserved != 0 || icon_type != 1 || count == 0 {
        return None;
    }
    let dir_end = 6usize.checked_add(count.checked_mul(16)?)?;
    if ico.len() < dir_end {
        return None;
    }

    let mut best: Option<(u32, u32, Vec<u8>)> = None;
    let mut best_area: u64 = 0;

    for i in 0..count {
        let entry = 6 + i * 16;
        let len = usize::try_from(u32::from_le_bytes(
            ico[entry + 8..entry + 12].try_into().ok()?,
        ))
        .ok()?;
        let off = usize::try_from(u32::from_le_bytes(
            ico[entry + 12..entry + 16].try_into().ok()?,
        ))
        .ok()?;
        let end = off.checked_add(len)?;
        let frame = ico.get(off..end)?;
        // Skip PNG-encoded frames (e.g. 256×256) so we stay zero-dependency pure Rust.
        if frame.starts_with(b"\x89PNG\r\n\x1a\n") || frame.len() < 40 {
            continue;
        }
        let header_size = usize::try_from(u32::from_le_bytes(frame[0..4].try_into().ok()?)).ok()?;
        let bi_width = i32::from_le_bytes(frame[4..8].try_into().ok()?);
        let bi_height = i32::from_le_bytes(frame[8..12].try_into().ok()?);
        let bit_count = u16::from_le_bytes(frame[14..16].try_into().ok()?);
        let compression = u32::from_le_bytes(frame[16..20].try_into().ok()?);
        if header_size < 40
            || bi_width <= 0
            || bi_height == 0
            || bit_count != 32
            || compression != 0
        {
            continue;
        }
        let w = bi_width as u32;
        let h_abs = bi_height.unsigned_abs();
        let h = h_abs / 2;
        if w == 0 || h == 0 || h_abs != h * 2 {
            continue;
        }
        let pixel_count = (w as usize).checked_mul(h as usize)?;
        let xor_len = pixel_count.checked_mul(4)?;
        let xor = frame.get(header_size..header_size.checked_add(xor_len)?)?;
        let area = u64::from(w) * u64::from(h);
        if area <= best_area {
            continue;
        }

        let top_down = bi_height < 0;
        let mut rgba = vec![0u8; xor_len];
        let mut any_alpha = false;
        let row_bytes = (w as usize) * 4;
        for y in 0..(h as usize) {
            let src_y = if top_down { y } else { (h as usize) - 1 - y };
            let src_row = &xor[src_y * row_bytes..(src_y + 1) * row_bytes];
            let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
            for x in 0..(w as usize) {
                let s = x * 4;
                let a = src_row[s + 3];
                if a != 0 {
                    any_alpha = true;
                }
                dst_row[s] = src_row[s + 2];
                dst_row[s + 1] = src_row[s + 1];
                dst_row[s + 2] = src_row[s];
                dst_row[s + 3] = a;
            }
        }

        if !any_alpha {
            let and_stride = ((w as usize).div_ceil(32)) * 4;
            let and_start = header_size + xor_len;
            if let Some(and_mask) =
                frame.get(and_start..and_start.saturating_add(and_stride * (h as usize)))
            {
                for y in 0..(h as usize) {
                    let src_y = if top_down { y } else { (h as usize) - 1 - y };
                    let mask_row = &and_mask[src_y * and_stride..(src_y + 1) * and_stride];
                    let dst_row = &mut rgba[y * row_bytes..(y + 1) * row_bytes];
                    for x in 0..(w as usize) {
                        let byte = mask_row[x / 8];
                        let bit = 1u8 << (7 - (x % 8));
                        dst_row[x * 4 + 3] = if (byte & bit) != 0 { 0 } else { 255 };
                    }
                }
            } else {
                for px in rgba.as_chunks_mut::<4>().0 {
                    px[3] = 255;
                }
            }
        }

        best_area = area;
        best = Some((w, h, rgba));
    }

    best
}

fn app_icon_pixels() -> &'static Pixels {
    static PIXELS: OnceLock<Pixels> = OnceLock::new();
    PIXELS.get_or_init(|| {
        if let Some((w, h, rgba)) = decode_ico_rgba(APP_ICON_ICO) {
            Pixels::from_rgba(w, h, rgba)
        } else {
            Pixels::from_rgba(1, 1, vec![0, 0, 0, 0])
        }
    })
}

/// Builds a 24x24 Lucide-style stroked SVG icon scaled cleanly to `size × size`.
fn svg_icon(paths: &'static OnceLock<Vec<Path>>, ds: &[&str], color: Color, size: f32) -> El {
    let parsed = paths.get_or_init(|| ds.iter().map(|d| Path::from_svg(d)).collect());
    let stroke_w = (size / 24.0 * 1.95).clamp(1.25, 2.25);
    let mut shape = Shape::new().view_box(24.0, 24.0);
    for path in parsed {
        shape = shape.stroke_path(path, stroke_w, LineCap::Round, color);
    }
    canvas(shape).size(size, size).a11y_hidden()
}

/// Zeroframe app icon rendered directly from `assets/zeroframe.ico` (same source as the exe icon).
pub fn brand_mark(_p: Palette) -> El {
    el().key("brand-mark")
        .size(22.0, 22.0)
        .pixels_fit(app_icon_pixels(), SurfaceFit::Fit)
        .a11y_hidden()
}

pub fn icon_overview(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M4 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
            "M15 3h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1z",
            "M15 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1h-5a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z",
            "M4 14h5a1 1 0 0 1 1 1v5a1 1 0 0 1-1 1H4a1 1 0 0 1-1-1v-5a1 1 0 0 1 1-1z",
        ],
        color,
        size,
    )
}

pub fn icon_optimize(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M21 4h-7",
            "M10 4H3",
            "M21 12h-9",
            "M8 12H3",
            "M21 20h-5",
            "M12 20H3",
            "M14 2v4",
            "M8 10v4",
            "M16 18v4",
        ],
        color,
        size,
    )
}

pub fn icon_apps(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M11 21.73a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16V8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73z",
            "M12 22V12",
            "M3.29 7L12 12l8.71-5",
            "M7.5 4.27l9 5.15",
        ],
        color,
        size,
    )
}

pub fn icon_review(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M9 2h6a1 1 0 0 1 1 1v2a1 1 0 0 1-1 1H9a1 1 0 0 1-1-1V3a1 1 0 0 1 1-1z",
            "M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2",
            "M9 14l2 2 4-4",
        ],
        color,
        size,
    )
}

pub fn icon_checklist(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M3 5l2 2 4-4",
            "M3 12l2 2 4-4",
            "M3 19l2 2 4-4",
            "M13 6h8",
            "M13 12h8",
            "M13 18h8",
        ],
        color,
        size,
    )
}

pub fn icon_history(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8",
            "M3 3v5h5",
            "M12 7v5l4 2",
        ],
        color,
        size,
    )
}

pub fn icon_game(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M6 11h4",
            "M8 9v4",
            "M15 12h0.01",
            "M18 10h0.01",
            "M17.32 5H6.68a4 4 0 0 0-3.978 3.59c-.006.052-.01.101-.017.152C2.604 9.416 2 14.456 2 16a3 3 0 0 0 3 3c1 0 1.5-.5 2-1l1.414-1.414A2 2 0 0 1 9.828 16h4.344a2 2 0 0 1 1.414.586L17 18c.5.5 1 1 2 1a3 3 0 0 0 3-3c0-1.545-.604-6.584-.685-7.258-.007-.05-.011-.1-.017-.151A4 4 0 0 0 17.32 5z",
        ],
        color,
        size,
    )
}

pub fn icon_update(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4",
            "M7 10l5 5 5-5",
            "M12 15V3",
        ],
        color,
        size,
    )
}

pub fn icon_settings(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M12.22 2h-.44a2 2 0 0 0-2 2v.18a2 2 0 0 1-1 1.73l-.43.25a2 2 0 0 1-2 0l-.15-.08a2 2 0 0 0-2.73.73l-.22.38a2 2 0 0 0 .73 2.73l.15.1a2 2 0 0 1 1 1.72v.51a2 2 0 0 1-1 1.74l-.15.09a2 2 0 0 0-.73 2.73l.22.38a2 2 0 0 0 2.73.73l.15-.08a2 2 0 0 1 2 0l.43.25a2 2 0 0 1 1 1.73V20a2 2 0 0 0 2 2h.44a2 2 0 0 0 2-2v-.18a2 2 0 0 1 1-1.73l.43-.25a2 2 0 0 1 2 0l.15.08a2 2 0 0 0 2.73-.73l.22-.39a2 2 0 0 0-.73-2.73l-.15-.08a2 2 0 0 1-1-1.74v-.5a2 2 0 0 1 1-1.74l.15-.09a2 2 0 0 0 .73-2.73l-.22-.38a2 2 0 0 0-2.73-.73l-.15.08a2 2 0 0 1-2 0l-.43-.25a2 2 0 0 1-1-1.73V4a2 2 0 0 0-2-2z",
            "M15 12a3 3 0 1 1-6 0 3 3 0 0 1 6 0z",
        ],
        color,
        size,
    )
}

pub fn icon_sun(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M16 12a4 4 0 1 1-8 0 4 4 0 0 1 8 0z",
            "M12 2v2",
            "M12 20v2",
            "M4.93 4.93l1.41 1.41",
            "M17.66 17.66l1.41 1.41",
            "M2 12h2",
            "M20 12h2",
            "M6.34 17.66l-1.41 1.41",
            "M19.07 4.93l-1.41 1.41",
        ],
        color,
        size,
    )
}

pub fn icon_moon(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(&P, &["M12 3a6 6 0 0 0 9 9 9 9 0 1 1-9-9Z"], color, size)
}

pub fn icon_close(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(&P, &["M18 6L6 18", "M6 6l12 12"], color, size)
}

pub fn icon_check(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(&P, &["M20 6L9 17l-5-5"], color, size)
}

pub fn icon_alert(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M21.73 18l-8-14a2 2 0 0 0-3.48 0l-8 14A2 2 0 0 0 4 21h16a2 2 0 0 0 1.73-3z",
            "M12 9v4",
            "M12 17h0.01",
        ],
        color,
        size,
    )
}

pub fn icon_info(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M22 12a10 10 0 1 1-20 0 10 10 0 0 1 20 0z",
            "M12 16v-4",
            "M12 8h0.01",
        ],
        color,
        size,
    )
}

pub fn icon_shield(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M20 13c0 5-3.5 7.5-7.66 8.95a1 1 0 0 1-.67-.01C7.5 20.5 4 18 4 13V6a1 1 0 0 1 1-1c2 0 4.5-1.2 6.24-2.72a1.17 1.17 0 0 1 1.52 0C14.51 3.81 17 5 19 5a1 1 0 0 1 1 1z",
            "M9 12l2 2 4-4",
        ],
        color,
        size,
    )
}

pub fn icon_refresh(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M3 12a9 9 0 0 1 9-9 9.75 9.75 0 0 1 6.74 2.74L21 8",
            "M21 3v5h-5",
            "M21 12a9 9 0 0 1-9 9 9.75 9.75 0 0 1-6.74-2.74L3 16",
            "M8 16H3v5",
        ],
        color,
        size,
    )
}

pub fn icon_search(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &["M19 11a8 8 0 1 1-16 0 8 8 0 0 1 16 0z", "M21 21l-4.3-4.3"],
        color,
        size,
    )
}

pub fn icon_external(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M15 3h6v6",
            "M10 14L21 3",
            "M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6",
        ],
        color,
        size,
    )
}

pub fn icon_chevron_down(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(&P, &["M6 9l6 6 6-6"], color, size)
}

pub fn icon_chevron_right(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(&P, &["M9 18l6-6-6-6"], color, size)
}

pub fn icon_undo(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M3 12a9 9 0 1 0 9-9 9.75 9.75 0 0 0-6.74 2.74L3 8",
            "M3 3v5h5",
        ],
        color,
        size,
    )
}

pub fn icon_power(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &["M12 2v10", "M18.4 6.6a9 9 0 1 1-12.77.04"],
        color,
        size,
    )
}

pub fn icon_folder(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M20 20a2 2 0 0 0 2-2V8a2 2 0 0 0-2-2h-7.9a2 2 0 0 1-1.69-.9L9.6 3.9A2 2 0 0 0 7.93 3H4a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2Z",
        ],
        color,
        size,
    )
}

pub fn icon_file_text(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M15 2H6a2 2 0 0 0-2 2v16a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V7Z",
            "M14 2v4a2 2 0 0 0 2 2h4",
            "M10 9H8",
            "M16 13H8",
            "M16 17H8",
        ],
        color,
        size,
    )
}

pub fn icon_sparkles(color: Color, size: f32) -> El {
    static P: OnceLock<Vec<Path>> = OnceLock::new();
    svg_icon(
        &P,
        &[
            "M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z",
            "M20 3v4",
            "M22 5h-4",
            "M4 17v2",
            "M5 18H3",
        ],
        color,
        size,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_real_zeroframe_ico_frame_with_alpha() {
        let (w, h, rgba) = decode_ico_rgba(APP_ICON_ICO).expect("decode assets/zeroframe.ico");
        assert_eq!((w, h), (64, 64));
        assert_eq!(rgba.len(), 64 * 64 * 4);
        assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] >= 250));
        assert!(rgba.as_chunks::<4>().0.iter().any(|px| px[3] == 0));
    }
}
