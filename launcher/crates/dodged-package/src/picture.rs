//! A picture is untrusted bytes. Before it is shown or published its type
//! and size in pixels are read from its head, and nothing else of it.

/// The longest side and the most pixels of a picture: a larger one is not
/// shown and not published, so that a few bytes never open into gigabytes.
pub const MAX_PICTURE_SIDE: u32 = 4096;
pub const MAX_PICTURE_PIXELS: u64 = 16_000_000;

/// The type of a still picture of at most [`MAX_PICTURE_SIDE`] and
/// [`MAX_PICTURE_PIXELS`]: PNG, JPEG or WebP. GIF, SVG and anything else is
/// no picture here, and neither is an animated one (a WebP whose `VP8X`
/// block has the animation flag, a PNG with an `acTL` block before `IDAT`)
/// nor one whose size the head does not give.
pub fn image_type(bytes: &[u8]) -> Option<&'static str> {
    let (kind, width, height) = match bytes {
        [0x89, b'P', b'N', b'G', ..] => png(bytes)?,
        [0xFF, 0xD8, 0xFF, ..] => jpeg(bytes)?,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => webp(bytes)?,
        _ => return None,
    };
    let fits = (1..=MAX_PICTURE_SIDE).contains(&width)
        && (1..=MAX_PICTURE_SIDE).contains(&height)
        && u64::from(width) * u64::from(height) <= MAX_PICTURE_PIXELS;
    fits.then_some(kind)
}

fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?).into())
}

fn le(bytes: &[u8], at: usize, len: usize) -> Option<u32> {
    let part = bytes.get(at..at + len)?;
    Some(
        part.iter()
            .rev()
            .fold(0, |sum, byte| sum << 8 | u32::from(*byte)),
    )
}

/// The size is in `IHDR`, the first block; blocks after the 8-byte
/// signature: length, name, data, CRC.
fn png(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    if bytes.get(12..16)? != b"IHDR" {
        return None;
    }
    let side = |at: usize| Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let (width, height) = (side(16)?, side(20)?);
    let mut at = 8usize;
    while let Some(head) = at.checked_add(8).and_then(|end| bytes.get(at..end)) {
        match &head[4..] {
            b"acTL" => return None,
            b"IDAT" => break,
            _ => {}
        }
        let length = u32::from_be_bytes([head[0], head[1], head[2], head[3]]);
        at = at.saturating_add(12).saturating_add(length as usize);
    }
    Some(("png", width, height))
}

/// The size is in the first frame header (`SOF0`…`SOF15`, not `DHT`,
/// `JPG`, `DAC`); the segments before it are skipped by their lengths.
fn jpeg(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    let mut at = 2usize;
    loop {
        if *bytes.get(at)? != 0xFF {
            return None;
        }
        let marker = *bytes.get(at + 1)?;
        match marker {
            // Fill bytes; markers without a segment.
            0xFF => at += 1,
            0x01 | 0xD0..=0xD7 => at += 2,
            0xC0..=0xCF if !matches!(marker, 0xC4 | 0xC8 | 0xCC) => {
                return Some(("jpeg", be16(bytes, at + 7)?, be16(bytes, at + 5)?));
            }
            // The image data begins, or the image ends, before any frame.
            0xD9 | 0xDA => return None,
            _ => at = at.checked_add(2 + be16(bytes, at + 2)? as usize)?,
        }
    }
}

