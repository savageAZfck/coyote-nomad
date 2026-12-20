// GRID-REV HQ demo: graphics core (pure Rust, std only).
// Logical design space is 1920x1080. Frames render natively at any size
// (3840x2160 for the 4K60 cut, 1920x1080 for the standard cut).
// All primitives are analytically antialiased in device pixels.
#![allow(dead_code)]

use std::f32::consts::TAU;

pub type Col = [f32; 3];

#[inline]
pub fn clamp01(x: f32) -> f32 {
    x.max(0.0).min(1.0)
}

#[inline]
pub fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp01((x - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

#[inline]
pub fn lerp3(a: Col, b: Col, t: f32) -> Col {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

#[inline]
pub fn mulc(a: Col, k: f32) -> Col {
    [a[0] * k, a[1] * k, a[2] * k]
}

#[inline]
pub fn ease_out_cubic(t: f32) -> f32 {
    let u = 1.0 - clamp01(t);
    1.0 - u * u * u
}

#[inline]
pub fn ease_in_out(t: f32) -> f32 {
    let u = clamp01(t);
    u * u * (3.0 - 2.0 * u)
}

#[inline]
pub fn ease_out_back(t: f32) -> f32 {
    let t = clamp01(t);
    let c1 = 1.70158f32;
    let c3 = c1 + 1.0;
    1.0 + c3 * (t - 1.0).powi(3) + c1 * (t - 1.0).powi(2)
}

#[inline]
pub fn pulse(t: f32, hz: f32) -> f32 {
    0.5 + 0.5 * (t * hz * TAU).sin()
}

// ------------------------------------------------------------------ fonts

pub struct FontLevel {
    pub em: f32,
    pub cell: usize,
    pub bmp: Vec<u8>,
}

pub struct Font {
    pub levels: Vec<FontLevel>,
    pub adv: Vec<f32>,
    pub pad_x_em: f32,
    pub baseline_top_em: f32,
    pub ascent_em: f32,
    pub descent_em: f32,
}

fn rd_u32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn rd_f32(b: &[u8], o: usize) -> f32 {
    f32::from_bits(rd_u32(b, o))
}

impl Font {
    pub fn load(path: &str) -> Font {
        let data = std::fs::read(path).unwrap_or_else(|e| panic!("read font {}: {}", path, e));
        assert!(&data[0..4] == b"ORF1", "bad font atlas magic: {}", path);
        let cell = rd_u32(&data, 4) as usize;
        let em = rd_u32(&data, 8) as f32;
        let _first = rd_u32(&data, 12);
        let count = rd_u32(&data, 16) as usize;
        let pad_x = rd_f32(&data, 20);
        let baseline_top = rd_f32(&data, 24);
        let ascent = rd_f32(&data, 28);
        let descent = rd_f32(&data, 32);
        let adv_off = 36;
        let mut adv = Vec::with_capacity(count);
        for i in 0..count {
            adv.push(rd_f32(&data, adv_off + i * 4) / em);
        }
        let bmp_off = adv_off + count * 4;
        let mut levels = Vec::new();
        let mut cur_cell = cell;
        let mut cur_em = em;
        let mut cur: Vec<u8> = data[bmp_off..bmp_off + count * cell * cell].to_vec();
        levels.push(FontLevel { em: cur_em, cell: cur_cell, bmp: cur.clone() });
        // Box-filtered mip chain for clean small-size text.
        while cur_cell > 28 {
            let ncell = cur_cell / 2;
            let mut next = vec![0u8; count * ncell * ncell];
            for g in 0..count {
                let so = g * cur_cell * cur_cell;
                let doff = g * ncell * ncell;
                for y in 0..ncell {
                    for x in 0..ncell {
                        let a = cur[so + (y * 2) * cur_cell + x * 2] as u32;
                        let b = cur[so + (y * 2) * cur_cell + x * 2 + 1] as u32;
                        let c = cur[so + (y * 2 + 1) * cur_cell + x * 2] as u32;
                        let d = cur[so + (y * 2 + 1) * cur_cell + x * 2 + 1] as u32;
                        next[doff + y * ncell + x] = ((a + b + c + d + 2) / 4) as u8;
                    }
                }
            }
            cur_cell = ncell;
            cur_em *= 0.5;
            cur = next;
            levels.push(FontLevel { em: cur_em, cell: cur_cell, bmp: cur.clone() });
        }
        Font {
            levels,
            adv,
            pad_x_em: pad_x / em,
            baseline_top_em: baseline_top / em,
            ascent_em: ascent / em,
            descent_em: descent / em,
        }
    }

    pub fn adv_em(&self, ch: char) -> f32 {
        let c = ch as u32;
        if ch == ' ' {
            return 0.30;
        }
        if c < 32 || c > 126 {
            return self.adv[('?' as u32 - 32) as usize];
        }
        self.adv[(c - 32) as usize]
    }

    pub fn width(&self, size: f32, s: &str, spacing: f32) -> f32 {
        let mut w = 0.0;
        let mut n = 0usize;
        for ch in s.chars() {
            w += self.adv_em(ch) * size;
            n += 1;
        }
        if n > 1 {
            w += spacing * (n as f32 - 1.0);
        }
        w
    }
}

#[inline]
fn bilinear_at(data: &[u8], off: usize, cell: usize, sx: f32, sy: f32, maxc: f32) -> f32 {
    let x = (sx - 0.5).max(0.0).min(maxc);
    let y = (sy - 0.5).max(0.0).min(maxc);
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(cell - 1);
    let y1 = (y0 + 1).min(cell - 1);
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let p00 = data[off + y0 * cell + x0] as f32;
    let p10 = data[off + y0 * cell + x1] as f32;
    let p01 = data[off + y1 * cell + x0] as f32;
    let p11 = data[off + y1 * cell + x1] as f32;
    let a = p00 + (p10 - p00) * fx;
    let b = p01 + (p11 - p01) * fx;
    (a + (b - a) * fy) * (1.0 / 255.0)
}

#[derive(Clone, Copy)]
pub enum Align {
    Left,
    Center,
    Right,
}

// ------------------------------------------------------------------ canvas

pub struct Canvas {
    pub w: usize,
    pub h: usize,
    pub s: f32,
    pub px: Vec<f32>,
    pub clip: [i32; 4],
}

impl Canvas {
    pub fn new(w: usize, h: usize) -> Canvas {
        Canvas {
            w,
            h,
            s: w as f32 / 1920.0,
            px: vec![0.0; w * h * 3],
            clip: [0, 0, w as i32, h as i32],
        }
    }

    pub fn reset(&mut self, backdrop: &[f32]) {
        self.px.copy_from_slice(backdrop);
        self.clip = [0, 0, self.w as i32, self.h as i32];
    }

    pub fn set_clip(&mut self, x: f32, y: f32, w: f32, h: f32) {
        self.clip = [
            (x * self.s).floor().max(0.0) as i32,
            (y * self.s).floor().max(0.0) as i32,
            ((x + w) * self.s).ceil().min(self.w as f32) as i32,
            ((y + h) * self.s).ceil().min(self.h as f32) as i32,
        ];
    }

    pub fn reset_clip(&mut self) {
        self.clip = [0, 0, self.w as i32, self.h as i32];
    }

    #[inline]
    fn in_clip(&self, x: i32, y: i32) -> bool {
        x >= self.clip[0] && y >= self.clip[1] && x < self.clip[2] && y < self.clip[3]
    }

    #[inline]
    pub fn add_px(&mut self, x: i32, y: i32, col: Col, k: f32) {
        if !self.in_clip(x, y) {
            return;
        }
        let o = (y as usize * self.w + x as usize) * 3;
        self.px[o] += col[0] * k;
        self.px[o + 1] += col[1] * k;
        self.px[o + 2] += col[2] * k;
    }

    #[inline]
    pub fn blend_px(&mut self, x: i32, y: i32, col: Col, a: f32) {
        if !self.in_clip(x, y) {
            return;
        }
        let o = (y as usize * self.w + x as usize) * 3;
        let ia = 1.0 - a;
        self.px[o] = self.px[o] * ia + col[0] * a;
        self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
        self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, col: Col, alpha: f32) {
        if alpha <= 0.0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = self.s;
        let fx0 = x * s;
        let fy0 = y * s;
        let fx1 = (x + w) * s;
        let fy1 = (y + h) * s;
        let x0 = (fx0.floor() as i32).max(self.clip[0]);
        let y0 = (fy0.floor() as i32).max(self.clip[1]);
        let x1 = (fx1.ceil() as i32).min(self.clip[2]);
        let y1 = (fy1.ceil() as i32).min(self.clip[3]);
        let cw = self.w;
        for yy in y0..y1 {
            let covy = ((yy as f32 + 1.0).min(fy1) - (yy as f32).max(fy0)).max(0.0).min(1.0);
            if covy <= 0.0 {
                continue;
            }
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let covx = ((xx as f32 + 1.0).min(fx1) - (xx as f32).max(fx0)).max(0.0).min(1.0);
                let a = covx * covy * alpha;
                if a <= 0.0 {
                    continue;
                }
                let ia = 1.0 - a;
                let o = (row + xx as usize) * 3;
                self.px[o] = self.px[o] * ia + col[0] * a;
                self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
                self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
            }
        }
    }

    pub fn add_rect(&mut self, x: f32, y: f32, w: f32, h: f32, col: Col, k: f32) {
        if k <= 0.0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let s = self.s;
        let fx0 = x * s;
        let fy0 = y * s;
        let fx1 = (x + w) * s;
        let fy1 = (y + h) * s;
        let x0 = (fx0.floor() as i32).max(self.clip[0]);
        let y0 = (fy0.floor() as i32).max(self.clip[1]);
        let x1 = (fx1.ceil() as i32).min(self.clip[2]);
        let y1 = (fy1.ceil() as i32).min(self.clip[3]);
        let cw = self.w;
        for yy in y0..y1 {
            let covy = ((yy as f32 + 1.0).min(fy1) - (yy as f32).max(fy0)).max(0.0).min(1.0);
            if covy <= 0.0 {
                continue;
            }
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let covx = ((xx as f32 + 1.0).min(fx1) - (xx as f32).max(fx0)).max(0.0).min(1.0);
                let a = covx * covy * k;
                if a <= 0.0 {
                    continue;
                }
                let o = (row + xx as usize) * 3;
                self.px[o] += col[0] * a;
                self.px[o + 1] += col[1] * a;
                self.px[o + 2] += col[2] * a;
            }
        }
    }

    pub fn hline(&mut self, x: f32, y: f32, w: f32, th: f32, col: Col, alpha: f32) {
        self.fill_rect(x, y - th * 0.5, w, th, col, alpha);
    }

    fn rrect_loop(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, col: Col, mode: u8, param: f32, th: f32) {
        let s = self.s;
        let fx = x * s;
        let fy = y * s;
        let fw = w * s;
        let fh = h * s;
        let fr = (r * s).min(fw * 0.5).min(fh * 0.5);
        let cx = fx + fw * 0.5;
        let cy = fy + fh * 0.5;
        let hx = fw * 0.5;
        let hy = fh * 0.5;
        let pad = if mode == 1 { th * s * 0.5 + 2.0 } else { 2.0 };
        let x0 = ((fx - pad).floor() as i32).max(self.clip[0]);
        let y0 = ((fy - pad).floor() as i32).max(self.clip[1]);
        let x1 = ((fx + fw + pad).ceil() as i32).min(self.clip[2]);
        let y1 = ((fy + fh + pad).ceil() as i32).min(self.clip[3]);
        let qx_off = (hx - fr).max(0.0);
        let qy_off = (hy - fr).max(0.0);
        let cw = self.w;
        for yy in y0..y1 {
            let py = yy as f32 + 0.5 - cy;
            let qy = py.abs() - qy_off;
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let px = xx as f32 + 0.5 - cx;
                let qx = px.abs() - qx_off;
                let ax = qx.max(0.0);
                let ay = qy.max(0.0);
                let d = (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - fr;
                let o = (row + xx as usize) * 3;
                if mode == 0 {
                    let a = clamp01(0.5 - d) * param;
                    if a > 0.0 {
                        let ia = 1.0 - a;
                        self.px[o] = self.px[o] * ia + col[0] * a;
                        self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
                        self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
                    }
                } else if mode == 1 {
                    let dd = d.abs() - th * s * 0.5;
                    let cov = clamp01(0.5 - dd);
                    let a = cov * param;
                    if a > 0.0 {
                        self.px[o] += col[0] * a;
                        self.px[o + 1] += col[1] * a;
                        self.px[o + 2] += col[2] * a;
                    }
                } else {
                    let dd = d.abs() - hw_thick(th, s) * 0.5;
                    let cov = clamp01(0.5 - dd);
                    let a = cov * param;
                    if a > 0.0 {
                        let ia = 1.0 - a;
                        self.px[o] = self.px[o] * ia + col[0] * a;
                        self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
                        self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
                    }
                }
            }
        }
    }

    /// Alpha-blended rounded rectangle fill.
    pub fn rrect(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, col: Col, alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        self.rrect_loop(x, y, w, h, r, col, 0, alpha, 0.0);
    }

    /// Additive rounded stroke with a soft halo (for dark plates).
    pub fn rrect_stroke(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, th: f32, col: Col, k: f32) {
        if k <= 0.0 {
            return;
        }
        self.rrect_loop(x, y, w, h, r, col, 1, k, th);
    }

    /// Alpha-blended rounded stroke (for ink on paper).
    pub fn rrect_stroke_a(&mut self, x: f32, y: f32, w: f32, h: f32, r: f32, th: f32, col: Col, alpha: f32) {
        if alpha <= 0.0 {
            return;
        }
        self.rrect_loop(x, y, w, h, r, col, 2, alpha, th);
    }

    pub fn glow(&mut self, gx: f32, gy: f32, rad: f32, col: Col, k: f32) {
        if k <= 0.0 || rad <= 0.0 {
            return;
        }
        let s = self.s;
        let cx = gx * s;
        let cy = gy * s;
        let rr = rad * s;
        let x0 = ((cx - rr).floor() as i32).max(self.clip[0]);
        let y0 = ((cy - rr).floor() as i32).max(self.clip[1]);
        let x1 = ((cx + rr).ceil() as i32).min(self.clip[2]);
        let y1 = ((cy + rr).ceil() as i32).min(self.clip[3]);
        let inv = 1.0 / (rr * rr);
        let cw = self.w;
        for yy in y0..y1 {
            let dy = yy as f32 + 0.5 - cy;
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let dx = xx as f32 + 0.5 - cx;
                let t = 1.0 - (dx * dx + dy * dy) * inv;
                if t > 0.0 {
                    let a = k * t * t;
                    let o = (row + xx as usize) * 3;
                    self.px[o] += col[0] * a;
                    self.px[o + 1] += col[1] * a;
                    self.px[o + 2] += col[2] * a;
                }
            }
        }
    }

    /// Additive light dot with halo (for dark plates).
    pub fn dot(&mut self, x: f32, y: f32, rad: f32, col: Col, k: f32) {
        if k <= 0.0 {
            return;
        }
        self.glow(x, y, rad * 3.6, col, k * 0.26);
        let s = self.s;
        let cx = x * s;
        let cy = y * s;
        let rr = rad * s;
        let x0 = ((cx - rr - 2.0).floor() as i32).max(self.clip[0]);
        let y0 = ((cy - rr - 2.0).floor() as i32).max(self.clip[1]);
        let x1 = ((cx + rr + 2.0).ceil() as i32).min(self.clip[2]);
        let y1 = ((cy + rr + 2.0).ceil() as i32).min(self.clip[3]);
        let core = lerp3(col, [1.0, 1.0, 1.0], 0.42);
        let cw = self.w;
        for yy in y0..y1 {
            let dy = yy as f32 + 0.5 - cy;
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let dx = xx as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = clamp01(rr + 0.7 - d);
                if cov > 0.0 {
                    let a = cov * k;
                    let o = (row + xx as usize) * 3;
                    self.px[o] += core[0] * a;
                    self.px[o + 1] += core[1] * a;
                    self.px[o + 2] += core[2] * a;
                }
            }
        }
    }

    /// Alpha-blended filled disc.
    pub fn disc(&mut self, cx: f32, cy: f32, rad: f32, col: Col, alpha: f32) {
        if alpha <= 0.0 || rad <= 0.0 {
            return;
        }
        let s = self.s;
        let cxp = cx * s;
        let cyp = cy * s;
        let rr = rad * s;
        let x0 = ((cxp - rr - 2.0).floor() as i32).max(self.clip[0]);
        let y0 = ((cyp - rr - 2.0).floor() as i32).max(self.clip[1]);
        let x1 = ((cxp + rr + 2.0).ceil() as i32).min(self.clip[2]);
        let y1 = ((cyp + rr + 2.0).ceil() as i32).min(self.clip[3]);
        let cw = self.w;
        for yy in y0..y1 {
            let dy = yy as f32 + 0.5 - cyp;
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let dx = xx as f32 + 0.5 - cxp;
                let d = (dx * dx + dy * dy).sqrt();
                let cov = clamp01(rr + 0.6 - d);
                if cov > 0.0 {
                    let a = cov * alpha;
                    let ia = 1.0 - a;
                    let o = (row + xx as usize) * 3;
                    self.px[o] = self.px[o] * ia + col[0] * a;
                    self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
                    self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
                }
            }
        }
    }

    /// Alpha-blended ring stroke.
    pub fn ring_a(&mut self, cx: f32, cy: f32, rad: f32, width: f32, col: Col, alpha: f32) {
        if alpha <= 0.0 || rad <= 0.0 {
            return;
        }
        let s = self.s;
        let cxp = cx * s;
        let cyp = cy * s;
        let rr = rad * s;
        let hw = (width * s * 0.5).max(0.55);
        let ext = rr + hw + 2.0;
        let x0 = ((cxp - ext).floor() as i32).max(self.clip[0]);
        let y0 = ((cyp - ext).floor() as i32).max(self.clip[1]);
        let x1 = ((cxp + ext).ceil() as i32).min(self.clip[2]);
        let y1 = ((cyp + ext).ceil() as i32).min(self.clip[3]);
        let cw = self.w;
        for yy in y0..y1 {
            let dy = yy as f32 + 0.5 - cyp;
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let dx = xx as f32 + 0.5 - cxp;
                let d = (((dx * dx + dy * dy).sqrt() - rr).abs() - hw + 0.5).clamp(0.0, 1.0);
                let cov = 1.0 - d;
                if cov > 0.0 {
                    let a = cov * alpha;
                    let ia = 1.0 - a;
                    let o = (row + xx as usize) * 3;
                    self.px[o] = self.px[o] * ia + col[0] * a;
                    self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
                    self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
                }
            }
        }
    }

    /// Additive glow ring (for dark plates).
    pub fn ring(&mut self, x: f32, y: f32, rad: f32, width: f32, col: Col, k: f32) {
        if k <= 0.0 || rad <= 0.0 {
            return;
        }
        let s = self.s;
        let cx = x * s;
        let cy = y * s;
        let rr = rad * s;
        let wd = (width * s * 0.5).max(0.5);
        let halo = wd + 8.0;
        let ext = rr + halo;
        let x0 = ((cx - ext).floor() as i32).max(self.clip[0]);
        let y0 = ((cy - ext).floor() as i32).max(self.clip[1]);
        let x1 = ((cx + ext).ceil() as i32).min(self.clip[2]);
        let y1 = ((cy + ext).ceil() as i32).min(self.clip[3]);
        let inv_h = 1.0 / halo;
        let cw = self.w;
        for yy in y0..y1 {
            let dy = yy as f32 + 0.5 - cy;
            let row = yy as usize * cw;
            for xx in x0..x1 {
                let dx = xx as f32 + 0.5 - cx;
                let d0 = (dx * dx + dy * dy).sqrt();
                let d = (d0 - rr).abs();
                let core = clamp01(wd + 0.75 - d);
                let gl = (1.0 - d * inv_h).max(0.0);
                let a = (core + 0.20 * gl * gl) * k;
                if a > 0.0 {
                    let o = (row + xx as usize) * 3;
                    self.px[o] += col[0] * a;
                    self.px[o + 1] += col[1] * a;
                    self.px[o + 2] += col[2] * a;
                }
            }
        }
    }

    /// Additive glowing line (for dark plates).
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, col: Col, k: f32, width: f32) {
        if k <= 0.0 {
            return;
        }
        let s = self.s;
        let ax = x0 * s;
        let ay = y0 * s;
        let bx = x1 * s;
        let by = y1 * s;
        let dx = bx - ax;
        let dy = by - ay;
        let len2 = dx * dx + dy * dy;
        if len2 < 0.0001 {
            return;
        }
        let rad = (width * s * 0.5).max(0.55);
        let halo = rad + 5.0;
        let minx = ((ax.min(bx) - halo).floor() as i32).max(self.clip[0]);
        let maxx = ((ax.max(bx) + halo).ceil() as i32).min(self.clip[2]);
        let miny = ((ay.min(by) - halo).floor() as i32).max(self.clip[1]);
        let maxy = ((ay.max(by) + halo).ceil() as i32).min(self.clip[3]);
        let inv = 1.0 / len2;
        let inv_h = 1.0 / halo;
        let cw = self.w;
        for yy in miny..maxy {
            let py = yy as f32 + 0.5;
            let row = yy as usize * cw;
            for xx in minx..maxx {
                let px = xx as f32 + 0.5;
                let t = (((px - ax) * dx + (py - ay) * dy) * inv).max(0.0).min(1.0);
                let qx = px - (ax + dx * t);
                let qy = py - (ay + dy * t);
                let d = (qx * qx + qy * qy).sqrt();
                let core = clamp01(rad + 0.75 - d);
                let gl = (1.0 - d * inv_h).max(0.0);
                let a = (core + 0.18 * gl * gl) * k;
                if a > 0.0 {
                    let o = (row + xx as usize) * 3;
                    self.px[o] += col[0] * a;
                    self.px[o + 1] += col[1] * a;
                    self.px[o + 2] += col[2] * a;
                }
            }
        }
    }

    /// Alpha-blended antialiased line (for ink on paper).
    pub fn aline(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, col: Col, alpha: f32, width: f32) {
        if alpha <= 0.0 {
            return;
        }
        let s = self.s;
        let ax = x0 * s;
        let ay = y0 * s;
        let bx = x1 * s;
        let by = y1 * s;
        let dx = bx - ax;
        let dy = by - ay;
        let len2 = dx * dx + dy * dy;
        if len2 < 0.0001 {
            return;
        }
        let rad = (width * s * 0.5).max(0.55);
        let minx = ((ax.min(bx) - rad - 2.0).floor() as i32).max(self.clip[0]);
        let maxx = ((ax.max(bx) + rad + 2.0).ceil() as i32).min(self.clip[2]);
        let miny = ((ay.min(by) - rad - 2.0).floor() as i32).max(self.clip[1]);
        let maxy = ((ay.max(by) + rad + 2.0).ceil() as i32).min(self.clip[3]);
        let inv = 1.0 / len2;
        let cw = self.w;
        for yy in miny..maxy {
            let py = yy as f32 + 0.5;
            let row = yy as usize * cw;
            for xx in minx..maxx {
                let px = xx as f32 + 0.5;
                let t = (((px - ax) * dx + (py - ay) * dy) * inv).max(0.0).min(1.0);
                let qx = px - (ax + dx * t);
                let qy = py - (ay + dy * t);
                let d = (qx * qx + qy * qy).sqrt();
                let cov = clamp01(rad + 0.75 - d);
                if cov > 0.0 {
                    let a = cov * alpha;
                    let ia = 1.0 - a;
                    let o = (row + xx as usize) * 3;
                    self.px[o] = self.px[o] * ia + col[0] * a;
                    self.px[o + 1] = self.px[o + 1] * ia + col[1] * a;
                    self.px[o + 2] = self.px[o + 2] * ia + col[2] * a;
                }
            }
        }
    }

    /// Dashed alpha line.
    pub fn dashed_a(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, col: Col, alpha: f32, width: f32, dash: f32, gap: f32) {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = (dx * dx + dy * dy).sqrt();
        if len <= 0.001 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let mut d = 0.0;
        while d < len {
            let e = (d + dash).min(len);
            self.aline(x0 + ux * d, y0 + uy * d, x0 + ux * e, y0 + uy * e, col, alpha, width);
            d += dash + gap;
        }
    }

    /// Dashed additive line (for dark plates).
    pub fn dashed(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, col: Col, k: f32, width: f32, dash: f32, gap: f32) {
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len = (dx * dx + dy * dy).sqrt();
        if len <= 0.001 {
            return;
        }
        let ux = dx / len;
        let uy = dy / len;
        let mut d = 0.0;
        while d < len {
            let e = (d + dash).min(len);
            self.line(x0 + ux * d, y0 + uy * d, x0 + ux * e, y0 + uy * e, col, k, width);
            d += dash + gap;
        }
    }

    pub fn brackets(&mut self, x: f32, y: f32, w: f32, h: f32, l: f32, th: f32, col: Col, alpha: f32) {
        let x1 = x + w;
        let y1 = y + h;
        self.fill_rect(x, y, l, th, col, alpha);
        self.fill_rect(x, y, th, l, col, alpha);
        self.fill_rect(x1 - l, y, l, th, col, alpha);
        self.fill_rect(x1 - th, y, th, l, col, alpha);
        self.fill_rect(x, y1 - th, l, th, col, alpha);
        self.fill_rect(x, y1 - l, th, l, col, alpha);
        self.fill_rect(x1 - l, y1 - th, l, th, col, alpha);
        self.fill_rect(x1 - th, y1 - l, th, l, col, alpha);
    }

    pub fn text(
        &mut self,
        x: f32,
        y: f32,
        size: f32,
        font: &Font,
        s: &str,
        spacing: f32,
        col: Col,
        alpha: f32,
        align: Align,
    ) {
        if alpha <= 0.0 || s.is_empty() {
            return;
        }
        let width = font.width(size, s, spacing);
        let start = match align {
            Align::Left => x,
            Align::Center => x - width * 0.5,
            Align::Right => x - width,
        };
        let scale_dev = self.s;
        let target = size * scale_dev;
        // Pick the smallest mip level whose em still covers the target size
        // (supersample, never upscale unless the target exceeds the atlas).
        let mut li = 0usize;
        for (i, lv) in font.levels.iter().enumerate() {
            if lv.em >= target {
                li = i;
            }
        }
        if font.levels[li].em < target {
            // target larger than the largest level; use the largest.
            let mut best = f32::MAX;
            for (i, lv) in font.levels.iter().enumerate() {
                let d = (lv.em - target).abs();
                if d < best {
                    best = d;
                    li = i;
                }
            }
        }
        let level = &font.levels[li];
        let em = level.em;
        let cell = level.cell;
        let scale = target / em;
        let foot = 1.0 / scale;
        let cell_dev = cell as f32 * scale;
        let baseline_dev = y * scale_dev;
        let cell_top_dev = baseline_dev - font.baseline_top_em * size * scale_dev;
        let pad_dev = font.pad_x_em * size * scale_dev;
        let mut pen_dev = start * scale_dev - pad_dev;
        let maxc = (cell - 1) as f32;
        let data = &level.bmp;
        let cw = self.w;
        for ch in s.chars() {
            let adv = if ch == ' ' {
                0.30 * size * scale_dev + spacing * scale_dev
            } else {
                font.adv_em(ch) * size * scale_dev + spacing * scale_dev
            };
            if ch != ' ' {
                let code = ch as u32;
                let g = if code < 32 || code > 126 {
                    ('?' as u32 - 32) as usize
                } else {
                    (code - 32) as usize
                };
                let off = g * cell * cell;
                let gx0 = pen_dev;
                let gy0 = cell_top_dev;
                let dx0 = (gx0.floor() as i32).max(self.clip[0]);
                let dy0 = (gy0.floor() as i32).max(self.clip[1]);
                let dx1 = ((gx0 + cell_dev).ceil() as i32).min(self.clip[2]);
                let dy1 = ((gy0 + cell_dev).ceil() as i32).min(self.clip[3]);
                for yy in dy0..dy1 {
                    let sy = (yy as f32 + 0.5 - gy0) / scale;
                    if sy < 0.0 || sy > cell as f32 {
                        continue;
                    }
                    let row = yy as usize * cw;
                    for xx in dx0..dx1 {
                        let sx = (xx as f32 + 0.5 - gx0) / scale;
                        if sx < 0.0 || sx > cell as f32 {
                            continue;
                        }
                        let a = if foot <= 1.25 {
                            bilinear_at(data, off, cell, sx, sy, maxc)
                        } else {
                            let o = 0.25 * foot;
                            let c1 = bilinear_at(data, off, cell, sx - o, sy - o, maxc);
                            let c2 = bilinear_at(data, off, cell, sx + o, sy - o, maxc);
                            let c3 = bilinear_at(data, off, cell, sx - o, sy + o, maxc);
                            let c4 = bilinear_at(data, off, cell, sx + o, sy + o, maxc);
                            (c1 + c2 + c3 + c4) * 0.25
                        };
                        let cov = a * alpha;
                        if cov > 0.003 {
                            let ia = 1.0 - cov;
                            let o = (row + xx as usize) * 3;
                            self.px[o] = self.px[o] * ia + col[0] * cov;
                            self.px[o + 1] = self.px[o + 1] * ia + col[1] * cov;
                            self.px[o + 2] = self.px[o + 2] * ia + col[2] * cov;
                        }
                    }
                }
            }
            pen_dev += adv;
        }
    }

    pub fn text_w(&self, size: f32, font: &Font, s: &str, spacing: f32) -> f32 {
        font.width(size, s, spacing)
    }

    pub fn text_sh(
        &mut self,
        x: f32,
        y: f32,
        size: f32,
        font: &Font,
        s: &str,
        spacing: f32,
        col: Col,
        alpha: f32,
        align: Align,
    ) {
        self.text(x + 1.0, y + 1.4, size, font, s, spacing, col, alpha * 0.10, align);
        self.text(x, y, size, font, s, spacing, col, alpha, align);
    }
}

#[inline]
fn hw_thick(th: f32, s: f32) -> f32 {
    th * s
}

// ------------------------------------------------------------------ curated frame renderer

pub struct FrameCfg {
    pub fade: f32,
    pub dither: &'static [f32],
}

pub fn build_dither() -> Vec<f32> {
    let mut d = vec![0.0f32; 64 * 64];
    let mut seed: u32 = 0xC0FF_EE11;
    for v in d.iter_mut() {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        let r = (seed & 0xFFFF) as f32 / 65535.0;
        *v = (r - 0.5) / 255.0;
    }
    d
}

pub fn frame_to_rgb(c: &Canvas, alpha: f32, dither: &[f32], out: &mut [u8]) {
    let w = c.w;
    let h = c.h;
    let n = w * h;
    for i in 0..n {
        let x = i % w;
        let y = i / w;
        let dv = dither[(y & 63) * 64 + (x & 63)];
        let o = i * 3;
        for ch in 0..3 {
            let v = (c.px[o + ch] * alpha + dv).max(0.0).min(1.0);
            out[o + ch] = (v * 255.0 + 0.5) as u8;
        }
    }
}
