// COYOTE-NOMAD mesh OS film 2026: 48-second 4K showcase renderer (pure Rust, std only).
// Same visual system as the S.Y.N.A.P.S.E film: cinematic dark storm and
// silicon backplates, editorial typography, live data visuals and a precise
// proof-receipt layer. Every number comes from the verified coyote-nomad
// proof runs (make prove).
//
// Usage:
//   nomad_film [out.mp4] [width height fps seconds]
//   nomad_film stills <dir> [width height]
// Defaults: film/build/coyote_nomad_film_4k60.mp4, 3840x2160, 60 fps, 48 s.
#[path = "gfx.rs"]
mod gfx;
#[path = "audio.rs"]
mod audio;

use gfx::*;
use std::collections::BTreeMap;
use std::f32::consts::{PI, TAU};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Instant;

const FILM_LEN: f32 = 48.0;
const SCENES: usize = 9;
const STARTS: [f32; SCENES + 1] = [
    0.0, 5.0, 10.5, 16.0, 21.0, 27.0, 32.5, 38.0, 43.5, 48.0,
];
const CROSS: f32 = 0.55;

const SECTIONS: [(&str, &str); SCENES] = [
    ("00", "NO CLOUD. NO LEADER."),
    ("01", "SIGNED CONSENSUS"),
    ("02", "LIVE UDP NODES"),
    ("03", "REVERSIBLE FLEET"),
    ("04", "DELAY-TOLERANT RELAY"),
    ("05", "SILICON + ATTESTATION"),
    ("06", "FAIL-CLOSED"),
    ("07", "THE MESH"),
    ("08", "COYOTE-NOMAD"),
];

// ------------------------------------------------------------------ palette

const JADE: Col = [0.224, 0.902, 0.690];
const JADE_HOT: Col = [0.660, 1.000, 0.860];
const AMBER: Col = [1.000, 0.784, 0.341];
const AMBER_HOT: Col = [1.000, 0.884, 0.585];
const VERM: Col = [1.000, 0.353, 0.235];
const CYAN: Col = [0.420, 0.860, 1.000];
const BONE: Col = [0.957, 0.925, 0.863];
const MUTED: Col = [0.500, 0.640, 0.640];
const INK: Col = [0.018, 0.038, 0.044];

#[inline]
fn frac(x: f32) -> f32 {
    x - x.floor()
}

#[inline]
fn hash01(x: f32) -> f32 {
    frac((x * 12.9898 + 78.233).sin() * 43758.5453).abs()
}

// ------------------------------------------------------------------ backplates

struct Plate {
    w: usize,
    h: usize,
    data: Vec<f32>,
}

fn load_ppm(path: &str) -> Plate {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read plate {}: {}", path, e));
    let mut pos = 0usize;
    let mut token = || -> String {
        loop {
            while pos < bytes.len() && (bytes[pos] as char).is_ascii_whitespace() {
                pos += 1;
            }
            if pos < bytes.len() && bytes[pos] == b'#' {
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
                continue;
            }
            break;
        }
        let start = pos;
        while pos < bytes.len() && !(bytes[pos] as char).is_ascii_whitespace() {
            pos += 1;
        }
        String::from_utf8_lossy(&bytes[start..pos]).to_string()
    };
    let magic = token();
    assert!(magic == "P6", "bad PPM magic in {}: {}", path, magic);
    let w: usize = token().parse().expect("ppm width");
    let h: usize = token().parse().expect("ppm height");
    let maxv: u32 = token().parse().expect("ppm maxval");
    assert_eq!(maxv, 255, "PPM maxval must be 255");
    if pos < bytes.len() && (bytes[pos] as char).is_ascii_whitespace() {
        pos += 1;
    }
    let need = w * h * 3;
    assert!(bytes.len() >= pos + need, "PPM data short in {}", path);
    let mut data = Vec::with_capacity(need);
    for &b in &bytes[pos..pos + need] {
        data.push(b as f32 / 255.0);
    }
    Plate { w, h, data }
}

struct Pre {
    plates: Vec<Plate>,
    f_display: Font,
    f_accent: Font,
    f_medium: Font,
    f_mono: Font,
    dust: Vec<[f32; 3]>,
    grain: Vec<f32>,
}

impl Pre {
    fn build() -> Pre {
        let font_dir = std::env::var("NOMAD_FONTS").unwrap_or_else(|_| "fonts".to_string());
        let asset_dir = std::env::var("NOMAD_PLATES").unwrap_or_else(|_| "assets".to_string());
        let names = ["g", "c", "e", "a", "c", "e", "c", "a", "g"];
        let plates = names
            .iter()
            .map(|n| load_ppm(&format!("{}/plate_{}.ppm", asset_dir, n)))
            .collect();
        let mut dust = Vec::new();
        let mut seed: u32 = 0x1D0C_5EED;
        let rnd = |s: &mut u32| -> f32 {
            *s ^= *s << 13;
            *s ^= *s >> 17;
            *s ^= *s << 5;
            (*s & 0xFFFFFF) as f32 / 0xFFFFFF as f32
        };
        for _ in 0..62 {
            dust.push([
                rnd(&mut seed) * 1920.0,
                rnd(&mut seed) * 1080.0,
                rnd(&mut seed),
            ]);
        }
        let mut grain = vec![0.0f32; 512 * 512];
        let mut gs: u32 = 0x9E37_79B9;
        for v in grain.iter_mut() {
            gs ^= gs << 13;
            gs ^= gs >> 17;
            gs ^= gs << 5;
            *v = ((gs & 0xFFFF) as f32 / 32767.5) - 1.0;
        }
        Pre {
            plates,
            f_display: Font::load(&format!("{}/display.bin", font_dir)),
            f_accent: Font::load(&format!("{}/accent.bin", font_dir)),
            f_medium: Font::load(&format!("{}/medium.bin", font_dir)),
            f_mono: Font::load(&format!("{}/mono.bin", font_dir)),
            dust,
            grain,
        }
    }
}

// ------------------------------------------------------------------ camera and grading

#[derive(Clone, Copy)]
struct SceneCfg {
    exposure: f32,
    left_dark: f32,
    right_dark: f32,
    top_dark: f32,
    bottom_dark: f32,
    vig: f32,
    tint: Col,
    sat: f32,
    contrast: f32,
    zoom0: f32,
    zoom1: f32,
    pan0: (f32, f32),
    pan1: (f32, f32),
}

const CFGS: [SceneCfg; SCENES] = [
    SceneCfg { exposure: 0.82, left_dark: 0.66, right_dark: 0.0, top_dark: 0.26, bottom_dark: 0.34, vig: 0.46, tint: [1.01, 1.02, 1.02], sat: 1.06, contrast: 1.10, zoom0: 1.14, zoom1: 1.22, pan0: (0.000, -0.005), pan1: (0.010, -0.020) },
    SceneCfg { exposure: 0.80, left_dark: 0.76, right_dark: 0.0, top_dark: 0.25, bottom_dark: 0.26, vig: 0.46, tint: [1.00, 1.03, 1.02], sat: 1.08, contrast: 1.10, zoom0: 1.22, zoom1: 1.30, pan0: (-0.020, 0.010), pan1: (0.020, -0.010) },
    SceneCfg { exposure: 0.74, left_dark: 0.78, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.24, vig: 0.44, tint: [0.99, 1.03, 1.03], sat: 1.08, contrast: 1.10, zoom0: 1.18, zoom1: 1.27, pan0: (-0.020, 0.010), pan1: (0.015, -0.010) },
    SceneCfg { exposure: 0.72, left_dark: 0.58, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.28, vig: 0.48, tint: [1.02, 1.00, 1.00], sat: 1.06, contrast: 1.10, zoom0: 1.25, zoom1: 1.34, pan0: (0.000, 0.020), pan1: (0.030, 0.000) },
    SceneCfg { exposure: 0.84, left_dark: 0.74, right_dark: 0.0, top_dark: 0.25, bottom_dark: 0.26, vig: 0.46, tint: [1.00, 1.03, 1.02], sat: 1.08, contrast: 1.10, zoom0: 1.16, zoom1: 1.25, pan0: (0.000, 0.000), pan1: (0.020, -0.015) },
    SceneCfg { exposure: 0.72, left_dark: 0.78, right_dark: 0.0, top_dark: 0.22, bottom_dark: 0.22, vig: 0.44, tint: [0.98, 1.03, 1.03], sat: 1.08, contrast: 1.10, zoom0: 1.24, zoom1: 1.33, pan0: (0.020, 0.000), pan1: (-0.015, 0.005) },
    SceneCfg { exposure: 0.76, left_dark: 0.80, right_dark: 0.0, top_dark: 0.30, bottom_dark: 0.30, vig: 0.46, tint: [0.98, 1.04, 1.01], sat: 1.08, contrast: 1.10, zoom0: 1.24, zoom1: 1.31, pan0: (-0.020, 0.015), pan1: (-0.040, 0.000) },
    SceneCfg { exposure: 0.74, left_dark: 0.62, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.30, vig: 0.48, tint: [1.02, 1.00, 1.00], sat: 1.06, contrast: 1.10, zoom0: 1.18, zoom1: 1.26, pan0: (0.000, 0.015), pan1: (0.020, 0.000) },
    SceneCfg { exposure: 0.78, left_dark: 0.0, right_dark: 0.0, top_dark: 0.30, bottom_dark: 0.40, vig: 0.54, tint: [1.02, 1.00, 1.00], sat: 1.06, contrast: 1.10, zoom0: 1.28, zoom1: 1.36, pan0: (0.000, -0.030), pan1: (0.000, -0.050) },
];

#[derive(Clone, Copy)]
struct Camera {
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
}

#[derive(Clone, Copy)]
struct Layer {
    exposure: f32,
    tint: Col,
    sat: f32,
    contrast: f32,
    vig: f32,
    left_dark: f32,
    right_dark: f32,
    top_dark: f32,
    bottom_dark: f32,
}

fn scene_dur(scene: usize) -> f32 {
    STARTS[scene + 1] - STARTS[scene]
}

fn locate(t: f32) -> (usize, f32) {
    let mut scene = SCENES - 1;
    for i in 0..SCENES {
        if t >= STARTS[i] && t < STARTS[i + 1] {
            scene = i;
            break;
        }
    }
    (scene, (t - STARTS[scene]).max(0.0))
}

