//! Shared application logo embedded from the original C++ project
//! (`assets/logo.ico`): used by the tray icon and the window/taskbar icon.

/// The original application icon, embedded so the executable stays portable.
const LOGO_ICO: &[u8] = include_bytes!("../../../assets/logo.ico");

/// Pick the best 32bpp image entry from an `.ico` container for the desired
/// size. Ties prefer the larger image (e.g. 24px → 32px over 16px).
pub fn logo_icon_entry(desired: u32) -> Option<&'static [u8]> {
    if LOGO_ICO.len() < 6 {
        return None;
    }
    let count = u16::from_le_bytes([LOGO_ICO[4], LOGO_ICO[5]]) as usize;
    let desired = desired.clamp(16, 256);
    let mut best: Option<(u32, &'static [u8])> = None;
    for index in 0..count {
        let header = 6 + index * 16;
        if header + 16 > LOGO_ICO.len() {
            break;
        }
        let width = LOGO_ICO[header] as u32;
        let height = LOGO_ICO[header + 1] as u32;
        let width = if width == 0 { 256 } else { width };
        let height = if height == 0 { 256 } else { height };
        let dimension = width.max(height);
        let bytes = u32::from_le_bytes([
            LOGO_ICO[header + 8],
            LOGO_ICO[header + 9],
            LOGO_ICO[header + 10],
            LOGO_ICO[header + 11],
        ]) as usize;
        let offset = u32::from_le_bytes([
            LOGO_ICO[header + 12],
            LOGO_ICO[header + 13],
            LOGO_ICO[header + 14],
            LOGO_ICO[header + 15],
        ]) as usize;
        let Some(end) = offset.checked_add(bytes) else {
            continue;
        };
        if bytes == 0 || end > LOGO_ICO.len() {
            continue;
        }
        let replace = match best {
            None => true,
            Some((best_dimension, _)) => {
                let distance = dimension.abs_diff(desired);
                let best_distance = best_dimension.abs_diff(desired);
                distance < best_distance
                    || (distance == best_distance && dimension > best_dimension)
            }
        };
        if replace {
            best = Some((dimension, &LOGO_ICO[offset..end]));
        }
    }
    best.map(|(_, data)| data)
}

/// Raw RGBA image decoded from the embedded `.ico`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconImage {
    /// RGBA pixels, row-major, top-down.
    pub rgba: Vec<u8>,
    /// Image width in pixels.
    pub width: u32,
    /// Image height in pixels.
    pub height: u32,
}

/// Decode the `.ico` entry closest to `desired` into RGBA pixels for the
/// settings window icon (title bar, taskbar button and Alt+Tab).
pub fn logo_icon_image(desired: u32) -> Option<IconImage> {
    decode_ico_entry(logo_icon_entry(desired)?)
}

fn decode_ico_entry(entry: &[u8]) -> Option<IconImage> {
    if entry.len() < 40 {
        return None;
    }
    let header_size = u32::from_le_bytes(entry[0..4].try_into().ok()?) as usize;
    let width = i32::from_le_bytes(entry[4..8].try_into().ok()?);
    let double_height = i32::from_le_bytes(entry[8..12].try_into().ok()?);
    let bit_count = u16::from_le_bytes(entry[14..16].try_into().ok()?);
    let compression = u32::from_le_bytes(entry[16..20].try_into().ok()?);
    let colors_used = u32::from_le_bytes(entry[32..36].try_into().ok()?) as usize;
    if header_size < 40
        || header_size > entry.len()
        || width <= 0
        || double_height <= 0
        || double_height % 2 != 0
        || bit_count != 32
        || compression != 0
    {
        return None;
    }
    let width = width as usize;
    let height = (double_height / 2) as usize;
    // The color table (usually empty for 32bpp) follows the header, then the
    // bottom-up BGRA XOR pixels and the 1bpp AND mask.
    let pixel_offset = header_size.checked_add(colors_used.checked_mul(4)?)?;
    let row_bytes = width.checked_mul(4)?;
    let pixels_len = row_bytes.checked_mul(height)?;
    let pixels_end = pixel_offset.checked_add(pixels_len)?;
    if pixels_end > entry.len() {
        return None;
    }
    let has_alpha = entry[pixel_offset..pixels_end]
        .as_chunks::<4>()
        .0
        .iter()
        .any(|pixel| pixel[3] != 0);
    let mask_stride = width.div_ceil(32) * 4;
    let mask_offset = pixels_end;
    if !has_alpha && mask_offset.checked_add(mask_stride.checked_mul(height)?)? > entry.len() {
        return None;
    }

    let mut rgba = vec![0u8; pixels_len];
    for y in 0..height {
        let source_row = pixels_end - (y + 1) * row_bytes;
        let target_row = y * row_bytes;
        for x in 0..width {
            let source = source_row + x * 4;
            let target = target_row + x * 4;
            rgba[target] = entry[source + 2];
            rgba[target + 1] = entry[source + 1];
            rgba[target + 2] = entry[source];
            rgba[target + 3] = if has_alpha {
                entry[source + 3]
            } else {
                let mask_row = height - 1 - y;
                let mask_byte = entry[mask_offset + mask_row * mask_stride + x / 8];
                if mask_byte & (0x80 >> (x % 8)) != 0 {
                    0
                } else {
                    255
                }
            };
        }
    }

    Some(IconImage {
        rgba,
        width: width as u32,
        height: height as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_logo_entries_are_parsed() {
        let small = logo_icon_entry(16).expect("16px icon entry");
        assert_eq!(small.len(), 1128);
        assert_eq!(&small[..4], &[0x28, 0, 0, 0]);
        let large = logo_icon_entry(32).expect("32px icon entry");
        assert_eq!(large.len(), 4264);
        let mid = logo_icon_entry(24).expect("24px should round up to 32px");
        assert_eq!(mid.len(), 4264);
    }

    #[test]
    fn logo_decodes_to_rgba_for_window_icon() {
        let icon = logo_icon_image(64).expect("64px icon decodes");
        assert_eq!((icon.width, icon.height), (64, 64));
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);
        assert!(
            icon.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0)
        );
        assert!(
            icon.rgba
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] < 255)
        );
    }
}
