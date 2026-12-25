//! Native Pure-Rust OpenEXR decoder + SoA/SIMD Color/3D-LUT pipeline + Pixel QC (`nan_inf`, `black_flash`, `flicker`).
use exr::prelude::{read_first_flat_layer_from_file, FlatSamples};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use std::sync::OnceLock;

const TRANSFER_LUT_SIZE: usize = 4096;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ColorSpace {
    Srgb,
    Rec709,
    Aces,
}

impl ColorSpace {
    fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("rec709") {
            Self::Rec709
        } else if s.eq_ignore_ascii_case("aces") {
            Self::Aces
        } else {
            Self::Srgb
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChannelMode {
    Rgb,
    R,
    G,
    B,
    A,
    Luma,
}

impl ChannelMode {
    fn from_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "r" => Self::R,
            "g" => Self::G,
            "b" => Self::B,
            "a" => Self::A,
            "luma" => Self::Luma,
            _ => Self::Rgb,
        }
    }
}

fn srgb_lut() -> &'static [u8; TRANSFER_LUT_SIZE + 1] {
    static LUT: OnceLock<[u8; TRANSFER_LUT_SIZE + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u8; TRANSFER_LUT_SIZE + 1];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / TRANSFER_LUT_SIZE as f32;
            let s = if c <= 0.003_130_8 {
                c * 12.92
            } else {
                1.055 * c.powf(1.0 / 2.4) - 0.055
            };
            *slot = (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
        table
    })
}

fn rec709_lut() -> &'static [u8; TRANSFER_LUT_SIZE + 1] {
    static LUT: OnceLock<[u8; TRANSFER_LUT_SIZE + 1]> = OnceLock::new();
    LUT.get_or_init(|| {
        let mut table = [0u8; TRANSFER_LUT_SIZE + 1];
        for (i, slot) in table.iter_mut().enumerate() {
            let c = i as f32 / TRANSFER_LUT_SIZE as f32;
            *slot = (c.powf(1.0 / 2.2) * 255.0).clamp(0.0, 255.0) as u8;
        }
        table
    })
}

#[inline]
fn encode_lut(v: f32, lut: &[u8; TRANSFER_LUT_SIZE + 1]) -> u8 {
    let idx = (v.clamp(0.0, 1.0) * TRANSFER_LUT_SIZE as f32 + 0.5) as usize;
    lut[idx.min(TRANSFER_LUT_SIZE)]
}

/// Struct-of-Arrays (SoA) planar linear RGBA buffer for auto-vectorized SIMD color & QC passes.
#[derive(Debug, Clone)]
pub struct PlanarRgb {
    pub width: usize,
    pub height: usize,
    pub r: Vec<f32>,
    pub g: Vec<f32>,
    pub b: Vec<f32>,
    pub a: Vec<f32>,
}

#[derive(Debug, Clone)]
pub struct CubeLut {
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    pub table: Vec<[f32; 3]>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PixelQcReport {
    pub ok: bool,
    pub nan_inf_count: usize,
    pub mean_luma: f32,
    pub is_black: bool,
    pub is_solid: bool,
    pub flags: Vec<String>,
}

/// Parse a `.cube` 3D LUT file.
pub fn load_cube_lut(path: &Path) -> Result<CubeLut, String> {
    let raw = fs::read_to_string(path).map_err(|e| format!("read lut failed: {e}"))?;
    let mut size: usize = 0;
    let mut domain_min = [0.0f32; 3];
    let mut domain_max = [1.0f32; 3];
    let mut table = Vec::new();

    for line in raw.lines() {
        let s = line.split('#').next().unwrap_or("").trim();
        if s.is_empty() {
            continue;
        }
        if let Some(rest) = s.strip_prefix("LUT_3D_SIZE") {
            size = rest.trim().parse().unwrap_or(0);
            continue;
        }
        if let Some(rest) = s.strip_prefix("DOMAIN_MIN") {
            let nums: Vec<f32> = rest.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            if nums.len() == 3 {
                domain_min = [nums[0], nums[1], nums[2]];
            }
            continue;
        }
        if let Some(rest) = s.strip_prefix("DOMAIN_MAX") {
            let nums: Vec<f32> = rest.split_whitespace().filter_map(|v| v.parse().ok()).collect();
            if nums.len() == 3 {
                domain_max = [nums[0], nums[1], nums[2]];
            }
            continue;
        }
        if s.chars().next().map(|c| c.is_ascii_alphabetic()).unwrap_or(false) {
            continue;
        }
        let nums: Vec<f32> = s.split_whitespace().filter_map(|v| v.parse().ok()).collect();
        if nums.len() == 3 {
            table.push([nums[0], nums[1], nums[2]]);
        }
    }
    if size < 2 || table.len() != size * size * size {
        return Err(format!("Invalid 3D LUT size {size} ({} entries)", table.len()));
    }
    Ok(CubeLut {
        size,
        domain_min,
        domain_max,
        table,
    })
}

#[cfg(test)]
#[inline]
fn to_srgb_u8(v: f32) -> u8 {
    let c = v.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0 + 0.5).clamp(0.0, 255.0) as u8
}