fn camera_at(scene: usize, u: f32, dur: f32) -> Camera {
    let cfg = &CFGS[scene];
    let s = clamp01(u / dur.max(0.001));
    let e = ease_in_out(s);
    Camera {
        zoom: lerp(cfg.zoom0, cfg.zoom1, e),
        pan_x: lerp(cfg.pan0.0, cfg.pan1.0, e),
        pan_y: lerp(cfg.pan0.1, cfg.pan1.1, e),
    }
}

fn layer_for(scene: usize, _cam: Camera) -> Layer {
    let c = &CFGS[scene];
    Layer {
        exposure: c.exposure,
        tint: c.tint,
        sat: c.sat,
        contrast: c.contrast,
        vig: c.vig,
        left_dark: c.left_dark,
        right_dark: c.right_dark,
        top_dark: c.top_dark,
        bottom_dark: c.bottom_dark,
    }
}

fn dest_from_src(cam: Camera, sx: f32, sy: f32) -> (f32, f32) {
    (
        0.5 + (sx - 0.5 - cam.pan_x) * cam.zoom,
        0.5 + (sy - 0.5 - cam.pan_y) * cam.zoom,
    )
}

struct SampleMap {
    layer: Layer,
    x0: Vec<usize>,
    x1: Vec<usize>,
    tx: Vec<f32>,
    y0: Vec<usize>,
    y1: Vec<usize>,
    ty: Vec<f32>,
    mx: Vec<f32>,
    my: Vec<f32>,
}

fn build_map(pre: &Pre, scene: usize, cam: Camera, w: usize, h: usize) -> SampleMap {
    let plate = &pre.plates[scene];
    let pw = plate.w;
    let ph = plate.h;
    let layer = layer_for(scene, cam);
    let invz = 1.0 / cam.zoom;
    let mut x0 = Vec::with_capacity(w);
    let mut x1 = Vec::with_capacity(w);
    let mut tx = Vec::with_capacity(w);
    let mut mx = Vec::with_capacity(w);
    for x in 0..w {
        let dx = x as f32 / (w - 1).max(1) as f32;
        let sx = (0.5 + (dx - 0.5) * invz + cam.pan_x).max(0.0).min(1.0);
        let fx = sx * (pw - 1) as f32;
        let i0 = fx.floor() as usize;
        let i1 = (i0 + 1).min(pw - 1);
        x0.push(i0);
        x1.push(i1);
        tx.push(fx - i0 as f32);
        let m = (1.0 - layer.left_dark * smoothstep(0.64, 0.04, dx))
            * (1.0 - layer.right_dark * smoothstep(0.36, 0.96, dx));
        mx.push(m);
    }
    let mut y0 = Vec::with_capacity(h);
    let mut y1 = Vec::with_capacity(h);
    let mut ty = Vec::with_capacity(h);
    let mut my = Vec::with_capacity(h);
    for y in 0..h {
        let dy = y as f32 / (h - 1).max(1) as f32;
        let sy = (0.5 + (dy - 0.5) * invz + cam.pan_y).max(0.0).min(1.0);
        let fy = sy * (ph - 1) as f32;
        let j0 = fy.floor() as usize;
        let j1 = (j0 + 1).min(ph - 1);
        y0.push(j0);
        y1.push(j1);
        ty.push(fy - j0 as f32);
        let m = (1.0 - layer.top_dark * smoothstep(0.26, 0.0, dy))
            * (1.0 - layer.bottom_dark * smoothstep(0.74, 1.0, dy));
        my.push(m);
    }
    SampleMap {
        layer,
        x0,
        x1,
        tx,
        y0,
        y1,
        ty,
        mx,
        my,
    }
}

#[inline(always)]
fn sample_grade(
    plate: &Plate,
    map: &SampleMap,
    x: usize,
    y: usize,
    dx: f32,
    dy: f32,
) -> [f32; 3] {
    let pw = plate.w;
    let x0 = map.x0[x];
    let x1 = map.x1[x];
    let y0 = map.y0[y];
    let y1 = map.y1[y];
    let tx = map.tx[x];
    let ty = map.ty[y];
    let r0 = y0 * pw;
    let r1 = y1 * pw;
    let i00 = (r0 + x0) * 3;
    let i10 = (r0 + x1) * 3;
    let i01 = (r1 + x0) * 3;
    let i11 = (r1 + x1) * 3;
    let d = &plate.data;
    let mut c = [0.0f32; 3];
    for ch in 0..3 {
        let a = d[i00 + ch] + (d[i10 + ch] - d[i00 + ch]) * tx;
        let b = d[i01 + ch] + (d[i11 + ch] - d[i01 + ch]) * tx;
        c[ch] = a + (b - a) * ty;
    }
    let l = &map.layer;
    let lum = 0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2];
    let vx = dx - 0.5;
    let vy = dy - 0.5;
    let rr = (vx * vx * 1.02 + vy * vy * 1.28).sqrt();
    let vig = 1.0 - l.vig * smoothstep(0.36, 0.92, rr);
    let mask = map.mx[x] * map.my[y];
    for ch in 0..3 {
        let s = lum + (c[ch] - lum) * l.sat;
        let g = (s * l.tint[ch] * l.exposure - 0.03) * l.contrast + 0.03;
        c[ch] = g.max(0.0) * mask * vig;
    }
    c
}

fn paint_background(c: &mut Canvas, pre: &Pre, scene: usize, u: f32, t: f32) {
    let w = c.w;
    let h = c.h;
    let dur = scene_dur(scene);
    let cur = build_map(pre, scene, camera_at(scene, u, dur), w, h);
    let prev = if scene > 0 && u < CROSS {
        let pd = scene_dur(scene - 1);
        Some(build_map(pre, scene - 1, camera_at(scene - 1, pd, pd), w, h))
    } else {
        None
    };
    let blend = ease_in_out(smoothstep(0.0, CROSS, u));
    let p_cur = &pre.plates[scene];
    let p_prev = if scene > 0 {
        Some(&pre.plates[scene - 1])
    } else {
        None
    };
    let inv_w = 1.0 / (w - 1).max(1) as f32;
    let inv_h = 1.0 / (h - 1).max(1) as f32;
    let dxs: Vec<f32> = (0..w).map(|x| x as f32 * inv_w).collect();
    let dys: Vec<f32> = (0..h).map(|y| y as f32 * inv_h).collect();
    let gox = ((t * 61.0) as usize) & 511;
    let goy = ((t * 37.0) as usize) & 511;
    let sweep_pos = (t * 0.17) % 1.9 - 0.35;
    c.clip = [0, 0, w as i32, h as i32];
    for y in 0..h {
        let dy = dys[y];
        let row = y * w;
        for x in 0..w {
            let dx = dxs[x];
            let mut col = sample_grade(p_cur, &cur, x, y, dx, dy);
            if let (Some(pm), Some(pp)) = (prev.as_ref(), p_prev) {
                let pc = sample_grade(pp, pm, x, y, dx, dy);
                col[0] = pc[0] + (col[0] - pc[0]) * blend;
                col[1] = pc[1] + (col[1] - pc[1]) * blend;
                col[2] = pc[2] + (col[2] - pc[2]) * blend;
            }
            let gn = pre.grain[(((y + goy) & 511) << 9) | ((x + gox) & 511)] * 0.026;
            let band = dx * 0.75 + dy * 0.25 - sweep_pos;
            let sw = if band.abs() < 0.085 {
                let q = 1.0 - band.abs() / 0.085;
                q * q * 0.016
            } else {
                0.0
            };
            let o = (row + x) * 3;
            c.px[o] = (col[0] + gn + sw).max(0.0);
            c.px[o + 1] = (col[1] + gn + sw * 0.86).max(0.0);
            c.px[o + 2] = (col[2] + gn + sw * 0.62).max(0.0);
        }
    }
}

// ------------------------------------------------------------------ shared UI helpers

fn dust_layer(c: &mut Canvas, pre: &Pre, t: f32, env: f32) {
    for &[dx, dy, ph] in &pre.dust {
        let x = (dx + t * (4.0 + 9.0 * ph)) % 1960.0 - 20.0;
        let y = (dy + 13.0 * (t * 0.17 + ph * 9.0).sin()) % 1120.0 - 20.0;
        let tw = 0.30 + 0.70 * (t * (0.45 + ph) + ph * 12.0).sin().abs();
        let col = if ph > 0.72 {
            AMBER
        } else if ph > 0.4 {
            JADE
        } else {
            BONE
        };
        c.dot(x, y, 1.1 + 1.5 * ph, col, 0.11 * tw * env);
    }
}

fn chrome(c: &mut Canvas, pre: &Pre, scene: usize, u: f32) {
    let a = 0.94;
    c.disc(72.0, 61.0, 3.0, JADE, 0.95 * a);
    c.text(88.0, 67.0, 13.0, &pre.f_mono, "COYOTE-NOMAD", 3.1, BONE, 0.94 * a, Align::Left);
    c.text(286.0, 67.0, 12.0, &pre.f_mono, "/ MESH OS FILM / 2026", 1.9, MUTED, 0.88 * a, Align::Left);
    let (num, name) = SECTIONS[scene];
    let label = format!("{}  /  {}", num, name);
    c.text(1836.0, 67.0, 12.5, &pre.f_mono, &label, 2.1, if scene == 8 { JADE } else { AMBER }, 0.94 * a, Align::Right);
    c.hline(84.0, 88.0, 1752.0, 1.0, BONE, 0.14 * a);

    let x0 = 84.0f32;
    let rail_w = 1752.0f32;
    let y = 1018.0f32;
    let mut x = x0;
    for i in 0..SCENES {
        let sw = rail_w * scene_dur(i) / FILM_LEN;
        c.fill_rect(x, y, sw - 7.0, 2.0, BONE, 0.15 * a);
        if i == scene {
            let p = clamp01(u / scene_dur(i));
            c.fill_rect(x, y, (sw - 7.0) * p, 2.0, JADE, 0.94 * a);
            c.dot(x + (sw - 7.0) * p, y + 1.0, 3.4, JADE_HOT, 0.95 * a);
        } else if i < scene {
            c.fill_rect(x, y, sw - 7.0, 2.0, JADE, 0.42 * a);
        }
        x += sw;
    }
    c.text(84.0, 1045.0, 11.5, &pre.f_mono, "32 NODES / 22/32 QUORUM / 0 ALLOCATIONS / 0.204 MS TICK / PURE RUST", 1.25, MUTED, 0.82 * a, Align::Left);
    c.text(1836.0, 1045.0, 11.5, &pre.f_mono, "3840 x 2160  /  60 FPS  /  PURE RUST", 1.5, MUTED, 0.82 * a, Align::Right);
}

