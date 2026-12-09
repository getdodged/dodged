//! PAA textures of the original game: the header with its mips, the
//! conversion to DZTX and the terrain atlas DZSA built from PAA tiles.

use anyhow::{bail, ensure, Context, Result};

use super::decompression::{lzo1x_decompress_known, lzss_decompress};
use super::TerrainTask;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaaFmt {
    Dxt1,
    Dxt3,
    Dxt5,
    Argb4444,
    Argb1555,
    Argb8888,
    Ai88,
}

impl PaaFmt {
    fn from_magic(magic: u16) -> Option<Self> {
        match magic {
            0xFF01 => Some(Self::Dxt1),
            0xFF03 => Some(Self::Dxt3),
            0xFF05 => Some(Self::Dxt5),
            0x4444 => Some(Self::Argb4444),
            0x1555 => Some(Self::Argb1555),
            0x8888 => Some(Self::Argb8888),
            0x8080 => Some(Self::Ai88),
            _ => None,
        }
    }

    fn block_bytes(self) -> Option<usize> {
        match self {
            Self::Dxt1 => Some(8),
            Self::Dxt3 | Self::Dxt5 => Some(16),
            _ => None,
        }
    }

    fn bpp(self) -> usize {
        match self {
            Self::Argb8888 => 4,
            _ => 2,
        }
    }

    fn mip_size(self, w: usize, h: usize) -> usize {
        if let Some(bb) = self.block_bytes() {
            1.max((w + 3) / 4) * 1.max((h + 3) / 4) * bb
        } else {
            w * h * self.bpp()
        }
    }

    fn unity_fmt(self) -> u32 {
        match self {
            Self::Dxt1 => 0,
            Self::Dxt5 => 1,
            Self::Dxt3 => 3,
            _ => 2,
        }
    }
}

fn to_rgba(fmt: PaaFmt, raw: &[u8], out: &mut Vec<u8>) -> Result<()> {
    match fmt {
        PaaFmt::Argb8888 => {
            for px in raw.chunks_exact(4) {
                out.extend_from_slice(&[px[2], px[1], px[0], px[3]]);
            }
        }
        PaaFmt::Argb4444 => {
            for px in raw.chunks_exact(2) {
                let v = u16::from_le_bytes([px[0], px[1]]);
                let r = (((v >> 8) & 15) * 17) as u8;
                let g = (((v >> 4) & 15) * 17) as u8;
                let b = ((v & 15) * 17) as u8;
                let a = (((v >> 12) & 15) * 17) as u8;
                out.extend_from_slice(&[r, g, b, a]);
            }
        }
        PaaFmt::Argb1555 => {
            for px in raw.chunks_exact(2) {
                let v = u16::from_le_bytes([px[0], px[1]]) as u32;
                let r = (((v >> 10) & 31) * 255 / 31) as u8;
                let g = (((v >> 5) & 31) * 255 / 31) as u8;
                let b = ((v & 31) * 255 / 31) as u8;
                let a = ((v >> 15) * 255) as u8;
                out.extend_from_slice(&[r, g, b, a]);
            }
        }
        PaaFmt::Ai88 => {
            for px in raw.chunks_exact(2) {
                let i = px[0];
                let al = px[1];
                out.extend_from_slice(&[i, i, i, al]);
            }
        }
        _ => bail!("not a non-DXT format"),
    }
    Ok(())
}

struct PaaHeader {
    fmt: PaaFmt,
    mips: Vec<(u16, u16, bool, usize, usize)>, // (w, h, lzo, offset, size)
}

