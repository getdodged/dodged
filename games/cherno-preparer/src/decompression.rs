//! Decompressors of the original formats: LZO1X with a known output size
//! and LZSS. An input overrun or an output that differs from the declared
//! size is an error.

use anyhow::{ensure, Result};

fn lzo_copy(out: &mut Vec<u8>, dist: usize, len: usize) -> Result<()> {
    ensure!(
        dist > 0 && dist <= out.len(),
        "LZO lookbehind out of bounds"
    );
    let start = out.len() - dist;
    if dist >= len {
        out.extend_from_within(start..start + len);
    } else {
        for i in 0..len {
            let b = out[start + i];
            out.push(b);
        }
    }
    Ok(())
}

pub fn lzo1x_decompress_known(src: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(expected);
    let n = src.len();
    let mut ip = 0usize;

    #[derive(Clone, Copy)]
    enum State {
        Loop,
        FirstLiteralRun,
        Match,
        MatchDone,
        MatchNext,
    }

    ensure!(ip < n, "empty LZO input");
    let mut t = src[ip] as usize;
    let mut state = if t > 17 {
        ip += 1;
        t -= 17;
        if t < 4 {
            State::MatchNext
        } else {
            ensure!(ip + t <= n, "LZO input overrun");
            out.extend_from_slice(&src[ip..ip + t]);
            ip += t;
            State::FirstLiteralRun
        }
    } else {
        State::Loop
    };

    loop {
        match state {
            State::Loop => {
                ensure!(ip < n, "LZO input overrun");
                t = src[ip] as usize;
                ip += 1;
                if t >= 16 {
                    state = State::Match;
                } else {
                    if t == 0 {
                        while ip < n && src[ip] == 0 {
                            t += 255;
                            ip += 1;
                        }
                        ensure!(ip < n, "LZO input overrun");
                        t += 15 + src[ip] as usize;
                        ip += 1;
                    }
                    t += 3;
                    ensure!(ip + t <= n, "LZO input overrun");
                    out.extend_from_slice(&src[ip..ip + t]);
                    ip += t;
                    state = State::FirstLiteralRun;
                }
            }
            State::FirstLiteralRun => {
                ensure!(ip < n, "LZO input overrun");
                t = src[ip] as usize;
                ip += 1;
                if t >= 16 {
                    state = State::Match;
                } else {
                    ensure!(ip < n, "LZO input overrun");
                    let dist = 1 + 0x0800 + (t >> 2) + ((src[ip] as usize) << 2);
                    ip += 1;
                    lzo_copy(&mut out, dist, 3)?;
                    state = State::MatchDone;
                }
            }
            State::Match => {
                if t >= 64 {
                    ensure!(ip < n, "LZO input overrun");
                    let dist = 1 + ((t >> 2) & 7) + ((src[ip] as usize) << 3);
                    ip += 1;
                    lzo_copy(&mut out, dist, (t >> 5) - 1 + 2)?;
                } else if t >= 32 {
                    t &= 31;
                    if t == 0 {
                        while ip < n && src[ip] == 0 {
                            t += 255;
                            ip += 1;
                        }
                        ensure!(ip < n, "LZO input overrun");
                        t += 31 + src[ip] as usize;
                        ip += 1;
                    }
                    ensure!(ip + 2 <= n, "LZO input overrun");
                    let dist = 1 + (((src[ip] as usize) | ((src[ip + 1] as usize) << 8)) >> 2);
                    ip += 2;
                    lzo_copy(&mut out, dist, t + 2)?;
                } else if t >= 16 {
                    let base = (t & 8) << 11;
                    t &= 7;
                    if t == 0 {
                        while ip < n && src[ip] == 0 {
                            t += 255;
                            ip += 1;
                        }
                        ensure!(ip < n, "LZO input overrun");
                        t += 7 + src[ip] as usize;
                        ip += 1;
                    }
                    ensure!(ip + 2 <= n, "LZO input overrun");
                    let d = ((src[ip] as usize) | ((src[ip + 1] as usize) << 8)) >> 2;
                    ip += 2;
                    if base + d == 0 {
                        break;
                    }
                    let dist = base + d + 0x4000;
                    lzo_copy(&mut out, dist, t + 2)?;
                } else {
                    ensure!(ip < n, "LZO input overrun");
                    let dist = 1 + (t >> 2) + ((src[ip] as usize) << 2);
                    ip += 1;
                    lzo_copy(&mut out, dist, 2)?;
                }
                state = State::MatchDone;
            }
            State::MatchDone => {
                ensure!(ip >= 2, "LZO invalid state");
                t = (src[ip - 2] & 3) as usize;
                ensure!(out.len() <= expected, "LZO output exceeds expected size");
                if t == 0 {
                    state = State::Loop;
                } else {
                    state = State::MatchNext;
                }
            }
            State::MatchNext => {
                ensure!(ip + t < n, "LZO input overrun");
                out.extend_from_slice(&src[ip..ip + t]);
                ip += t;
                t = src[ip] as usize;
                ip += 1;
                ensure!(out.len() <= expected, "LZO output exceeds expected size");
                state = State::Match;
            }
        }
    }
    ensure!(
        out.len() == expected,
        "LZO size mismatch: got {}, expected {}",
        out.len(),
        expected
    );
    Ok(out)
}

pub(super) fn lzss_decompress(src: &[u8], out_size: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(out_size);
    let mut i = 0usize;
    let n = src.len();
    while out.len() < out_size && i < n {
        let flags = src[i];
        i += 1;
        for bit in 0..8 {
            if out.len() >= out_size || i >= n {
                break;
            }
            if (flags & (1 << bit)) != 0 {
                out.push(src[i]);
                i += 1;
            } else {
                ensure!(i + 2 <= n, "LZSS input overrun");
                let b1 = src[i] as usize;
                let b2 = src[i + 1] as usize;
                i += 2;
                let rpos = b1 | ((b2 & 0xF0) << 4);
                let rlen = (b2 & 0x0F) + 3;
                let start = out.len() as isize - rpos as isize;
                for k in 0..rlen {
                    let j = start + k as isize;
                    let b = if j >= 0 { out[j as usize] } else { 0x20 };
                    out.push(b);
                }
            }
        }
    }
    out.truncate(out_size);
    ensure!(out.len() == out_size, "LZSS truncated output");
    Ok(out)
}