fn kicker(c: &mut Canvas, pre: &Pre, num: &str, title: &str, col: Col, x: f32, y: f32, a: f32) {
    if a <= 0.0 {
        return;
    }
    let tag = format!("{}  /  {}", num, title);
    c.text(x, y, 15.0, &pre.f_mono, &tag, 2.5, col, a, Align::Left);
    let tw = pre.f_mono.width(15.0, &tag, 2.5);
    c.hline(x + tw + 22.0, y - 5.0, 86.0, 1.6, col, 0.55 * a);
}

fn glass_panel(c: &mut Canvas, x: f32, y: f32, w: f32, h: f32, a: f32, col: Col) {
    if a <= 0.0 {
        return;
    }
    c.fill_rect(x, y, w, h, INK, 0.74 * a);
    c.hline(x + 2.0, y + 1.5, w - 4.0, 1.0, BONE, 0.16 * a);
    c.brackets(x, y, w, h, 26.0, 2.2, col, 0.72 * a);
}

fn check_mark(c: &mut Canvas, x: f32, y: f32, s: f32, col: Col, a: f32) {
    c.aline(x - s * 0.52, y, x - s * 0.12, y + s * 0.38, col, a, s * 0.20);
    c.aline(x - s * 0.12, y + s * 0.38, x + s * 0.58, y - s * 0.42, col, a, s * 0.20);
}

fn cross_mark(c: &mut Canvas, x: f32, y: f32, s: f32, col: Col, a: f32) {
    c.aline(x - s * 0.42, y - s * 0.42, x + s * 0.42, y + s * 0.42, col, a, s * 0.20);
    c.aline(x - s * 0.42, y + s * 0.42, x + s * 0.42, y - s * 0.42, col, a, s * 0.20);
}

fn callout(c: &mut Canvas, pre: &Pre, x: f32, y: f32, text: &str, col: Col, a: f32, align: Align) {
    c.text(x, y, 13.5, &pre.f_mono, text, 1.5, col, a, align);
}

fn mini_drone(c: &mut Canvas, x: f32, y: f32, s: f32, col: Col, a: f32) {
    c.aline(x - s, y - s * 0.55, x + s, y + s * 0.55, col, 0.62 * a, 1.4);
    c.aline(x - s, y + s * 0.55, x + s, y - s * 0.55, col, 0.62 * a, 1.4);
    c.dot(x - s, y - s * 0.55, 2.0, col, 0.75 * a);
    c.dot(x + s, y + s * 0.55, 2.0, col, 0.75 * a);
    c.dot(x - s, y + s * 0.55, 2.0, col, 0.75 * a);
    c.dot(x + s, y - s * 0.55, 2.0, col, 0.75 * a);
    c.dot(x, y, 2.8, col, 0.95 * a);
}

fn node_ring(c: &mut Canvas, cx: f32, cy: f32, rx: f32, ry: f32, count: usize, t: f32, a: f32, flag_bad: f32) {
    let mut xs = [0.0f32; 32];
    let mut ys = [0.0f32; 32];
    for i in 0..count {
        let ang = -PI * 0.5 + i as f32 * TAU / count as f32 + t * 0.06;
        let rr = 1.0 + 0.05 * (i as f32 * 2.3).sin();
        xs[i] = cx + rx * rr * ang.cos();
        ys[i] = cy + ry * rr * ang.sin();
    }
    for i in 0..count {
        let j = (i + 1) % count;
        let k = (i + 5) % count;
        c.aline(xs[i], ys[i], xs[j], ys[j], JADE, 0.12 * a, 1.2);
        c.aline(xs[i], ys[i], xs[k], ys[k], BONE, 0.055 * a, 1.0);
    }
    for i in 0..count {
        let bad = i % 3 == 2;
        let tw = 0.45 + 0.55 * (t * 2.1 + i as f32 * 0.6).sin().abs();
        if bad {
            let col = VERM;
            let fa = (1.0 - 0.65 * flag_bad) * a;
            mini_drone(c, xs[i], ys[i], 7.5, col, (0.50 + 0.45 * tw) * fa);
            if flag_bad > 0.5 {
                cross_mark(c, xs[i], ys[i], 11.0, VERM, 0.86 * flag_bad * a);
            }
        } else {
            let col = if i % 4 == 0 { AMBER } else { JADE_HOT };
            if i % 4 == 0 {
                c.glow(xs[i], ys[i], 22.0, AMBER, 0.12 * tw * a);
            }
            mini_drone(c, xs[i], ys[i], 8.0, col, (0.55 + 0.45 * tw) * a);
        }
    }
}

// ------------------------------------------------------------------ scene 00: hook