/// The size is in the first block after `WEBP`: `VP8 ` (a key frame),
/// `VP8L` or `VP8X` (the canvas; its flag 2 — animation).
fn webp(bytes: &[u8]) -> Option<(&'static str, u32, u32)> {
    let (name, data) = (bytes.get(12..16)?, 20);
    let (width, height) = match name {
        b"VP8 " => {
            if bytes.get(data + 3..data + 6)? != [0x9D, 0x01, 0x2A] {
                return None;
            }
            (
                le(bytes, data + 6, 2)? & 0x3FFF,
                le(bytes, data + 8, 2)? & 0x3FFF,
            )
        }
        b"VP8L" => {
            if *bytes.get(data)? != 0x2F {
                return None;
            }
            let sides = le(bytes, data + 1, 4)?;
            ((sides & 0x3FFF) + 1, (sides >> 14 & 0x3FFF) + 1)
        }
        b"VP8X" => {
            if bytes.get(data)? & 2 != 0 {
                return None;
            }
            (le(bytes, data + 4, 3)? + 1, le(bytes, data + 7, 3)? + 1)
        }
        _ => return None,
    };
    Some(("webp", width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let length = (data.len() as u32).to_be_bytes();
        [&length[..], name, data, &[0; 4]].concat()
    }

    fn png(width: u32, height: u32, blocks: &[Vec<u8>]) -> Vec<u8> {
        let ihdr = [
            &width.to_be_bytes()[..],
            &height.to_be_bytes(),
            &[8, 6, 0, 0, 0],
        ]
        .concat();
        [
            b"\x89PNG\r\n\x1a\n".to_vec(),
            block(b"IHDR", &ihdr),
            blocks.concat(),
        ]
        .concat()
    }

    fn webp(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [b"RIFF\x20\0\0\0WEBP".as_slice(), name, &[10, 0, 0, 0], data].concat()
    }

    /// A still PNG, JPEG or WebP passes; GIF, SVG, an animated picture and
    /// a head without a size do not.
    #[test]
    fn only_still_pictures_of_three_types_pass() {
        let (idat, actl) = (block(b"IDAT", &[1, 2, 3]), block(b"acTL", &[0; 8]));
        assert_eq!(image_type(&png(600, 900, &[idat.clone()])), Some("png"));
        assert_eq!(
            image_type(&png(600, 900, &[actl.clone(), idat.clone()])),
            None
        );
        // After the first `IDAT` the block changes nothing: such a file is still.
        assert_eq!(image_type(&png(600, 900, &[idat, actl])), Some("png"));
        let torn = [b"\x89PNG\r\n\x1a\n".as_slice(), &[0xFF; 4], b"IHDR"].concat();
        assert_eq!(image_type(&torn), None);

        let key_frame = [0, 0, 0, 0x9D, 0x01, 0x2A, 0x58, 0x02, 0x84, 0x03];
        assert_eq!(image_type(&webp(b"VP8 ", &key_frame)), Some("webp"));
        assert_eq!(image_type(&webp(b"VP8 ", &[0; 10])), None);
        // 600 × 900: 14 bits of width − 1, then 14 bits of height − 1.
        let sides = (599u32 | 899 << 14).to_le_bytes();
        assert_eq!(
            image_type(&webp(b"VP8L", &[&[0x2F], &sides[..]].concat())),
            Some("webp")
        );
        let canvas = |flags: u8| webp(b"VP8X", &[flags, 0, 0, 0, 0x57, 0x02, 0, 0x83, 0x03, 0]);
        // Alpha, EXIF and the like are not animation.
        assert_eq!(image_type(&canvas(0x10 | 0x08)), Some("webp"));
        assert_eq!(image_type(&canvas(0x02)), None);
        assert_eq!(image_type(&canvas(0x12)), None);

        // A segment before the frame header is skipped.
        let jpeg = b"\xFF\xD8\xFF\xE0\x00\x04\x00\x00\xFF\xC2\x00\x11\x08\x03\x84\x02\x58";
        assert_eq!(image_type(jpeg), Some("jpeg"));
        assert_eq!(image_type(&[0xFF, 0xD8, 0xFF, 0xE0]), None);
        assert_eq!(image_type(b"\xFF\xD8\xFF\xDA\x00\x02"), None);
        for other in [
            &b"GIF89a"[..],
            b"<svg xmlns='http://www.w3.org/2000/svg'/>",
            b"<?xml",
            b"BM",
            b"",
        ] {
            assert_eq!(image_type(other), None);
        }
    }

    /// A few bytes may say a huge picture: more than 4096 px on a side or
    /// 16 Mpx, or no pixels at all, is refused.
    #[test]
    fn a_picture_too_large_in_pixels_is_refused() {
        let idat = [block(b"IDAT", &[0])];
        assert_eq!(image_type(&png(4096, 3906, &idat)), Some("png"));
        assert_eq!(image_type(&png(4096, 3907, &idat)), None);
        assert_eq!(image_type(&png(4097, 1, &idat)), None);
        assert_eq!(image_type(&png(0, 10, &idat)), None);
        let sides = (16383u32 | 16383 << 14).to_le_bytes();
        assert_eq!(
            image_type(&webp(b"VP8L", &[&[0x2F], &sides[..]].concat())),
            None
        );
        let jpeg = b"\xFF\xD8\xFF\xC0\x00\x11\x08\xFF\xFF\xFF\xFF";
        assert_eq!(image_type(jpeg), None);
    }
}