fn parse_paa_header(data: &[u8]) -> Result<PaaHeader> {
    ensure!(data.len() >= 4, "PAA too short");
    let magic = u16::from_le_bytes([data[0], data[1]]);
    let fmt = PaaFmt::from_magic(magic).context("unsupported PAA magic")?;
    let mut p = 2usize;
    while p + 4 <= data.len() && &data[p..p + 4] == b"GGAT" {
        ensure!(p + 12 <= data.len(), "truncated PAA GGAT tag");
        let ln = u32::from_le_bytes(data[p + 8..p + 12].try_into().unwrap()) as usize;
        ensure!(p + 12 + ln <= data.len(), "truncated PAA GGAT payload");
        p += 12 + ln;
    }
    ensure!(p + 2 <= data.len(), "truncated PAA palette");
    let pal = u16::from_le_bytes([data[p], data[p + 1]]) as usize;
    p += 2 + pal * 3;
    ensure!(p <= data.len(), "truncated PAA palette data");
    let mut mips = Vec::with_capacity(14);
    while p + 2 <= data.len() {
        let w_raw = u16::from_le_bytes([data[p], data[p + 1]]);
        if w_raw == 0 {
            break;
        }
        ensure!(p + 7 <= data.len(), "truncated PAA mip header");
        let h = u16::from_le_bytes([data[p + 2], data[p + 3]]);
        let size =
            (data[p + 4] as usize) | ((data[p + 5] as usize) << 8) | ((data[p + 6] as usize) << 16);
        p += 7;
        ensure!(p + size <= data.len(), "truncated PAA mip payload");
        let lzo = (w_raw & 0x8000) != 0;
        let w = w_raw & 0x7FFF;
        mips.push((w, h, lzo, p, size));
        p += size;
    }
    ensure!(!mips.is_empty(), "PAA has no mipmaps");
    Ok(PaaHeader { fmt, mips })
}

pub(super) fn decode_paa_to_dztx(data: &[u8], first_mip: u8) -> Result<Vec<u8>> {
    let hdr = parse_paa_header(data)?;
    let first = (first_mip as usize).min(hdr.mips.len() - 1);
    let mips = &hdr.mips[first..];
    let (w0, h0, _, _, _) = mips[0];
    let unity_fmt = hdr.fmt.unity_fmt();
    let total_payload: usize = mips
        .iter()
        .map(|&(w, h, _, _, _)| {
            if hdr.fmt.block_bytes().is_some() {
                hdr.fmt.mip_size(w as usize, h as usize)
            } else {
                (w as usize) * (h as usize) * 4
            }
        })
        .sum();
    let mut out = Vec::with_capacity(20 + total_payload);
    out.extend_from_slice(b"DZTX");
    out.extend_from_slice(&unity_fmt.to_le_bytes());
    out.extend_from_slice(&(w0 as u32).to_le_bytes());
    out.extend_from_slice(&(h0 as u32).to_le_bytes());
    out.extend_from_slice(&(mips.len() as u32).to_le_bytes());
    for &(w, h, lzo, off, size) in mips {
        let blob = &data[off..off + size];
        let want = hdr.fmt.mip_size(w as usize, h as usize);
        if hdr.fmt.block_bytes().is_some() {
            if lzo {
                let dec = lzo1x_decompress_known(blob, want)?;
                out.extend_from_slice(&dec);
            } else {
                ensure!(blob.len() == want, "uncompressed DXT mip size mismatch");
                out.extend_from_slice(blob);
            }
        } else {
            let raw = if size == want {
                blob.to_vec()
            } else {
                lzss_decompress(blob, want)?
            };
            to_rgba(hdr.fmt, &raw, &mut out)?;
        }
    }
    Ok(out)
}

pub(super) fn build_terrain_dza(pbo_data: &[u8], task: &TerrainTask) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(task.expected_size as usize);
    out.extend_from_slice(b"DZSA");
    out.extend_from_slice(&task.tiles_x.to_le_bytes());
    out.extend_from_slice(&task.tiles_z.to_le_bytes());
    out.extend_from_slice(&512u32.to_le_bytes());
    out.extend_from_slice(&512u32.to_le_bytes());
    out.extend_from_slice(&task.mip_count.to_le_bytes());
    out.extend_from_slice(&task.fmt_code.to_le_bytes());
    for &(off, size) in &task.tiles {
        let start = off as usize;
        let end = start + size as usize;
        ensure!(end <= pbo_data.len(), "terrain tile out of PBO bounds");
        let paa_slice = &pbo_data[start..end];
        let hdr = parse_paa_header(paa_slice)?;
        for &(w, h, lzo, moff, msize) in &hdr.mips {
            let blob = &paa_slice[moff..moff + msize];
            let want = hdr.fmt.mip_size(w as usize, h as usize);
            if lzo {
                let dec = lzo1x_decompress_known(blob, want)?;
                out.extend_from_slice(&dec);
            } else {
                ensure!(blob.len() == want, "terrain mip size mismatch");
                out.extend_from_slice(blob);
            }
        }
    }
    Ok(out)
}