fn scene_hook(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let cam = camera_at(0, u, scene_dur(0));
    let (dcx, dcy) = dest_from_src(cam, 0.68, 0.43);
    let cx = dcx * 1920.0;
    let cy = dcy * 1080.0;
    let hud = env * smoothstep(0.15, 0.75, u);
    c.glow(cx, cy, 320.0, JADE, 0.09 * hud);
    node_ring(c, cx, cy, 238.0, 160.0, 32, t, 0.92 * hud, 0.0);
    callout(c, pre, cx, cy + 220.0, "32 NODES / ONE LOOP / NO LEADER", AMBER, 0.88 * hud, Align::Center);

    let k = env * smoothstep(0.08, 0.50, u);
    kicker(c, pre, "00", "NO CLOUD. NO LEADER.", AMBER, 98.0, 190.0, k);
    let old = env * (1.0 - smoothstep(2.55, 2.95, u));
    let a1 = old * smoothstep(0.18, 0.62, u);
    let a2 = old * smoothstep(0.34, 0.78, u);
    c.text(94.0, 326.0 + (1.0 - ease_out_cubic(smoothstep(0.18, 0.80, u))) * 22.0, 108.0, &pre.f_display, "NO CLOUD.", 0.0, BONE, a1, Align::Left);
    c.text(94.0, 442.0 + (1.0 - ease_out_cubic(smoothstep(0.34, 0.96, u))) * 22.0, 108.0, &pre.f_display, "NO LEADER.", 0.0, JADE_HOT, a2, Align::Left);
    let sub_old = old * smoothstep(0.52, 0.92, u);
    c.text(100.0, 498.0, 20.0, &pre.f_medium, "A mesh OS for disconnected fleets.", 0.2, BONE, sub_old, Align::Left);
    let items = ["PYTHON WRAPPERS", "CENTRAL GROUND STATION", "CLOUD DEPENDENCY"];
    for (i, s) in items.iter().enumerate() {
        let ts = 0.82 + i as f32 * 0.15;
        let ia = old * smoothstep(ts, ts + 0.26, u);
        if ia <= 0.0 {
            continue;
        }
        let y = 560.0 + i as f32 * 38.0;
        cross_mark(c, 110.0, y - 6.0, 15.0, VERM, 0.95 * ia);
        c.text(134.0, y, 20.0, &pre.f_mono, s, 0.6, BONE, 0.95 * ia, Align::Left);
        let tw = pre.f_mono.width(20.0, s, 0.6);
        let sp = smoothstep(ts + 0.18, ts + 0.44, u);
        if sp > 0.0 {
            c.aline(134.0, y - 6.0, 134.0 + tw * sp, y - 6.0, VERM, 0.86 * old, 2.2);
        }
    }

    let na = env * smoothstep(2.62, 3.08, u);
    if na > 0.0 {
        let slide = (1.0 - ease_out_cubic(smoothstep(2.62, 3.24, u))) * 20.0;
        c.text_sh(96.0, 700.0 + slide, 54.0, &pre.f_display, "REVERSIBLE MESH OS.", 0.0, JADE_HOT, na, Align::Left);
        c.text(100.0, 756.0, 26.0, &pre.f_medium, "coyote-nomad: signed consensus, encrypted UDP, pure Rust.", 0.2, BONE, na * smoothstep(2.82, 3.25, u), Align::Left);
        c.text(100.0, 798.0, 13.5, &pre.f_mono, "32-NODE ED25519 CONSENSUS / AES-256-GCM / .CY KERNELS / ZERO PYTHON", 0.9, MUTED, na * smoothstep(2.95, 3.35, u), Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "A jam-resistant mesh for disconnected fleets.", 0.2, BONE, env * smoothstep(3.15, 3.60, u), Align::Left);
}

// ------------------------------------------------------------------ scene 01: signed consensus

fn scene_consensus(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    kicker(c, pre, "01", "SIGNED CONSENSUS", JADE, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 330.0 + (1.0 - ease_out_cubic(smoothstep(0.16, 0.78, u))) * 20.0, 130.0, &pre.f_display, "22 / 32.", 0.0, JADE_HOT, env * smoothstep(0.16, 0.66, u), Align::Left);
    c.text(94.0, 408.0, 48.0, &pre.f_display, "SIGN EVERY COMMIT.", 0.0, BONE, env * smoothstep(0.30, 0.78, u), Align::Left);
    c.text(100.0, 456.0, 24.0, &pre.f_medium, "Ed25519 signatures, not a counting heuristic.", 0.2, BONE, env * smoothstep(0.40, 0.88, u), Align::Left);
    c.text(100.0, 490.0, 13.0, &pre.f_mono, "10 MALICIOUS OF 32 / F < N/3 / ROTATING PROPOSER / 22-VOTE QUORUM", 0.9, MUTED, 0.94 * env * smoothstep(0.50, 0.96, u), Align::Left);
    let rows = [
        ("32 nodes / 10 malicious / 22 honest", JADE),
        ("22 valid signed votes per commit", AMBER),
        ("10 equivocators quarantined / caps revoked", VERM),
        ("5 rounds / 5 distinct committed values", JADE),
        ("0 corrupted commits / honest views reconverge", JADE),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.72 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 552.0 + i as f32 * 38.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "Signed propose, prevote, precommit, commit. No single leader.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 800.0, 330.0, 1024.0, 520.0, pa, JADE);
    c.text(836.0, 372.0, 13.5, &pre.f_mono, "VALIDATOR RING / 32 NODES / QUORUM 22", 1.55, AMBER, pa, Align::Left);
    c.text(1788.0, 372.0, 11.5, &pre.f_mono, "ED25519 SIGNED", 1.2, JADE_HOT, 0.92 * pa, Align::Right);
    let cx = 1312.0f32;
    let cy = 590.0f32;
    let rr = 196.0f32;
    c.ring_a(cx, cy, rr, 1.2, BONE, 0.14 * pa);
    c.ring_a(cx, cy, rr + 16.0, 1.0, JADE, 0.12 * pa);
    let flag = smoothstep(0.55, 1.35, u);
    for i in 0..32usize {
        let ang = -PI * 0.5 + i as f32 * TAU / 32.0 + t * 0.05;
        let x = cx + rr * ang.cos();
        let y = cy + rr * ang.sin();
        let bad = i % 3 == 2;
        if !bad {
            c.aline(x, y, cx, cy, JADE, 0.085 * pa, 1.1);
            let pk = (u * 0.95 + i as f32 * 0.071).fract();
            let px = lerp(x, cx, pk);
            let py = lerp(y, cy, pk);
            c.dot(px, py, 2.4, JADE_HOT, 0.75 * pa * (1.0 - pk * 0.4));
        }
        let tw = 0.45 + 0.55 * (t * 2.2 + i as f32 * 0.6).sin().abs();
        let col = if bad { VERM } else if i % 4 == 0 { AMBER } else { JADE_HOT };
        let aa = if bad { (0.40 + 0.35 * tw) * (1.0 - 0.30 * flag) } else { 0.55 + 0.45 * tw };
        if !bad && i % 4 == 0 {
            c.glow(x, y, 22.0, AMBER, 0.12 * tw * pa);
        }
        mini_drone(c, x, y, 8.0, col, aa * pa);
        if bad && flag > 0.35 {
            cross_mark(c, x, y, 11.0, VERM, 0.80 * flag * pa);
        }
    }
    c.glow(cx, cy, 150.0, JADE, 0.10 * pa);
    c.ring_a(cx, cy, 86.0, 1.4, JADE, 0.52 * pa);
    c.ring_a(cx, cy, 98.0, 1.0, BONE, 0.18 * pa);
    c.text(cx, cy - 18.0, 12.0, &pre.f_mono, "QUORUM", 1.8, AMBER, 0.95 * pa, Align::Center);
    c.text(cx, cy + 24.0, 38.0, &pre.f_display, "22 / 32", 0.0, JADE_HOT, pa, Align::Center);
    c.text(876.0, 818.0, 12.5, &pre.f_mono, "HONEST 22 / 3 DISTINCT COMMITS", 1.3, JADE, 0.94 * pa, Align::Left);
    c.text(1788.0, 818.0, 12.5, &pre.f_mono, "MALICIOUS 10 / QUARANTINED", 1.3, VERM, 0.94 * pa, Align::Right);
    c.text(1332.0, 818.0, 11.5, &pre.f_mono, "EQUIVOCATION -> CAP REVOKE", 1.2, MUTED, 0.9 * pa, Align::Center);
}

// ------------------------------------------------------------------ scene 02: live UDP nodes

fn scene_udp(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    kicker(c, pre, "02", "LIVE UDP NODES", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 326.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.76, u))) * 20.0, 110.0, &pre.f_display, "32 LIVE", 0.0, BONE, env * smoothstep(0.14, 0.64, u), Align::Left);
    c.text(94.0, 438.0 - (1.0 - ease_out_cubic(smoothstep(0.26, 0.88, u))) * 20.0, 110.0, &pre.f_display, "UDP NODES.", 0.0, JADE_HOT, env * smoothstep(0.26, 0.74, u), Align::Left);
    c.text(100.0, 490.0, 24.0, &pre.f_medium, "Separate processes. Real sockets. Encrypted frames.", 0.2, BONE, env * smoothstep(0.40, 0.88, u), Align::Left);
    c.text(100.0, 524.0, 13.0, &pre.f_mono, "AES-256-GCM / ED25519 IDENTITY / SOURCE CHECKED / NO SHARED IDENTITY", 0.9, MUTED, 0.94 * env * smoothstep(0.50, 0.96, u), Align::Left);
    let rows = [
        ("32 Ed25519 identities / mode 0600", JADE),
        ("Encrypted SYNC, DATA, ACK, consensus frames", JADE),
        ("Peer id checked against UDP source address", AMBER),
        ("Wrong key or missing identity fails closed", VERM),
        ("22 honest committed 3 distinct values live", JADE),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.72 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 586.0 + i as f32 * 38.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "Every node authenticates itself. No node can vote as another.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 800.0, 330.0, 1024.0, 520.0, pa, AMBER);
    c.text(836.0, 372.0, 13.5, &pre.f_mono, "LIVE MESH / 32 PROCESSES / UDP", 1.6, AMBER, pa, Align::Left);
    c.text(1788.0, 372.0, 11.5, &pre.f_mono, "AES-256-GCM", 1.3, JADE_HOT, 0.92 * pa, Align::Right);
    let flag = smoothstep(0.85, 1.75, u);
    for row in 0..4usize {
        for col in 0..8usize {
            let i = row * 8 + col;
            let x = 846.0 + col as f32 * 118.0;
            let y = 432.0 + row as f32 * 78.0;
            let bad = i % 3 == 2;
            let tw = 0.50 + 0.50 * (t * 2.0 + i as f32 * 0.37).sin().abs();
            let colr = if bad { VERM } else if i % 5 == 0 { AMBER } else { JADE };
            let ca = if bad { (1.0 - 0.55 * flag) * pa } else { pa };
            c.fill_rect(x, y, 96.0, 48.0, INK, 0.62 * pa);
            c.rrect_stroke_a(x, y, 96.0, 48.0, 10.0, 1.6, colr, (if bad { 0.55 } else { 0.55 + 0.35 * tw }) * ca);
            if bad {
                if flag > 0.4 {
                    cross_mark(c, x + 20.0, y + 24.0, 13.0, VERM, 0.88 * flag * pa);
                    c.text(x + 64.0, y + 28.0, 12.0, &pre.f_mono, &format!("{:02}", i), 0.8, VERM, 0.88 * flag * pa, Align::Center);
                } else {
                    c.text(x + 48.0, y + 29.0, 13.0, &pre.f_mono, &format!("NODE {:02}", i), 0.7, BONE, 0.90 * ca, Align::Center);
                }
            } else {
                c.dot(x + 16.0, y + 16.0, 2.6, colr, (0.50 + 0.50 * tw) * pa);
                c.text(x + 48.0, y + 29.0, 13.0, &pre.f_mono, &format!("NODE {:02}", i), 0.7, BONE, 0.90 * pa, Align::Center);
                if i % 5 == 0 {
                    c.text(x + 48.0, y + 43.0, 8.5, &pre.f_mono, "SIGNED", 0.8, AMBER, 0.85 * pa, Align::Center);
                }
            }
        }
    }
    for k in 0..18usize {
        let pk = frac(u * 0.35 + k as f32 * 0.056);
        let x = lerp(848.0, 1768.0, pk);
        let y = 420.0 + (k % 4) as f32 * 78.0;
        c.dot(x, y, 2.2, JADE_HOT, 0.36 * (1.0 - (pk - 0.5).abs() * 1.2) * pa);
    }
    c.text(876.0, 812.0, 12.5, &pre.f_mono, "22 HONEST / 3 VALUES COMMITTED", 1.3, JADE, 0.94 * pa, Align::Left);
    c.text(1788.0, 812.0, 12.5, &pre.f_mono, "10 QUARANTINED / 0 CORRUPTED", 1.3, VERM, 0.94 * pa, Align::Right);
}

// ------------------------------------------------------------------ scene 03: reversible fleet

fn scene_reversible(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    kicker(c, pre, "03", "REVERSIBLE FLEET STATE", JADE, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 300.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.74, u))) * 20.0, 84.0, &pre.f_display, "FORWARD.", 0.0, BONE, env * smoothstep(0.14, 0.62, u), Align::Left);
    c.text(94.0, 388.0 - (1.0 - ease_out_cubic(smoothstep(0.28, 0.88, u))) * 20.0, 84.0, &pre.f_display, "UNCALL.", 0.0, JADE_HOT, env * smoothstep(0.28, 0.76, u), Align::Left);
    c.text(100.0, 438.0, 25.0, &pre.f_medium, "The whole fleet has a compiler-derived inverse.", 0.2, BONE, env * smoothstep(0.42, 0.90, u), Align::Left);
    c.text(100.0, 472.0, 13.0, &pre.f_mono, "src/fleet_state.cy / fleet_step <-> fleet_step_inv / NO SNAPSHOTS", 0.95, MUTED, 0.94 * env * smoothstep(0.52, 0.98, u), Align::Left);
    let rows = [
        ("6,494 gates / 1,984 wires / 0 garbage bits", JADE),
        ("0.0 J Landauer cost / reversible .cy circuit", AMBER),
        ("revcheck max |DELTA| = 0.000000", JADE),
        ("All-input prove: 402 ms (< 15 s budget)", JADE),
        ("Rollback erases bad state exactly / 0 delta", AMBER),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.72 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 536.0 + i as f32 * 39.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "Time travel is not a backup. It is the inverse circuit.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 860.0, 340.0, 964.0, 540.0, pa, JADE);
    c.text(896.0, 380.0, 13.5, &pre.f_mono, "32-NODE FLEET STATE / 384 WORDS / FORWARD <-> UNCALL", 1.35, AMBER, pa, Align::Left);
    c.text(1790.0, 380.0, 11.5, &pre.f_mono, "6,494 GATES", 1.2, JADE_HOT, 0.92 * pa, Align::Right);
    let is_rew = u >= 2.55;
    let fwd = smoothstep(0.45, 2.35, u);
    let rew = smoothstep(2.65, 4.45, u);
    let front = if !is_rew { fwd * 384.0 } else { (1.0 - rew) * 384.0 };
    let x0 = 904.0f32;
    let y0 = 412.0f32;
    let pitch_x = 35.0f32;
    let cw = 24.0f32;
    let pitch_y = 19.0f32;
    let ch = 12.0f32;
    for i in 0..384usize {
        let r = i / 24;
        let cc = i % 24;
        let x = x0 + cc as f32 * pitch_x;
        let y = y0 + r as f32 * pitch_y;
        let lit = (i as f32) < front;
        let near = (i as f32 - front).abs() < 2.0;
        let color = if near {
            if is_rew { VERM } else { JADE_HOT }
        } else if lit {
            JADE
        } else {
            BONE
        };
        let alpha = if near {
            1.0
        } else if lit {
            0.30 + 0.42 * (t * 3.1 + i as f32 * 0.19).sin().abs()
        } else {
            0.075
        };
        c.fill_rect(x, y, cw, ch, color, alpha * pa);
    }
    let wave_x = (x0 + (front / 24.0) * pitch_x * 1.0 - 8.0).min(1768.0).max(910.0);
    let wc = if is_rew { VERM } else { JADE_HOT };
    c.glow(wave_x, 562.0, 94.0, wc, 0.16 * pa);
    c.aline(wave_x, y0 - 8.0, wave_x, y0 + 312.0, wc, 0.72 * pa, 2.4);
    let bx0 = 900.0f32;
    let bx1 = 1790.0f32;
    let by = 744.0f32;
    c.aline(bx0, by, bx1, by, BONE, 0.20 * pa, 2.2);
    let prog = (front / 384.0).max(0.0).min(1.0);
    c.aline(bx0, by, lerp(bx0, bx1, prog), by, if is_rew { VERM } else { JADE }, 0.9 * pa, 3.4);
    c.dot(lerp(bx0, bx1, prog), by, 5.6, if is_rew { VERM } else { JADE_HOT }, 0.98 * pa);
    c.text(bx0, by + 26.0, 12.5, &pre.f_mono, "FORWARD / 0 GARBAGE BITS", 1.45, if !is_rew { JADE } else { MUTED }, 0.95 * pa, Align::Left);
    c.text(bx1, by + 26.0, 12.5, &pre.f_mono, "REWIND / UNCALL", 1.45, if is_rew { VERM } else { MUTED }, 0.95 * pa, Align::Right);
    c.text(900.0, 852.0, 56.0, &pre.f_display, "0.000000", 0.0, JADE_HOT, pa * smoothstep(1.05, 1.48, u).max(if is_rew { pa } else { 0.0 }), Align::Left);
    let ba = pa * smoothstep(1.15, 1.60, u);
    c.brackets(1450.0, 806.0, 340.0, 56.0, 14.0, 2.0, JADE, 0.80 * ba);
    check_mark(c, 1478.0, 833.0, 17.0, JADE_HOT, 0.95 * ba);
    c.text(1634.0, 840.0, 14.0, &pre.f_mono, "REVCHECK PASS", 1.45, JADE_HOT, 0.96 * ba, Align::Center);
}