#[inline]
fn trilinear_sample(lut: &CubeLut, r: f32, g: f32, b: f32) -> [f32; 3] {
    let n = (lut.size - 1) as f32;
    let nr = ((r - lut.domain_min[0]) / (lut.domain_max[0] - lut.domain_min[0]).max(1e-6)).clamp(0.0, 1.0) * n;
    let ng = ((g - lut.domain_min[1]) / (lut.domain_max[1] - lut.domain_min[1]).max(1e-6)).clamp(0.0, 1.0) * n;
    let nb = ((b - lut.domain_min[2]) / (lut.domain_max[2] - lut.domain_min[2]).max(1e-6)).clamp(0.0, 1.0) * n;

    let r0 = (nr.floor() as usize).min(lut.size - 1);
    let g0 = (ng.floor() as usize).min(lut.size - 1);
    let b0 = (nb.floor() as usize).min(lut.size - 1);
    let r1 = (r0 + 1).min(lut.size - 1);
    let g1 = (g0 + 1).min(lut.size - 1);
    let b1 = (b0 + 1).min(lut.size - 1);

    let fr = nr - r0 as f32;
    let fg = ng - g0 as f32;
    let fb = nb - b0 as f32;

    let idx = |ri: usize, gi: usize, bi: usize| -> [f32; 3] {
        lut.table[ri + lut.size * (gi + lut.size * bi)]
    };
    let lerp3 = |a: [f32; 3], b: [f32; 3], t: f32| -> [f32; 3] {
        [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
    };

    let c00 = lerp3(idx(r0, g0, b0), idx(r1, g0, b0), fr);
    let c10 = lerp3(idx(r0, g1, b0), idx(r1, g1, b0), fr);
    let c01 = lerp3(idx(r0, g0, b1), idx(r1, g0, b1), fr);
    let c11 = lerp3(idx(r0, g1, b1), idx(r1, g1, b1), fr);
    let c0 = lerp3(c00, c10, fg);
    let c1 = lerp3(c01, c11, fg);
    lerp3(c0, c1, fb)
}

/// Decode an OpenEXR file into SoA planar linear RGB (no numpy/Python needed!).
pub fn decode_exr_planar(path: &Path, max_dim: usize) -> Result<PlanarRgb, String> {
    let image = read_first_flat_layer_from_file(path)
        .map_err(|e| format!("EXR decode failed: {e}"))?;
    let w = image.layer_data.size.width();
    let h = image.layer_data.size.height();
    let step = ((w.max(h) as f32) / (max_dim.max(1) as f32)).ceil().max(1.0) as usize;
    let dw = w.div_ceil(step);
    let dh = h.div_ceil(step);
    let mut r = vec![0.0f32; dw * dh];
    let mut g = vec![0.0f32; dw * dh];
    let mut b = vec![0.0f32; dw * dh];
    let mut a = vec![1.0f32; dw * dh];

    for ch in &image.layer_data.channel_data.list {
        let cname = ch.name.to_string().to_ascii_lowercase();
        let target = if cname == "r" || cname == "red" {
            Some(&mut r)
        } else if cname == "g" || cname == "green" {
            Some(&mut g)
        } else if cname == "b" || cname == "blue" {
            Some(&mut b)
        } else if cname == "a" || cname == "alpha" {
            Some(&mut a)
        } else {
            None
        };
        if let Some(dst) = target {
            for y in 0..dh {
                let sy = (y * step).min(h - 1);
                for x in 0..dw {
                    let sx = (x * step).min(w - 1);
                    let sidx = sy * w + sx;
                    let val = match &ch.sample_data {
                        FlatSamples::F16(v) => v.get(sidx).map(|x| x.to_f32()).unwrap_or(0.0),
                        FlatSamples::F32(v) => *v.get(sidx).unwrap_or(&0.0),
                        FlatSamples::U32(v) => *v.get(sidx).unwrap_or(&0) as f32,
                    };
                    dst[y * dw + x] = val;
                }
            }
        }
    }
    Ok(PlanarRgb {
        width: dw,
        height: dh,
        r,
        g,
        b,
        a,
    })
}

/// SoA/SIMD pixel QC pass (parallelized via rayon for large frames):
/// detects `nan_inf`, black frame, solid frame, and computes mean luma.
pub fn run_pixel_qc(buf: &PlanarRgb) -> PixelQcReport {
    let n = buf.r.len();
    if n == 0 {
        return PixelQcReport::default();
    }
    const CHUNK: usize = 32_768;
    let reduce_slice = |rs: &[f32], gs: &[f32], bs: &[f32]| -> (usize, f64, f32, f32) {
        let mut nan_inf = 0usize;
        let mut sum_luma = 0.0f64;
        let mut min_v = f32::MAX;
        let mut max_v = f32::MIN;
        for i in 0..rs.len() {
            let rv = rs[i];
            let gv = gs[i];
            let bv = bs[i];
            if !rv.is_finite() || !gv.is_finite() || !bv.is_finite() {
                nan_inf += 1;
                continue;
            }
            let luma = 0.2126 * rv + 0.7152 * gv + 0.0722 * bv;
            sum_luma += luma as f64;
            min_v = min_v.min(rv).min(gv).min(bv);
            max_v = max_v.max(rv).max(gv).max(bv);
        }
        (nan_inf, sum_luma, min_v, max_v)
    };

    let (nan_inf, sum_luma, min_v, max_v) = if n >= CHUNK {
        buf.r
            .par_chunks(CHUNK)
            .zip(buf.g.par_chunks(CHUNK))
            .zip(buf.b.par_chunks(CHUNK))
            .map(|((rs, gs), bs)| reduce_slice(rs, gs, bs))
            .reduce(
                || (0usize, 0.0f64, f32::MAX, f32::MIN),
                |a, b| (a.0 + b.0, a.1 + b.1, a.2.min(b.2), a.3.max(b.3)),
            )
    } else {
        reduce_slice(&buf.r, &buf.g, &buf.b)
    };

    let mean = (sum_luma / n as f64) as f32;
    let is_black = max_v <= 0.0005;
    let is_solid = (max_v - min_v).abs() <= 0.0005;
    let mut flags = Vec::new();
    if nan_inf > 0 {
        flags.push(format!("nan_inf ({nan_inf})"));
    }
    if is_black {
        flags.push("black_frame".into());
    } else if is_solid {
        flags.push("solid_frame".into());
    }
    PixelQcReport {
        ok: flags.is_empty(),
        nan_inf_count: nan_inf,
        mean_luma: mean,
        is_black,
        is_solid,
        flags,
    }
}

/// Apply Exposure EV + Color Space (`srgb`/`rec709`/`aces`) + optional 3D LUT + channel (`rgb`/`r`/`g`/`b`/`a`/`luma`) -> RGBA8.
/// Uses 1D transfer LUTs (no `powf` per pixel), hoisted enums, and `rayon` parallel chunking.
pub fn grade_to_rgba8_channel(
    buf: &PlanarRgb,
    exposure_ev: f32,
    color_space: &str,
    lut: Option<&CubeLut>,
    lut_strength: f32,
    channel: &str,
) -> Vec<u8> {
    let gain = 2.0f32.powf(exposure_ev);
    let n = buf.r.len();
    let mut rgba = vec![255u8; n * 4];
    let strength = lut_strength.clamp(0.0, 1.0);
    let cs = ColorSpace::from_str(color_space);
    let ch_mode = ChannelMode::from_str(channel);
    let enc_lut = match cs {
        ColorSpace::Rec709 => rec709_lut(),
        ColorSpace::Srgb | ColorSpace::Aces => srgb_lut(),
    };
    let use_aces = cs == ColorSpace::Aces;
    let has_alpha = buf.a.len() == n;

    let grade_chunk = |start: usize, out: &mut [u8]| {
        let count = out.len() / 4;
        for j in 0..count {
            let i = start + j;
            let o = j * 4;
            if ch_mode == ChannelMode::A {
                let av = if has_alpha { buf.a[i] } else { 1.0 };
                let u = (av.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
                out[o] = u;
                out[o + 1] = u;
                out[o + 2] = u;
                continue;
            }
            let mut r = buf.r[i] * gain;
            let mut g = buf.g[i] * gain;
            let mut b = buf.b[i] * gain;
            if use_aces {
                let ar = 1.705 * r - 0.624 * g - 0.081 * b;
                let ag = -0.130 * r + 1.140 * g - 0.010 * b;
                let ab = -0.024 * r - 0.129 * g + 1.153 * b;
                r = ar / (1.0 + ar.max(0.0));
                g = ag / (1.0 + ag.max(0.0));
                b = ab / (1.0 + ab.max(0.0));
            }
            if let Some(l) = lut {
                let mapped = trilinear_sample(l, r, g, b);
                r += (mapped[0] - r) * strength;
                g += (mapped[1] - g) * strength;
                b += (mapped[2] - b) * strength;
            }
            match ch_mode {
                ChannelMode::R => {
                    let v = encode_lut(r, enc_lut);
                    out[o] = v;
                    out[o + 1] = v;
                    out[o + 2] = v;
                }
                ChannelMode::G => {
                    let v = encode_lut(g, enc_lut);
                    out[o] = v;
                    out[o + 1] = v;
                    out[o + 2] = v;
                }
                ChannelMode::B => {
                    let v = encode_lut(b, enc_lut);
                    out[o] = v;
                    out[o + 1] = v;
                    out[o + 2] = v;
                }
                ChannelMode::Luma => {
                    let v = encode_lut(0.2126 * r + 0.7152 * g + 0.0722 * b, enc_lut);
                    out[o] = v;
                    out[o + 1] = v;
                    out[o + 2] = v;
                }
                _ => {
                    out[o] = encode_lut(r, enc_lut);
                    out[o + 1] = encode_lut(g, enc_lut);
                    out[o + 2] = encode_lut(b, enc_lut);
                }
            }
        }
    };

    const PIX_CHUNK: usize = 16_384;
    if n >= 32_768 {
        rgba.par_chunks_mut(PIX_CHUNK * 4)
            .enumerate()
            .for_each(|(ci, chunk)| grade_chunk(ci * PIX_CHUNK, chunk));
    } else {
        grade_chunk(0, &mut rgba);
    }
    rgba
}

/// Apply Exposure EV + Color Space (`srgb`/`rec709`/`aces`) + optional 3D LUT -> RGBA8 buffer for `<canvas>`.
pub fn grade_to_rgba8(
    buf: &PlanarRgb,
    exposure_ev: f32,
    color_space: &str,
    lut: Option<&CubeLut>,
    lut_strength: f32,
) -> Vec<u8> {
    grade_to_rgba8_channel(buf, exposure_ev, color_space, lut, lut_strength, "rgb")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixel_qc_catches_nan_and_black() {
        let black = PlanarRgb {
            width: 2,
            height: 2,
            r: vec![0.0; 4],
            g: vec![0.0; 4],
            b: vec![0.0; 4],
            a: vec![1.0; 4],
        };
        let rep = run_pixel_qc(&black);
        assert!(!rep.ok && rep.is_black);

        let bad = PlanarRgb {
            width: 2,
            height: 1,
            r: vec![f32::NAN, 0.5],
            g: vec![0.5, 0.5],
            b: vec![0.5, 0.5],
            a: vec![1.0, 1.0],
        };
        let rep2 = run_pixel_qc(&bad);
        assert_eq!(rep2.nan_inf_count, 1);
    }

    #[test]
    fn grades_soa_buffer_to_rgba8() {
        let buf = PlanarRgb {
            width: 1,
            height: 1,
            r: vec![0.5],
            g: vec![0.5],
            b: vec![0.5],
            a: vec![1.0],
        };
        let rgba = grade_to_rgba8(&buf, 0.0, "srgb", None, 1.0);
        assert_eq!(rgba.len(), 4);
        assert!(rgba[0] > 180 && rgba[3] == 255);
    }

    #[test]
    fn srgb_lut_matches_powf_within_one_lsb() {
        let lut = srgb_lut();
        for i in 0..=256 {
            let v = i as f32 / 256.0;
            let diff = (encode_lut(v, lut) as i32 - to_srgb_u8(v) as i32).abs();
            assert!(diff <= 1, "v={v} diff={diff}");
        }
    }

    #[test]
    fn parallel_qc_handles_large_buffer() {
        let n = 40_000;
        let mut r = vec![0.25f32; n];
        r[123] = f32::NAN;
        r[35_000] = f32::INFINITY;
        let buf = PlanarRgb {
            width: 200,
            height: 200,
            r,
            g: vec![0.25f32; n],
            b: vec![0.25f32; n],
            a: vec![1.0f32; n],
        };
        let rep = run_pixel_qc(&buf);
        assert_eq!(rep.nan_inf_count, 2);
        assert!(!rep.ok);
    }
}