// ------------------------------------------------------------------ scene 04: delay-tolerant relay

fn scene_relay(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "04", "DELAY-TOLERANT RELAY", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 300.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.74, u))) * 20.0, 82.0, &pre.f_display, "HOLD.", 0.0, BONE, env * smoothstep(0.14, 0.62, u), Align::Left);
    c.text(94.0, 388.0 - (1.0 - ease_out_cubic(smoothstep(0.26, 0.86, u))) * 20.0, 76.0, &pre.f_display, "HEAL. DELIVER.", 0.0, JADE_HOT, env * smoothstep(0.26, 0.74, u), Align::Left);
    c.text(100.0, 438.0, 25.0, &pre.f_medium, "Store-and-forward survives a split mesh.", 0.2, BONE, env * smoothstep(0.42, 0.90, u), Align::Left);
    c.text(100.0, 472.0, 13.0, &pre.f_mono, "PARTITION AT TICK 420 / HEAL AT TICK 920 / 2,400 TOTAL TICKS", 0.95, MUTED, 0.94 * env * smoothstep(0.52, 0.98, u), Align::Left);
    let rows = [
        ("86 / 86 bundles delivered", JADE),
        ("36 bundles held across the partition", AMBER),
        ("34 / 70 delivered before heal, 86 / 86 after", JADE),
        ("6,583 simulated link drops / 0 auth failures", JADE),
        ("Persistent ledger hash-chain verifies", JADE),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.72 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 540.0 + i as f32 * 38.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "No link? Hold it. Heal? Deliver it once.", 0.3, BONE, env * smoothstep(2.05, 2.50, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 840.0, 330.0, 1000.0, 550.0, pa, JADE);
    c.text(876.0, 372.0, 13.5, &pre.f_mono, "MESH TIMELINE / 2,400 TICKS / 32 NODES", 1.5, AMBER, pa, Align::Left);
    c.text(1804.0, 372.0, 11.5, &pre.f_mono, "86 / 86 DELIVERED", 1.2, JADE_HOT, 0.92 * pa, Align::Right);

    // Two 16-node clusters, split in the middle until heal.
    let lcx = 948.0f32;
    let rcx = 1732.0f32;
    let cy = 452.0f32;
    let p = smoothstep(0.40, 3.60, u);
    let tick = p * 2400.0;
    let split = tick >= 420.0 && tick < 920.0;
    let healed = tick >= 920.0;
    let draw_cluster = |c: &mut Canvas, cx: f32, start: usize, is_right: bool| {
        for r in 0..4usize {
            for cc in 0..4usize {
                let idx = start + r * 4 + cc;
                let x = cx + (cc as f32 - 1.5) * 34.0;
                let y = cy + (r as f32 - 1.5) * 30.0;
                let bad = idx % 3 == 2;
                let col = if bad { VERM } else { JADE };
                c.dot(x, y, 4.6, col, (0.72 + 0.25 * (u * 2.0 + idx as f32 * 0.2).sin().abs()) * pa);
                if cc < 3 {
                    let nx = cx + (cc as f32 - 0.5) * 34.0;
                    c.aline(x, y, nx, y, col, 0.16 * pa, 1.1);
                }
                if r < 3 {
                    let ny = cy + (r as f32 - 0.5) * 30.0;
                    c.aline(x, y, x, ny, col, 0.16 * pa, 1.1);
                }
            }
        }
        let label = if is_right { "RIGHT / 16 NODES" } else { "LEFT / 16 NODES" };
        c.text(cx, cy + 104.0, 11.5, &pre.f_mono, label, 1.2, MUTED, 0.9 * pa, Align::Center);
    };
    draw_cluster(c, lcx, 0, false);
    draw_cluster(c, rcx, 16, true);
    if split {
        let wall_a = 0.55 * pa;
        c.dashed_a(1340.0, 398.0, 1340.0, 544.0, VERM, wall_a, 2.2, 6.0, 6.0);
        c.text(1340.0, 386.0, 12.0, &pre.f_mono, "PARTITION", 1.8, VERM, 0.95 * pa, Align::Center);
        for i in 0..36usize {
            let h1 = hash01(i as f32 * 0.731 + 0.17);
            let h2 = hash01(i as f32 * 1.913 + 2.7);
            let x = 1248.0 + h1 * 184.0;
            let y = 408.0 + h2 * 130.0;
            c.fill_rect(x, y, 7.0, 7.0, AMBER, (0.55 + 0.35 * (u * 3.0 + i as f32).sin().abs()) * pa);
        }
        c.text(1340.0, 566.0, 13.5, &pre.f_mono, "36 HELD", 1.7, AMBER, 0.95 * pa, Align::Center);
    } else if healed {
        for i in 0..20usize {
            let h1 = hash01(i as f32 * 0.731 + 0.17);
            let h2 = hash01(i as f32 * 1.913 + 2.7);
            let pk = frac((tick - 920.0) / 900.0 + h1 * 0.8);
            let x = lerp(1248.0 + h2 * 60.0, rcx, pk);
            let y = lerp(cy - 30.0 + h1 * 60.0, cy, pk);
            c.dot(x, y, 2.8, JADE_HOT, 0.55 * (1.0 - pk * 0.5) * pa);
        }
        c.text(1340.0, 528.0, 12.5, &pre.f_mono, "HEALED / FLUSHING", 1.4, JADE_HOT, 0.92 * pa, Align::Center);
    } else {
        c.aline(1060.0, cy, 1600.0, cy, JADE, 0.14 * pa, 1.4);
    }

    // Timeline bar.
    let x0 = 876.0f32;
    let x1 = 1804.0f32;
    let by = 606.0f32;
    c.fill_rect(lerp(x0, x1, 420.0 / 2400.0), by - 8.0, (500.0 / 2400.0) * (x1 - x0), 16.0, VERM, 0.16 * pa);
    c.aline(x0, by, x1, by, BONE, 0.20 * pa, 2.4);
    c.aline(x0, by, lerp(x0, x1, p), by, JADE, 0.92 * pa, 3.4);
    c.dot(lerp(x0, x1, p), by, 6.0, JADE_HOT, 0.98 * pa);
    for &(tk, label) in &[(0.0f32, "0"), (420.0, "420 / SPLIT"), (920.0, "920 / HEAL"), (2400.0, "2,400")] {
        let x = lerp(x0, x1, tk / 2400.0);
        c.hline(x, by, 1.4, 14.0, BONE, 0.26 * pa);
        let align = if tk == 0.0 { Align::Left } else if tk == 2400.0 { Align::Right } else { Align::Center };
        c.text(x, by + 26.0, 11.5, &pre.f_mono, label, 0.9, if tk == 420.0 { VERM } else if tk == 920.0 { JADE } else { MUTED }, 0.92 * pa, align);
    }
    c.text(876.0, 834.0, 58.0, &pre.f_display, "86 / 86", 0.0, JADE_HOT, env * smoothstep(1.15, 1.75, u), Align::Left);
    c.text(1110.0, 814.0, 13.0, &pre.f_mono, "BUNDLES DELIVERED / 0 PENDING", 1.3, BONE, 0.94 * env * smoothstep(1.25, 1.75, u), Align::Left);
    let ba = pa * smoothstep(1.20, 1.70, u);
    c.brackets(1450.0, 794.0, 354.0, 56.0, 14.0, 2.0, JADE, 0.80 * ba);
    check_mark(c, 1478.0, 821.0, 17.0, JADE_HOT, 0.95 * ba);
    c.text(1632.0, 829.0, 13.5, &pre.f_mono, "HEALED / 0 PENDING", 1.35, JADE_HOT, 0.96 * ba, Align::Center);
}

// ------------------------------------------------------------------ scene 05: silicon + attestation

fn parity_wave(x: f32) -> f32 {
    0.55 * (x * 6.4).sin() + 0.28 * (x * 13.7 + 1.1).sin() + 0.17 * (x * 23.1 + 0.4).sin()
}

fn scene_silicon(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "05", "SILICON + ATTESTATION", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 300.0 - (1.0 - ease_out_cubic(smoothstep(0.16, 0.78, u))) * 20.0, 80.0, &pre.f_display, "ANE + METAL.", 0.0, BONE, env * smoothstep(0.16, 0.66, u), Align::Left);
    c.text(94.0, 386.0 - (1.0 - ease_out_cubic(smoothstep(0.28, 0.88, u))) * 20.0, 80.0, &pre.f_display, "SAME ANSWER.", 0.0, JADE_HOT, env * smoothstep(0.28, 0.76, u), Align::Left);
    c.text(100.0, 438.0, 24.0, &pre.f_medium, "Apple silicon parity and hardware-backed attestation.", 0.2, BONE, env * smoothstep(0.42, 0.90, u), Align::Left);
    c.text(100.0, 472.0, 13.0, &pre.f_mono, "ANE fn == METAL gpu fn / SECURE ENCLAVE P-256 / FAIL CLOSED", 0.95, MUTED, 0.94 * env * smoothstep(0.52, 0.98, u), Align::Left);
    let rows = [
        ("ANE argmax 54 / Metal GPU argmax 54", JADE),
        ("Hardware parity difference: 0.0", AMBER),
        ("Secure Enclave P-256 attestation verified", JADE),
        ("Tampered attestation signature rejected", VERM),
        ("Remote mesh + PCC offload witness-chained", JADE),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.72 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 530.0 + i as f32 * 38.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    let am = env * smoothstep(0.72, 1.22, u);
    c.glow(170.0, 790.0, 180.0, JADE, 0.10 * am);
    c.text(94.0, 846.0, 126.0, &pre.f_accent, "0.0", 0.0, JADE_HOT, am, Align::Left);
    c.text(332.0, 742.0, 15.0, &pre.f_mono, "DIFFERENCE / ANE vs METAL GPU", 1.6, AMBER, env * smoothstep(0.88, 1.32, u), Align::Left);
    c.text(332.0, 776.0, 25.0, &pre.f_medium, "Hardware parity matched.", 0.2, BONE, env * smoothstep(1.00, 1.44, u), Align::Left);
    c.text(332.0, 806.0, 12.5, &pre.f_mono, "ANE OUTPUT == METAL OUTPUT / 0.0 DELTA", 1.2, MUTED, 0.9 * env * smoothstep(1.08, 1.50, u), Align::Left);
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "Two silicon paths. One attested result.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 860.0, 330.0, 964.0, 540.0, pa, JADE);
    c.text(896.0, 372.0, 13.5, &pre.f_mono, "DUAL PATH EXECUTION / PARITY + ATTESTATION", 1.4, AMBER, pa, Align::Left);
    c.text(1790.0, 372.0, 11.5, &pre.f_mono, "PARITY 0.0", 1.2, JADE_HOT, 0.92 * pa, Align::Right);
    let gx0 = 1010.0f32;
    let gx1 = 1740.0f32;
    let p = smoothstep(0.35, 3.00, u);
    let scan_x = lerp(gx0, gx1, p);
    c.aline(scan_x, 410.0, scan_x, 608.0, BONE, 0.18 * pa, 1.6);

    let draw_lane = |c: &mut Canvas, yc: f32, col: Col, title: &str, sub: &str| {
        c.dashed_a(1000.0, yc, 1740.0, yc, BONE, 0.12 * pa, 1.0, 6.0, 7.0);
        c.text(892.0, yc - 8.0, 14.0, &pre.f_mono, title, 1.3, col, 0.95 * pa, Align::Left);
        c.text(892.0, yc + 12.0, 10.5, &pre.f_mono, sub, 1.0, MUTED, 0.9 * pa, Align::Left);
        let n = 220usize;
        let mut prev: Option<(f32, f32)> = None;
        for i in 0..=n {
            let fr = i as f32 / n as f32;
            if fr > p + 0.0001 {
                break;
            }
            let x = lerp(gx0, gx1, fr);
            let y = yc - parity_wave(fr * 6.4) * 25.0;
            if let Some((px, py)) = prev {
                c.aline(px, py, x, y, col, 0.94 * pa, 3.0);
            }
            prev = Some((x, y));
        }
        if let Some((tx, ty)) = prev {
            c.glow(tx, ty, 24.0, col, 0.22 * pa);
            c.dot(tx, ty, 4.6, BONE, 0.96 * pa);
        }
    };
    draw_lane(c, 446.0, JADE_HOT, "ANE", "fn / HWX");
    draw_lane(c, 548.0, CYAN, "METAL GPU", "gpu fn");
    c.hline(896.0, 604.0, 894.0, 1.0, BONE, 0.14 * pa);

    let aa = pa * smoothstep(0.95, 1.45, u);
    c.fill_rect(900.0, 628.0, 888.0, 208.0, INK, 0.42 * aa);
    c.brackets(900.0, 628.0, 888.0, 208.0, 16.0, 1.8, AMBER, 0.70 * aa);
    check_mark(c, 936.0, 678.0, 20.0, JADE_HOT, 0.95 * aa);
    c.text(970.0, 680.0, 17.0, &pre.f_mono, "SECURE ENCLAVE P-256 / ATTESTATION VERIFIED", 1.45, JADE_HOT, 0.96 * aa, Align::Left);
    c.text(970.0, 712.0, 11.5, &pre.f_mono, "FINGERPRINT 575f2a1823d424ac63b236f5f2605f4f1933b7988c3a2f479fe5c9901a19c8b6", 0.3, BONE, 0.86 * aa, Align::Left);
    c.text(970.0, 742.0, 12.5, &pre.f_mono, "TAMPERED ATTESTATION -> REJECTED", 1.3, VERM, 0.94 * aa, Align::Left);
    c.text(970.0, 772.0, 12.0, &pre.f_mono, "REMOTE MESH + PCC OFFLOAD / 7 WITNESS ENTRIES ON CHAIN", 1.1, MUTED, 0.90 * aa, Align::Left);
    c.text(970.0, 802.0, 12.0, &pre.f_mono, "ANE ARGMAX 54 == METAL ARGMAX 54 / 0.0 PARITY", 1.1, JADE, 0.90 * aa, Align::Left);
}

// ------------------------------------------------------------------ scene 06: fail-closed proof

fn scene_closed(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "06", "FAIL-CLOSED", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 296.0 - (1.0 - ease_out_cubic(smoothstep(0.16, 0.78, u))) * 20.0, 84.0, &pre.f_display, "FAIL-CLOSED.", 0.0, BONE, env * smoothstep(0.16, 0.66, u), Align::Left);
    c.text(100.0, 348.0, 24.0, &pre.f_medium, "No cloud. No leader. No silent fallback.", 0.2, BONE, env * smoothstep(0.30, 0.78, u), Align::Left);
    c.text(100.0, 382.0, 13.0, &pre.f_mono, "COYOTE-NOMAD / FAIL-CLOSED PROOF HARNESS / 11 PROOF SECTIONS", 0.95, MUTED, 0.94 * env * smoothstep(0.38, 0.84, u), Align::Left);

    let pa = env * smoothstep(0.24, 0.68, u);
    if pa > 0.0 {
        glass_panel(c, 96.0, 432.0, 900.0, 424.0, pa, JADE);
        c.text(128.0, 468.0, 12.0, &pre.f_mono, "make prove / ALL COYOTE-NOMAD PROOFS PASSED", 1.3, AMBER, 0.9 * pa, Align::Left);
        let rows: [(bool, &str); 7] = [
            (true, "0 hot-loop allocations / 2,400 live ticks"),
            (true, "0.204 ms median tick / 32-node mesh"),
            (true, "22 / 32 signed Ed25519 quorum per commit"),
            (true, "10 malicious quarantined / 0 corrupted commits"),
            (false, "Tampered frame, wrong key or replay -> REJECTED"),
            (false, "Missing or mismatched identity -> REJECTED"),
            (true, "ALL COYOTE-NOMAD PROOFS PASSED"),
        ];
        for (i, &(pass, line)) in rows.iter().enumerate() {
            let ts = 0.40 + i as f32 * 0.27;
            let a = pa * smoothstep(ts, ts + 0.26, u);
            if a <= 0.005 {
                continue;
            }
            let y = 504.0 + i as f32 * 41.0;
            let col = if pass { JADE } else { VERM };
            if !pass {
                c.fill_rect(116.0, y - 25.0, 868.0, 36.0, VERM, 0.055 * a);
                c.hline(116.0, y - 25.0, 868.0, 1.0, VERM, 0.22 * a);
                c.hline(116.0, y + 11.0, 868.0, 1.0, VERM, 0.22 * a);
            }
            if pass {
                check_mark(c, 134.0, y - 5.0, 18.0, col, 0.95 * a);
            } else {
                cross_mark(c, 134.0, y - 5.0, 17.0, col, 0.95 * a);
            }
            c.text(164.0, y, 16.0, &pre.f_mono, line, 0.4, BONE, 0.94 * a, Align::Left);
            c.text(960.0, y, 12.0, &pre.f_mono, if pass { "PASS" } else { "REJECT" }, 1.4, col, 0.95 * a, Align::Right);
        }
    }

    let sa = env * smoothstep(0.38, 0.88, u);
    if sa > 0.0 {
        c.fill_rect(1270.0, 408.0, 540.0, 448.0, INK, 0.50 * sa);
        c.brackets(1270.0, 408.0, 540.0, 448.0, 26.0, 2.2, JADE, 0.72 * sa);
        c.text(1540.0, 456.0, 13.5, &pre.f_mono, "VERIFICATION / RESULT", 2.0, AMBER, 0.95 * sa, Align::Center);
        c.text(1540.0, 594.0, 112.0, &pre.f_display, "PASS", 0.0, JADE_HOT, sa, Align::Center);
        c.text(1540.0, 634.0, 14.0, &pre.f_mono, "ALL PROOFS EXIT 0", 1.7, BONE, 0.92 * sa, Align::Center);
        c.hline(1310.0, 666.0, 460.0, 1.0, BONE, 0.18 * sa);
        c.text(1540.0, 708.0, 18.0, &pre.f_mono, "0 CORRUPTED COMMITS", 1.3, JADE_HOT, 0.95 * sa, Align::Center);
        c.text(1540.0, 742.0, 18.0, &pre.f_mono, "0 SILENT FALLBACKS", 1.3, JADE_HOT, 0.95 * sa, Align::Center);
        c.brackets(1320.0, 774.0, 440.0, 58.0, 14.0, 2.0, JADE, 0.78 * sa);
        check_mark(c, 1350.0, 804.0, 17.0, JADE_HOT, 0.95 * sa);
        c.text(1560.0, 809.0, 12.0, &pre.f_mono, "22/32 QUORUM / ED25519 SIGNED", 1.0, JADE_HOT, 0.96 * sa, Align::Center);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "If a proof fails, the answer stops. No silent fallback.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);
}

// ------------------------------------------------------------------ scene 07: the mesh

fn stat_card(
    c: &mut Canvas,
    pre: &Pre,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    label: &str,
    col: Col,
    a: f32,
) {
    if a <= 0.0 {
        return;
    }
    c.fill_rect(x, y, w, h, INK, 0.72 * a);
    c.hline(x + 2.0, y + 1.5, w - 4.0, 1.0, BONE, 0.16 * a);
    c.brackets(x, y, w, h, 22.0, 2.2, col, 0.74 * a);
    c.text(x + 30.0, y + 44.0, 13.0, &pre.f_mono, label, 1.8, AMBER, 0.94 * a, Align::Left);
}

fn scene_mesh(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "07", "THE MESH", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 280.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.74, u))) * 20.0, 86.0, &pre.f_display, "32 NODES.", 0.0, BONE, env * smoothstep(0.14, 0.62, u), Align::Left);
    c.text(94.0, 354.0 - (1.0 - ease_out_cubic(smoothstep(0.24, 0.84, u))) * 20.0, 64.0, &pre.f_display, "ONE MESH.", 0.0, JADE_HOT, env * smoothstep(0.24, 0.72, u), Align::Left);
    c.text(100.0, 396.0, 13.5, &pre.f_mono, "COYOTE-NOMAD / DECENTRALIZED MESH OS / .CY + PURE RUST", 1.2, MUTED, 0.94 * env * smoothstep(0.38, 0.84, u), Align::Left);

    let x = [96.0f32, 694.0, 1292.0];
    let y = 450.0f32;
    let w = 544.0f32;
    let h = 390.0f32;

    // Card 1: zero allocations.
    let c1 = env * smoothstep(0.28, 0.70, u);
    let dy1 = (1.0 - ease_out_cubic(smoothstep(0.28, 0.86, u))) * 20.0;
    stat_card(c, pre, x[0], y + dy1, w, h, "ZERO MEMORY HICCUPS", JADE, c1);
    c.glow(x[0] + 112.0, y + 150.0 + dy1, 130.0, JADE, 0.10 * c1);
    c.text(x[0] + 26.0, y + 190.0 + dy1, 150.0, &pre.f_accent, "0", 0.0, JADE_HOT, c1, Align::Left);
    c.text(x[0] + 30.0, y + 242.0 + dy1, 15.5, &pre.f_mono, "heap allocations", 0.7, BONE, 0.95 * c1, Align::Left);
    c.text(x[0] + 30.0, y + 270.0 + dy1, 15.5, &pre.f_mono, "over 2,400 live ticks", 0.7, BONE, 0.95 * c1, Align::Left);
    c.hline(x[0] + 30.0, y + 294.0 + dy1, w - 60.0, 1.0, BONE, 0.14 * c1);
    c.text(x[0] + 30.0, y + 322.0 + dy1, 11.5, &pre.f_mono, "PURE RUST HOT LOOP", 1.3, JADE, 0.94 * c1, Align::Left);
    c.text(x[0] + 30.0, y + 346.0 + dy1, 11.5, &pre.f_mono, "NO GC / NO RUNTIME PAUSE", 1.3, MUTED, 0.92 * c1, Align::Left);

    // Card 2: signed consensus.
    let c2 = env * smoothstep(0.46, 0.88, u);
    let dy2 = (1.0 - ease_out_cubic(smoothstep(0.46, 1.04, u))) * 20.0;
    stat_card(c, pre, x[1], y + dy2, w, h, "SIGNED CONSENSUS", JADE, c2);
    let p2 = ease_out_cubic(smoothstep(0.85, 1.95, u));
    let quorum = (22.0 * p2).round() as i32;
    c.text(x[1] + 26.0, y + 186.0 + dy2, 80.0, &pre.f_display, &format!("{} / 32", quorum), 0.0, JADE_HOT, c2, Align::Left);
    c.text(x[1] + 30.0, y + 238.0 + dy2, 15.5, &pre.f_mono, "signed Ed25519 quorum", 0.7, BONE, 0.95 * c2, Align::Left);
    c.text(x[1] + 30.0, y + 266.0 + dy2, 15.5, &pre.f_mono, "10 malicious quarantined", 0.7, AMBER_HOT, 0.95 * c2, Align::Left);
    c.hline(x[1] + 30.0, y + 294.0 + dy2, w - 60.0, 1.0, BONE, 0.14 * c2);
    c.text(x[1] + 30.0, y + 322.0 + dy2, 11.5, &pre.f_mono, "0 CORRUPTED COMMITS", 1.3, JADE, 0.94 * c2, Align::Left);
    c.text(x[1] + 30.0, y + 346.0 + dy2, 11.5, &pre.f_mono, "ROTATING PROPOSER / 22-VOTE QUORUM", 1.3, MUTED, 0.92 * c2, Align::Left);

    // Card 3: delay-tolerant relay.
    let c3 = env * smoothstep(0.64, 1.06, u);
    let dy3 = (1.0 - ease_out_cubic(smoothstep(0.64, 1.22, u))) * 20.0;
    stat_card(c, pre, x[2], y + dy3, w, h, "DELAY-TOLERANT RELAY", AMBER, c3);
    let p3 = ease_out_cubic(smoothstep(1.05, 2.15, u));
    let delivered = (86.0 * p3).round() as i32;
    c.text(x[2] + 26.0, y + 190.0 + dy3, 86.0, &pre.f_display, &format!("{} / 86", delivered), 0.0, JADE_HOT, c3, Align::Left);
    c.text(x[2] + 30.0, y + 238.0 + dy3, 15.5, &pre.f_mono, "bundles delivered", 0.7, BONE, 0.95 * c3, Align::Left);
    c.text(x[2] + 30.0, y + 266.0 + dy3, 15.5, &pre.f_mono, "36 held across partition", 0.7, AMBER_HOT, 0.95 * c3, Align::Left);
    c.hline(x[2] + 30.0, y + 294.0 + dy3, w - 60.0, 1.0, BONE, 0.14 * c3);
    c.text(x[2] + 30.0, y + 322.0 + dy3, 11.5, &pre.f_mono, "PERSISTENT HASH-CHAINED LEDGER", 1.3, JADE, 0.94 * c3, Align::Left);
    c.text(x[2] + 30.0, y + 346.0 + dy3, 11.5, &pre.f_mono, "STORE. HEAL. DELIVER ONCE.", 1.3, MUTED, 0.92 * c3, Align::Left);

    c.text(960.0, 912.0, 23.0, &pre.f_medium, "Built for disconnected fleets. Verified by a fail-closed harness.", 0.2, BONE, env * smoothstep(1.80, 2.30, u), Align::Center);
}

// ------------------------------------------------------------------ scene 08: end card

fn scene_end(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let a = env * smoothstep(0.08, 0.62, u);
    c.fill_rect(0.0, 0.0, 1920.0, 1080.0, INK, 0.34 * a);
    c.fill_rect(0.0, 120.0, 1920.0, 800.0, INK, 0.26 * a);
    c.glow(960.0, 330.0, 400.0, JADE, 0.10 * a);
    c.ring_a(960.0, 352.0, 292.0, 1.0, BONE, 0.09 * a);
    c.ring_a(960.0, 352.0, 330.0, 1.6, AMBER, 0.10 * a);
    for i in 0..16 {
        let ang = -PI * 0.5 + i as f32 * TAU / 16.0 + t * 0.10;
        let x = 960.0 + 640.0 * ang.cos();
        let y = 350.0 + 220.0 * ang.sin();
        let col = if i % 4 == 0 { AMBER } else { JADE };
        c.dot(x, y, 4.0, col, (0.50 + 0.35 * (i as f32 * 0.8 + t * 1.6).sin().abs()) * a);
    }

    c.text(960.0, 164.0, 14.0, &pre.f_mono, "COYOTE-NOMAD / DECENTRALIZED MESH OS FILM 2026", 2.2, JADE, 0.95 * a, Align::Center);
    let title = "coyote-nomad";
    let tsize = 150.0f32;
    let ty = 348.0 - (1.0 - ease_out_cubic(smoothstep(0.12, 0.80, u))) * 26.0;
    c.text_sh(960.0, ty, tsize, &pre.f_accent, title, 0.0, BONE, a, Align::Center);
    let tw = pre.f_accent.width(tsize, title, 0.0);
    let up = ease_out_cubic(smoothstep(0.40, 1.05, u));
    c.fill_rect(960.0 - tw * 0.5 * up, 386.0, tw * up, 5.0, VERM, 0.95 * a);
    c.text_sh(960.0, 466.0, 48.0, &pre.f_display, "NO CLOUD. NO LEADER. NO PYTHON.", 0.5, JADE_HOT, a * smoothstep(0.35, 0.90, u), Align::Center);
    c.text(960.0, 520.0, 26.0, &pre.f_medium, "Signed consensus. Reversible math. Real-time reflexes.", 0.2, BONE, a * smoothstep(0.48, 1.00, u), Align::Center);
    c.text(960.0, 556.0, 13.5, &pre.f_mono, "32-NODE ED25519 CONSENSUS / AES-256-GCM UDP / REVERSIBLE .CY", 1.4, MUTED, a * smoothstep(0.58, 1.10, u), Align::Center);

    let chips = [
        ("32 NODES", JADE),
        ("22/32 QUORUM", JADE),
        ("0 ALLOCATIONS", JADE),
        ("0.204 ms TICK", JADE),
        ("0 CORRUPTED", CYAN),
    ];
    let mut widths = [0.0f32; 5];
    let mut total = 0.0f32;
    for (i, &(label, _)) in chips.iter().enumerate() {
        widths[i] = pre.f_mono.width(13.0, label, 1.1) + 44.0;
        total += widths[i];
    }
    total += 16.0 * 4.0;
    let mut cx = 960.0 - total * 0.5;
    for (i, &(label, col)) in chips.iter().enumerate() {
        let ca = a * smoothstep(0.72 + i as f32 * 0.10, 0.98 + i as f32 * 0.10, u);
        let chip_w = widths[i];
        c.fill_rect(cx, 598.0, chip_w, 50.0, INK, 0.58 * ca);
        c.rrect_stroke_a(cx, 598.0, chip_w, 50.0, 12.0, 1.6, col, 0.74 * ca);
        c.text(cx + chip_w * 0.5, 630.0, 13.0, &pre.f_mono, label, 1.1, BONE, 0.96 * ca, Align::Center);
        cx += chip_w + 16.0;
    }
    c.hline(680.0, 688.0, 560.0, 1.0, BONE, 0.16 * a);
    c.text(960.0, 738.0, 23.0, &pre.f_mono, "github.com/savageAZfck/coyote-nomad", 1.2, JADE_HOT, a * smoothstep(1.20, 1.65, u), Align::Center);
    c.text(960.0, 776.0, 14.0, &pre.f_mono, "CODE + VERIFICATION HARNESS IN THE REPOSITORY", 1.3, BONE, 0.95 * a * smoothstep(1.32, 1.78, u), Align::Center);
    let ta = 0.88 * a * smoothstep(1.45, 1.90, u);
    c.text(960.0, 818.0, 12.5, &pre.f_mono, "#Robotics #DroneSwarm #RustLang #SystemsEngineering #AppleSilicon", 0.8, MUTED, ta, Align::Center);
    c.text(960.0, 842.0, 12.5, &pre.f_mono, "#ReversibleComputing #DefenseTech #BuildInPublic #MeshNetworks", 0.8, MUTED, ta, Align::Center);
}

// ------------------------------------------------------------------ frame assembly

fn render_frame(c: &mut Canvas, pre: &Pre, t: f32) -> f32 {
    let (scene, u) = locate(t);
    let dur = scene_dur(scene);
    paint_background(c, pre, scene, u, t);
    let env = (0.18 + 0.82 * ease_out_cubic(smoothstep(0.0, 0.42, u)))
        * (1.0 - smoothstep(dur - 0.42, dur - 0.04, u));
    dust_layer(c, pre, t, 0.85 * env.max(0.25));
    match scene {
        0 => scene_hook(c, pre, u, t, env),
        1 => scene_consensus(c, pre, u, t, env),
        2 => scene_udp(c, pre, u, t, env),
        3 => scene_reversible(c, pre, u, t, env),
        4 => scene_relay(c, pre, u, t, env),
        5 => scene_silicon(c, pre, u, t, env),
        6 => scene_closed(c, pre, u, t, env),
        7 => scene_mesh(c, pre, u, t, env),
        _ => scene_end(c, pre, u, t, env),
    }
    chrome(c, pre, scene, u);
    let fade_in = smoothstep(0.0, 0.70, t);
    let fade_out = 1.0 - smoothstep(FILM_LEN - 1.30, FILM_LEN - 0.08, t);
    fade_in * fade_out
}

// ------------------------------------------------------------------ render driver

fn find_ffmpeg() -> String {
    if let Ok(p) = std::env::var("FFMPEG") {
        if !p.is_empty() {
            return p;
        }
    }
    for p in ["/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg"] {
        if std::path::Path::new(p).exists() {
            return p.to_string();
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        if let Ok(rd) = std::fs::read_dir(format!("{}/Library/Python", home)) {
            for v in rd.flatten() {
                let base = v.path().join("lib/python/site-packages/imageio_ffmpeg/binaries");
                if let Ok(rd3) = std::fs::read_dir(base) {
                    for f in rd3.flatten() {
                        let p = f.path();
                        if p.is_file()
                            && p.file_name()
                                .map(|n| n.to_string_lossy().starts_with("ffmpeg"))
                                .unwrap_or(false)
                        {
                            return p.to_string_lossy().to_string();
                        }
                    }
                }
            }
        }
    }
    "ffmpeg".to_string()
}

fn write_ppm(path: &str, w: usize, h: usize, rgb: &[u8]) {
    let mut f = std::fs::File::create(path).expect("create ppm");
    f.write_all(format!("P6\n{} {}\n255\n", w, h).as_bytes()).expect("ppm header");
    f.write_all(rgb).expect("ppm body");
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let t_start = Instant::now();

    if args.len() >= 2 && args[1] == "stills" {
        let dir = if args.len() >= 3 {
            args[2].clone()
        } else {
            "build/nomad_stills".to_string()
        };
        let w: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(3840);
        let h: usize = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(2160);
        std::fs::create_dir_all(&dir).expect("create stills dir");
        let pre = Pre::build();
        eprintln!("precompute done in {:.2}s", t_start.elapsed().as_secs_f32());
        let mut c = Canvas::new(w, h);
        let mut out = vec![0u8; w * h * 3];
        let dither = build_dither();
        let times = [
            2.2f32, 4.3, 6.6, 9.8, 13.0, 15.2, 17.2, 20.0, 22.6, 25.6, 28.6, 31.2, 34.6, 37.2, 39.6, 42.4, 45.0, 47.0,
        ];
        for &t in &times {
            let t0 = Instant::now();
            let fade = render_frame(&mut c, &pre, t);
            frame_to_rgb(&c, fade, &dither, &mut out);
            let path = format!("{}/still_{:05.1}.ppm", dir, t);
            write_ppm(&path, w, h, &out);
            eprintln!("still t={:.1}s -> {} ({:.2}s)", t, path, t0.elapsed().as_secs_f32());
        }
        return;
    }

    let out = args.get(1).cloned().unwrap_or_else(|| "build/coyote_nomad_film_4k60.mp4".to_string());
    let w: usize = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3840);
    let h: usize = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(2160);
    let fps: u32 = args.get(4).and_then(|s| s.parse().ok()).unwrap_or(60);
    let seconds: f32 = args.get(5).and_then(|s| s.parse().ok()).unwrap_or(FILM_LEN);
    let total = (seconds * fps as f32).round() as usize;

    let pre = Arc::new(Pre::build());
    eprintln!(
        "precompute done in {:.2}s ({} x {} @ {} fps, {} frames)",
        t_start.elapsed().as_secs_f32(),
        w,
        h,
        fps,
        total
    );

    std::fs::create_dir_all("build").expect("build dir");
    let wav_path = format!("build/nomad_audio_{}x{}.wav", w, h);
    audio::write_wav(&wav_path);
    let ffmpeg = find_ffmpeg();
    let mut child = Command::new(&ffmpeg)
        .args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            &format!("{}x{}", w, h),
            "-r",
            &fps.to_string(),
            "-i",
            "-",
            "-i",
            &wav_path,
            "-vf",
            "scale=out_color_matrix=bt709:out_range=tv",
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            "15",
            "-profile:v",
            "high",
            "-pix_fmt",
            "yuv420p",
            "-colorspace",
            "bt709",
            "-color_primaries",
            "bt709",
            "-color_trc",
            "bt709",
            "-c:a",
            "aac",
            "-b:a",
            "256k",
            "-ar",
            "48000",
            "-ac",
            "2",
            "-shortest",
            "-movflags",
            "+faststart",
            &out,
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("spawn ffmpeg ({}): {}", ffmpeg, e));
    let mut stdin = child.stdin.take().unwrap();

    let dither = Arc::new(build_dither());
    let next = Arc::new(AtomicUsize::new(0));
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let workers = cpus.saturating_sub(2).max(1).min(6);
    let frame_bytes = w * h * 3;
    let (tx, rx) = mpsc::sync_channel::<(usize, Vec<u8>)>(workers * 2);
    let (free_tx, free_rx) = mpsc::sync_channel::<Vec<u8>>(workers * 3);
    for _ in 0..workers * 2 {
        let _ = free_tx.send(vec![0u8; frame_bytes]);
    }
    let free_rx = Arc::new(Mutex::new(free_rx));
    let t_render = Instant::now();
    let mut handles = Vec::new();
    for _ in 0..workers {
        let pre = pre.clone();
        let dither = dither.clone();
        let next = next.clone();
        let tx = tx.clone();
        let free_rx = free_rx.clone();
        handles.push(std::thread::spawn(move || {
            let mut canvas = Canvas::new(w, h);
            loop {
                let f = next.fetch_add(1, Ordering::Relaxed);
                if f >= total {
                    break;
                }
                let t = f as f32 / fps as f32;
                let fade = render_frame(&mut canvas, &pre, t);
                let mut buf = loop {
                    match free_rx.lock().unwrap().recv() {
                        Ok(b) => break b,
                        Err(_) => break vec![0u8; frame_bytes],
                    }
                };
                frame_to_rgb(&canvas, fade, &dither, &mut buf);
                if tx.send((f, buf)).is_err() {
                    break;
                }
            }
        }));
    }
    drop(tx);
    let mut pending: BTreeMap<usize, Vec<u8>> = BTreeMap::new();
    let mut next_write = 0usize;
    for (f, data) in rx {
        pending.insert(f, data);
        while let Some(frame) = pending.remove(&next_write) {
            stdin.write_all(&frame).expect("write frame to ffmpeg");
            let _ = free_tx.send(frame);
            next_write += 1;
            if next_write % 60 == 0 || next_write == total {
                let el = t_render.elapsed().as_secs_f32();
                let rate = next_write as f32 / el.max(0.001);
                eprintln!(
                    "frame {}/{} ({:.1}%)  {:.1} fps  eta {:.0}s",
                    next_write,
                    total,
                    100.0 * next_write as f32 / total as f32,
                    rate,
                    (total - next_write) as f32 / rate.max(0.01)
                );
            }
        }
    }
    for hnd in handles {
        let _ = hnd.join();
    }
    drop(stdin);
    let status = child.wait().expect("wait ffmpeg");
    if !status.success() {
        eprintln!("ffmpeg failed: {}", status);
        std::process::exit(1);
    }
    println!(
        "wrote {} ({} frames, {} fps, {}x{}, {} workers) in {:.1}s",
        out,
        total,
        fps,
        w,
        h,
        workers,
        t_start.elapsed().as_secs_f32()
    );
}
