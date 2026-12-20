// S.Y.N.A.P.S.E swarm film 2026: 48-second 4K showcase renderer (pure Rust, std only).
// Art direction: cinematic dark storm / silicon bioluminescence with editorial
// typography, live data visuals and a precise proof-receipt layer. Every
// headline number comes from the S.Y.N.A.P.S.E launch copy and the verified
// coyote-nomad proof harness.
//
// Usage:
//   swarm_film [out.mp4] [width height fps seconds]
//   swarm_film stills <dir> [width height]
// Defaults: film/build/sypnapse_swarm_film_4k60.mp4, 3840x2160, 60 fps, 48 s.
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
    ("00", "THE HOUSE OF CARDS"),
    ("01", "ZERO ALLOCATIONS"),
    ("02", "INSTANT REFLEXES"),
    ("03", "REVERSIBLE MATH"),
    ("04", "TIME TRAVEL"),
    ("05", "SILICON PARITY"),
    ("06", "FAIL-CLOSED"),
    ("07", "THE SWARM"),
    ("08", "S.Y.N.A.P.S.E."),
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
        let font_dir = std::env::var("SWARM_FONTS").unwrap_or_else(|_| "fonts".to_string());
        let asset_dir = std::env::var("SWARM_PLATES").unwrap_or_else(|_| "assets".to_string());
        let names = ["a", "e", "c", "a", "c", "e", "c", "g", "g"];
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
    SceneCfg { exposure: 0.80, left_dark: 0.68, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.30, vig: 0.46, tint: [0.98, 1.03, 1.04], sat: 1.08, contrast: 1.10, zoom0: 1.16, zoom1: 1.24, pan0: (0.000, 0.010), pan1: (0.020, -0.010) },
    SceneCfg { exposure: 0.74, left_dark: 0.78, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.24, vig: 0.44, tint: [0.99, 1.03, 1.03], sat: 1.08, contrast: 1.10, zoom0: 1.18, zoom1: 1.27, pan0: (-0.020, 0.010), pan1: (0.015, -0.010) },
    SceneCfg { exposure: 0.84, left_dark: 0.76, right_dark: 0.0, top_dark: 0.25, bottom_dark: 0.26, vig: 0.46, tint: [1.00, 1.03, 1.02], sat: 1.08, contrast: 1.10, zoom0: 1.20, zoom1: 1.28, pan0: (0.000, 0.000), pan1: (0.020, -0.010) },
    SceneCfg { exposure: 0.72, left_dark: 0.58, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.28, vig: 0.48, tint: [1.02, 1.00, 1.00], sat: 1.06, contrast: 1.10, zoom0: 1.25, zoom1: 1.34, pan0: (0.000, 0.020), pan1: (0.030, 0.000) },
    SceneCfg { exposure: 0.70, left_dark: 0.62, right_dark: 0.0, top_dark: 0.28, bottom_dark: 0.28, vig: 0.50, tint: [1.03, 0.99, 0.98], sat: 1.10, contrast: 1.10, zoom0: 1.28, zoom1: 1.36, pan0: (-0.030, 0.020), pan1: (0.020, -0.020) },
    SceneCfg { exposure: 0.72, left_dark: 0.78, right_dark: 0.0, top_dark: 0.22, bottom_dark: 0.22, vig: 0.44, tint: [0.98, 1.03, 1.03], sat: 1.08, contrast: 1.10, zoom0: 1.24, zoom1: 1.33, pan0: (0.020, 0.000), pan1: (-0.015, 0.005) },
    SceneCfg { exposure: 0.76, left_dark: 0.80, right_dark: 0.0, top_dark: 0.30, bottom_dark: 0.30, vig: 0.46, tint: [0.98, 1.04, 1.01], sat: 1.08, contrast: 1.10, zoom0: 1.24, zoom1: 1.31, pan0: (-0.020, 0.015), pan1: (-0.040, 0.000) },
    SceneCfg { exposure: 0.86, left_dark: 0.0, right_dark: 0.0, top_dark: 0.24, bottom_dark: 0.34, vig: 0.46, tint: [1.01, 1.02, 1.02], sat: 1.06, contrast: 1.10, zoom0: 1.16, zoom1: 1.24, pan0: (0.000, -0.010), pan1: (0.000, -0.032) },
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
    c.text(88.0, 67.0, 13.0, &pre.f_mono, "S.Y.N.A.P.S.E", 3.1, BONE, 0.94 * a, Align::Left);
    c.text(286.0, 67.0, 12.0, &pre.f_mono, "/ REVERSIBLE SWARM FILM / 2026", 1.9, MUTED, 0.88 * a, Align::Left);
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
    c.text(84.0, 1045.0, 11.5, &pre.f_mono, "16 DRONES / 0 ALLOCATIONS / 0.214 MS TICK / UNCALL DELTA 0 / PURE RUST", 1.25, MUTED, 0.82 * a, Align::Left);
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

fn swarm_web(c: &mut Canvas, cx: f32, cy: f32, rx: f32, ry: f32, t: f32, a: f32) {
    let mut xs = [0.0f32; 16];
    let mut ys = [0.0f32; 16];
    for i in 0..16 {
        let ang = -PI * 0.5 + i as f32 * TAU / 16.0 + t * 0.09;
        let rr = 1.0 + 0.085 * (i as f32 * 2.3).sin();
        xs[i] = cx + rx * rr * ang.cos();
        ys[i] = cy + ry * rr * ang.sin();
    }
    for i in 0..16 {
        let j = (i + 1) % 16;
        let k = (i + 5) % 16;
        c.aline(xs[i], ys[i], xs[j], ys[j], JADE, 0.16 * a, 1.3);
        c.aline(xs[i], ys[i], xs[k], ys[k], BONE, 0.075 * a, 1.0);
    }
    for i in 0..16 {
        let tw = 0.50 + 0.50 * (t * 2.1 + i as f32 * 0.7).sin().abs();
        let col = if i % 4 == 0 { AMBER } else { JADE_HOT };
        if i % 4 == 0 {
            c.glow(xs[i], ys[i], 24.0, AMBER, 0.13 * tw * a);
        }
        mini_drone(c, xs[i], ys[i], 8.5, col, (0.55 + 0.45 * tw) * a);
    }
    c.ring_a(cx, cy, rx * 0.62, 1.0, BONE, 0.10 * a);
}

// ------------------------------------------------------------------ scene 00: hook

fn scene_hook(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let cam = camera_at(0, u, scene_dur(0));
    let (dcx, dcy) = dest_from_src(cam, 0.68, 0.43);
    let cx = dcx * 1920.0;
    let cy = dcy * 1080.0;
    let hud = env * smoothstep(0.15, 0.75, u);
    c.glow(cx, cy, 300.0, JADE, 0.09 * hud);
    swarm_web(c, cx, cy, 255.0, 158.0, t, 0.92 * hud);
    callout(c, pre, cx, cy + 216.0, "16 NODES / ONE REVERSIBLE LOOP", AMBER, 0.88 * hud, Align::Center);

    let k = env * smoothstep(0.08, 0.50, u);
    kicker(c, pre, "00", "THE HOUSE OF CARDS", AMBER, 98.0, 190.0, k);
    let old = env * (1.0 - smoothstep(2.55, 2.95, u));
    let a1 = old * smoothstep(0.18, 0.62, u);
    let a2 = old * smoothstep(0.34, 0.78, u);
    c.text(94.0, 326.0 + (1.0 - ease_out_cubic(smoothstep(0.18, 0.80, u))) * 22.0, 108.0, &pre.f_display, "THE HOUSE", 0.0, BONE, a1, Align::Left);
    c.text(94.0, 442.0 + (1.0 - ease_out_cubic(smoothstep(0.34, 0.96, u))) * 22.0, 108.0, &pre.f_display, "OF CARDS.", 0.0, VERM, a2, Align::Left);
    let sub_old = old * smoothstep(0.52, 0.92, u);
    c.text(100.0, 498.0, 20.0, &pre.f_medium, "Python wrappers. Heavy GPU drivers. GC pauses.", 0.2, BONE, sub_old, Align::Left);
    let items = ["PYTHON WRAPPERS", "CUDA + DPDK STACKS", "STOP-THE-WORLD GC"];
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
        c.text_sh(96.0, 700.0 + slide, 56.0, &pre.f_display, "NO PYTHON. NO CUDA. NO DPDK.", 0.0, JADE_HOT, na, Align::Left);
        c.text(100.0, 758.0, 27.0, &pre.f_medium, "Rewrote the S.Y.N.A.P.S.E. swarm engine in .cy + pure Rust.", 0.2, BONE, na * smoothstep(2.82, 3.25, u), Align::Left);
        c.text(100.0, 800.0, 13.5, &pre.f_mono, "COYOTE-APPLE .CY KERNELS / PURE RUST HOT LOOP / 16 AUTONOMOUS DRONES", 0.9, MUTED, na * smoothstep(2.95, 3.35, u), Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "Reversible math, from the radio packet to the motor tick.", 0.2, BONE, env * smoothstep(3.15, 3.60, u), Align::Left);
}

// ------------------------------------------------------------------ scene 01: zero allocations

fn scene_alloc(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    kicker(c, pre, "01", "ZERO ALLOCATIONS", JADE, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 330.0 + (1.0 - ease_out_cubic(smoothstep(0.16, 0.78, u))) * 20.0, 142.0, &pre.f_display, "ZERO", 0.0, JADE_HOT, env * smoothstep(0.16, 0.66, u), Align::Left);
    c.text(94.0, 408.0, 58.0, &pre.f_display, "MEMORY HICCUPS.", 0.0, BONE, env * smoothstep(0.30, 0.78, u), Align::Left);
    c.text(100.0, 456.0, 24.0, &pre.f_medium, "Zero heap allocations over 1,024 live ticks.", 0.2, BONE, env * smoothstep(0.40, 0.88, u), Align::Left);
    c.text(100.0, 492.0, 13.5, &pre.f_mono, "PURE RUST HOT LOOP / NO GC / NO RUNTIME PAUSE", 1.0, MUTED, 0.94 * env * smoothstep(0.50, 0.96, u), Align::Left);

    let am = env * smoothstep(0.70, 1.20, u);
    c.glow(190.0, 684.0, 190.0, JADE, 0.10 * am);
    c.text(94.0, 744.0, 190.0, &pre.f_accent, "0", 0.0, JADE_HOT, am, Align::Left);
    c.text(262.0, 626.0, 14.0, &pre.f_mono, "HEAP ALLOCATIONS", 1.8, BONE, 0.95 * am, Align::Left);
    c.text(262.0, 660.0, 14.0, &pre.f_mono, "OVER 1,024 LIVE TICKS", 1.5, AMBER, 0.95 * am, Align::Left);
    c.text(262.0, 694.0, 12.5, &pre.f_mono, "16 DRONES x 64 TICKS / ZERO PAUSES", 1.1, MUTED, 0.92 * am, Align::Left);
    c.text(100.0, 946.0, 24.0, &pre.f_medium, "The loop never stops to clean up memory.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.20, 0.65, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 760.0, 330.0, 1064.0, 520.0, pa, JADE);
    c.text(796.0, 372.0, 13.5, &pre.f_mono, "LIVE TICK TRACE / 16 DRONES x 64 TICKS", 1.7, AMBER, pa, Align::Left);
    c.text(1788.0, 372.0, 11.5, &pre.f_mono, "ALLOCATIONS PER TICK = 0", 1.2, MUTED, 0.9 * pa, Align::Right);
    let x0 = 802.0f32;
    let y0 = 412.0f32;
    let pitch_x = 15.0f32;
    let cw = 12.2f32;
    let pitch_y = 22.0f32;
    let ch = 12.5f32;
    let p = ease_in_out(smoothstep(0.55, 3.70, u));
    let front = p * 1024.0;
    for col in 0..64usize {
        for row in 0..16usize {
            let i = col * 16 + row;
            let lit = (i as f32) <= front;
            let near = (i as f32 - front).abs() < 26.0;
            let pul = 0.30 + 0.42 * (t * 2.4 + i as f32 * 0.13).sin().abs();
            let (color, alpha) = if near {
                (JADE_HOT, 1.0)
            } else if lit {
                (JADE, pul)
            } else {
                (BONE, 0.07)
            };
            let x = x0 + col as f32 * pitch_x;
            let y = y0 + row as f32 * pitch_y;
            c.fill_rect(x, y, cw, ch, color, alpha * pa);
        }
    }
    let sweep_x = (x0 + (front / 64.0) * pitch_x).min(1758.0).max(804.0);
    c.glow(sweep_x, 574.0, 120.0, JADE_HOT, 0.12 * pa);
    c.aline(sweep_x, y0 - 8.0, sweep_x, y0 + 362.0, JADE_HOT, 0.48 * pa, 2.0);
    let by = 802.0f32;
    c.aline(802.0, by, 1774.0, by, BONE, 0.20 * pa, 2.0);
    c.aline(802.0, by, sweep_x, by, JADE_HOT, 0.92 * pa, 3.2);
    c.dot(sweep_x, by, 5.4, JADE_HOT, 0.98 * pa);
    c.text(802.0, 830.0, 12.5, &pre.f_mono, "ALLOCATION COUNTER / FLAT ZERO", 1.3, JADE_HOT, 0.95 * pa, Align::Left);
    c.text(1774.0, 830.0, 11.5, &pre.f_mono, "1,024 LIVE TICKS", 1.2, MUTED, 0.9 * pa, Align::Right);
}

// ------------------------------------------------------------------ scene 02: instant reflexes

fn latency_sig(x: f32) -> f32 {
    let spike = (x * 7.0 + 0.4).sin().max(0.0).powi(12);
    0.214 + 0.020 * (x * 13.0).sin() + 0.011 * (x * 37.0 + 0.8).sin() + 0.034 * spike
}

fn scene_reflex(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "02", "INSTANT REFLEXES", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    let a_big = env * smoothstep(0.14, 0.66, u);
    let big = "0.214";
    let size = 154.0f32;
    let slide = (1.0 - ease_out_cubic(smoothstep(0.14, 0.78, u))) * 22.0;
    c.text(94.0, 366.0 + slide, size, &pre.f_display, big, 0.0, JADE_HOT, a_big, Align::Left);
    let w = pre.f_display.width(size, big, 0.0);
    c.text(94.0 + w + 18.0, 366.0 + slide, 46.0, &pre.f_medium, "ms", 0.2, AMBER, a_big, Align::Left);
    c.text(100.0, 408.0, 14.0, &pre.f_mono, "MEDIAN TICK SPEED / FANLESS MACBOOK AIR", 1.7, AMBER, env * smoothstep(0.28, 0.76, u), Align::Left);
    c.text(100.0, 458.0, 27.0, &pre.f_medium, "Nearly 5,800 packets per second.", 0.2, BONE, env * smoothstep(0.38, 0.86, u), Align::Left);
    c.text(100.0, 494.0, 13.5, &pre.f_mono, "16 AUTONOMOUS DRONES / ONE SHARED LOOP / NO GC PAUSE", 1.0, MUTED, 0.94 * env * smoothstep(0.48, 0.94, u), Align::Left);
    let rows = [
        ("0.214 ms median tick", JADE),
        ("~5,800 packets / second", AMBER),
        ("16 drones / one swarm loop", JADE),
        ("Pure Rust hot loop / zero Python", JADE),
        ("No CUDA / no DPDK", MUTED),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.78 + i as f32 * 0.15;
        let a = env * smoothstep(ts, ts + 0.28, u);
        let y = 556.0 + i as f32 * 38.0;
        c.disc(108.0, y - 6.0, 3.4, col, 0.95 * a);
        c.text(124.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 24.0, &pre.f_medium, "A dodge cannot wait for a garbage collector.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.20, 0.65, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 800.0, 330.0, 1024.0, 520.0, pa, AMBER);
    c.text(836.0, 372.0, 13.5, &pre.f_mono, "TICK LATENCY / 0.214 ms MEDIAN", 1.6, AMBER, pa, Align::Left);
    c.text(1788.0, 372.0, 11.5, &pre.f_mono, "REFLEX BUDGET < 1 ms", 1.2, MUTED, 0.9 * pa, Align::Right);
    let gx0 = 866.0f32;
    let gx1 = 1770.0f32;
    let gy0 = 414.0f32;
    let gy1 = 642.0f32;
    let yv = |v: f32| -> f32 { gy1 - (v / 0.45).max(0.0).min(1.0) * (gy1 - gy0) };
    for &v in &[0.0f32, 0.15, 0.30, 0.45] {
        let y = yv(v);
        c.hline(gx0, y, gx1 - gx0, if v == 0.0 { 1.4 } else { 1.0 }, BONE, if v == 0.0 { 0.26 } else { 0.11 } * pa);
        c.text(gx0 - 16.0, y + 4.0, 11.0, &pre.f_mono, &format!("{:.2}", v), 0.5, MUTED, 0.86 * pa, Align::Right);
    }
    let med_y = yv(0.214);
    c.dashed_a(gx0, med_y, gx1, med_y, AMBER, 0.52 * pa, 1.5, 7.0, 6.0);
    c.text(gx1, med_y - 10.0, 11.5, &pre.f_mono, "0.214 ms", 0.8, AMBER, 0.94 * pa, Align::Right);
    let p = smoothstep(0.38, 3.25, u);
    let n = 360usize;
    let mut prev: Option<(f32, f32)> = None;
    for i in 0..=n {
        let fr = i as f32 / n as f32;
        if fr > p + 0.0001 {
            break;
        }
        let tl = fr * 4.8;
        let x = lerp(gx0, gx1, fr);
        let y = yv(latency_sig(tl));
        if let Some((px, py)) = prev {
            c.aline(px, py, x, y, JADE_HOT, 0.95 * pa, 3.4);
        }
        prev = Some((x, y));
    }
    if let Some((tx, ty)) = prev {
        c.glow(tx, ty, 30.0, JADE, 0.24 * pa);
        c.dot(tx, ty, 5.0, BONE, 0.96 * pa);
    }
    for &tl in &[0.0f32, 1.2, 2.4, 3.6, 4.8] {
        let x = lerp(gx0, gx1, tl / 4.8);
        c.hline(x, gy1, 1.2, 8.0, BONE, 0.20 * pa);
        c.text(x, gy1 + 24.0, 11.0, &pre.f_mono, &format!("{:.1}s", tl), 0.6, MUTED, 0.9 * pa, Align::Center);
    }
    c.hline(836.0, 694.0, 952.0, 1.0, BONE, 0.12 * pa);
    c.text(850.0, 788.0, 80.0, &pre.f_display, "~5,800", 0.0, AMBER_HOT, env * smoothstep(0.65, 1.30, u), Align::Left);
    c.text(850.0, 818.0, 13.0, &pre.f_mono, "PACKETS / SECOND / 16-DRONE LOOP", 1.5, BONE, 0.94 * env * smoothstep(0.78, 1.30, u), Align::Left);
    let ba = pa * smoothstep(1.10, 1.58, u);
    c.brackets(1470.0, 722.0, 320.0, 96.0, 16.0, 2.0, JADE, 0.76 * ba);
    c.text(1630.0, 766.0, 16.0, &pre.f_mono, "INSTANT REFLEXES", 1.5, JADE_HOT, 0.96 * ba, Align::Center);
    c.text(1630.0, 792.0, 11.0, &pre.f_mono, "SUB-MILLISECOND TICK", 1.2, MUTED, 0.92 * ba, Align::Center);
}

// ------------------------------------------------------------------ scene 03: reversible math

fn scene_reversible(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    kicker(c, pre, "03", "REVERSIBLE MATH", JADE, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 300.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.74, u))) * 20.0, 84.0, &pre.f_display, "FORWARD.", 0.0, BONE, env * smoothstep(0.14, 0.62, u), Align::Left);
    c.text(94.0, 388.0 - (1.0 - ease_out_cubic(smoothstep(0.28, 0.88, u))) * 20.0, 84.0, &pre.f_display, "BACKWARD.", 0.0, JADE_HOT, env * smoothstep(0.28, 0.76, u), Align::Left);
    c.text(100.0, 438.0, 25.0, &pre.f_medium, "Every tick has an exact inverse.", 0.2, BONE, env * smoothstep(0.42, 0.90, u), Align::Left);
    c.text(100.0, 472.0, 13.5, &pre.f_mono, "COYOTE-APPLE .CY KERNELS / UNCALL / NO STORED CHECKPOINTS", 1.0, MUTED, 0.94 * env * smoothstep(0.52, 0.98, u), Align::Left);
    let rows = [
        ("Forward physics: bit-exact .cy circuit", JADE),
        ("Reverse: compiler-derived inverse", JADE),
        ("max |DELTA| = 0 / exact state restored", AMBER),
        ("No snapshot rollback / no guessing", JADE),
        ("Spoofed input is erased at the source", AMBER),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.72 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 536.0 + i as f32 * 39.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 24.0, &pre.f_medium, "It runs the physics backward to the exact bit.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 860.0, 340.0, 964.0, 540.0, pa, JADE);
    c.text(896.0, 380.0, 13.5, &pre.f_mono, "16 DRONES x 32 STATE WORDS / FORWARD <-> UNCALL", 1.45, AMBER, pa, Align::Left);
    c.text(1790.0, 380.0, 11.5, &pre.f_mono, "MAX |DELTA| 0", 1.2, JADE_HOT, 0.92 * pa, Align::Right);
    let is_rew = u >= 2.55;
    let fwd = smoothstep(0.45, 2.35, u);
    let rew = smoothstep(2.65, 4.45, u);
    let front = if !is_rew { fwd * 512.0 } else { (1.0 - rew) * 512.0 };
    let x0 = 900.0f32;
    let y0 = 412.0f32;
    let pitch_x = 27.0f32;
    let cw = 18.0f32;
    let pitch_y = 19.0f32;
    let ch = 12.0f32;
    for i in 0..512usize {
        let r = i / 32;
        let cc = i % 32;
        let x = x0 + cc as f32 * pitch_x;
        let y = y0 + r as f32 * pitch_y;
        let lit = (i as f32) < front;
        let near = (i as f32 - front).abs() < 2.2;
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
            0.30 + 0.42 * (t * 3.1 + i as f32 * 0.21).sin().abs()
        } else {
            0.075
        };
        c.fill_rect(x, y, cw, ch, color, alpha * pa);
    }
    let wave_x = (x0 + (front / 512.0) * (31.0 * pitch_x + cw)).min(1756.0).max(902.0);
    let wc = if is_rew { VERM } else { JADE_HOT };
    c.glow(wave_x, 562.0, 94.0, wc, 0.16 * pa);
    c.aline(wave_x, y0 - 8.0, wave_x, y0 + 312.0, wc, 0.72 * pa, 2.4);
    let bx0 = 900.0f32;
    let bx1 = 1764.0f32;
    let by = 744.0f32;
    c.aline(bx0, by, bx1, by, BONE, 0.20 * pa, 2.2);
    let prog = (front / 512.0).max(0.0).min(1.0);
    c.aline(bx0, by, lerp(bx0, bx1, prog), by, if is_rew { VERM } else { JADE }, 0.9 * pa, 3.4);
    c.dot(lerp(bx0, bx1, prog), by, 5.6, if is_rew { VERM } else { JADE_HOT }, 0.98 * pa);
    c.text(bx0, by + 26.0, 12.5, &pre.f_mono, "FORWARD / 512 WORDS", 1.45, if !is_rew { JADE } else { MUTED }, 0.95 * pa, Align::Left);
    c.text(bx1, by + 26.0, 12.5, &pre.f_mono, "REWIND / UNCALL", 1.45, if is_rew { VERM } else { MUTED }, 0.95 * pa, Align::Right);
    let la = pa * smoothstep(1.05, 1.48, u);
    c.text(900.0, 852.0, 56.0, &pre.f_display, "0.000000", 0.0, JADE_HOT, la.max(if is_rew { pa } else { 0.0 }), Align::Left);
    let ba = pa * smoothstep(1.15, 1.60, u);
    c.brackets(1450.0, 806.0, 314.0, 56.0, 14.0, 2.0, JADE, 0.80 * ba);
    check_mark(c, 1478.0, 833.0, 17.0, JADE_HOT, 0.95 * ba);
    c.text(1622.0, 840.0, 14.0, &pre.f_mono, "REVCHECK PASS", 1.45, JADE_HOT, 0.96 * ba, Align::Center);
}

// ------------------------------------------------------------------ scene 04: time travel / uncall

fn swarm_base(i: usize) -> (f32, f32) {
    let gx = (i % 4) as f32;
    let gy = (i / 4) as f32;
    (922.0 + gx * 248.0, 458.0 + gy * 78.0)
}

fn swarm_offset(i: usize, s: f32) -> (f32, f32) {
    let ph = i as f32;
    let dx = 34.0 * ((ph * 1.9 + s * 2.7).sin() - (ph * 1.9).sin());
    let dy = 18.0 * ((ph * 2.3 + s * 3.1).cos() - (ph * 2.3).cos());
    (dx, dy)
}

fn scene_uncall(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "04", "TIME TRAVEL (UNCALL)", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 292.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.74, u))) * 20.0, 78.0, &pre.f_display, "372 SPOOFED", 0.0, VERM, env * smoothstep(0.14, 0.62, u), Align::Left);
    c.text(94.0, 376.0 - (1.0 - ease_out_cubic(smoothstep(0.28, 0.88, u))) * 20.0, 78.0, &pre.f_display, "PACKETS HIT.", 0.0, BONE, env * smoothstep(0.28, 0.76, u), Align::Left);
    c.text(100.0, 428.0, 25.0, &pre.f_medium, "The swarm did not crash or guess.", 0.2, BONE, env * smoothstep(0.42, 0.90, u), Align::Left);
    c.text(100.0, 462.0, 13.0, &pre.f_mono, "ADVERSARIAL WAVE / REVERSIBLE PHYSICS / BIT-EXACT ERASE", 0.95, MUTED, 0.94 * env * smoothstep(0.52, 0.98, u), Align::Left);
    let rows = [
        ("372 spoofed / adversarial packets", VERM),
        ("0 crashes / 0 guesses", JADE),
        ("Physics rewound to the exact bit", JADE),
        ("Bad packets erased cleanly", AMBER),
        ("max |DELTA| = 0.000000", JADE),
    ];
    for (i, &(line, col)) in rows.iter().enumerate() {
        let ts = 0.70 + i as f32 * 0.16;
        let a = env * smoothstep(ts, ts + 0.30, u);
        let y = 524.0 + i as f32 * 38.0;
        c.disc(106.0, y - 6.0, 3.6, col, 0.95 * a);
        c.text(122.0, y, 17.5, &pre.f_mono, line, 0.5, BONE, 0.94 * a, Align::Left);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "No crash. No guess. The bad history is uncomputed.", 0.3, BONE, env * smoothstep(2.10, 2.55, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 840.0, 330.0, 1000.0, 550.0, pa, AMBER);
    c.text(876.0, 372.0, 13.5, &pre.f_mono, "SWARM STATE / ADVERSARIAL WAVE", 1.6, AMBER, pa, Align::Left);
    c.text(1804.0, 372.0, 11.5, &pre.f_mono, "16 DRONES / 372 HITS", 1.2, MUTED, 0.9 * pa, Align::Right);

    let is_rew = u >= 2.65;
    let phase = if !is_rew {
        ease_in_out(smoothstep(0.35, 2.30, u))
    } else {
        1.0 - ease_in_out(smoothstep(2.75, 4.90, u))
    };
    let restored = phase < 0.035 && u > 4.55;
    let mut xs = [0.0f32; 16];
    let mut ys = [0.0f32; 16];
    for i in 0..16 {
        let (bx, by) = swarm_base(i);
        let (dx, dy) = swarm_offset(i, phase);
        xs[i] = bx + dx;
        ys[i] = by + dy;
    }

    // Faint mesh between neighbours.
    for gy in 0..4usize {
        for gx in 0..4usize {
            let i = gy * 4 + gx;
            if gx < 3 {
                c.aline(xs[i], ys[i], xs[i + 1], ys[i + 1], JADE, 0.16 * pa, 1.3);
            }
            if gy < 3 {
                c.aline(xs[i], ys[i], xs[i + 4], ys[i + 4], JADE, 0.16 * pa, 1.3);
            }
        }
    }

    // Trails behind each drone: forward smooth, rewind retracts exactly.
    for i in 0..16 {
        let (bx, by) = swarm_base(i);
        let mut prev: Option<(f32, f32)> = None;
        for k in 0..=8 {
            let s = phase - k as f32 * 0.032;
            if s < 0.0 {
                break;
            }
            let (dx, dy) = swarm_offset(i, s);
            let x = bx + dx;
            let y = by + dy;
            if let Some((px, py)) = prev {
                let col = if is_rew { VERM } else { JADE };
                c.aline(px, py, x, y, col, 0.34 * (1.0 - k as f32 / 9.5) * pa, 2.0);
            }
            prev = Some((x, y));
        }
    }

    // 372 incoming packets; during rewind they leave along the exact reverse path.
    for i in 0..372usize {
        let h2 = hash01(i as f32 * 1.913 + 2.7);
        let h3 = hash01(i as f32 * 2.417 + 5.1);
        let ti = (i * 7 + 3) % 16;
        let sx = 1818.0f32;
        let sy = 452.0 + h3 * 274.0;
        if !is_rew {
            let start = 0.26 + 1.35 * h2;
            let pr = clamp01((u - start) / 0.55);
            if pr > 0.0 && pr < 1.0 {
                let x = lerp(sx, xs[ti], pr);
                let y = lerp(sy, ys[ti], pr);
                let a = (0.20 + 0.55 * pr) * (0.72 + 0.28 * (i as f32 * 0.9 + u * 8.0).sin().abs());
                c.dot(x, y, 1.6, VERM, a * 0.80 * pa);
            }
        } else {
            let rstart = 2.75 + 1.15 * h2;
            let pr = clamp01((u - rstart) / 0.55);
            if pr > 0.0 && pr < 1.0 {
                let x = lerp(xs[ti], sx, pr);
                let y = lerp(ys[ti], sy, pr);
                c.dot(x, y, 1.6, VERM, 0.70 * (1.0 - pr) * pa);
            }
        }
    }

    // Drone nodes.
    for i in 0..16 {
        let x = xs[i];
        let y = ys[i];
        let disturbed = !restored && phase > 0.18 && i % 4 == 0;
        let col = if restored {
            JADE_HOT
        } else if disturbed {
            VERM
        } else {
            JADE
        };
        c.glow(x, y, 28.0, col, 0.13 * pa);
        mini_drone(c, x, y, 13.0, col, 0.95 * pa);
        c.ring_a(x, y, 19.0, 1.2, col, 0.44 * pa);
        if restored {
            check_mark(c, x + 24.0, y - 18.0, 12.0, JADE_HOT, 0.95 * pa);
        }
    }

    let bx0 = 876.0f32;
    let bx1 = 1780.0f32;
    let by = 760.0f32;
    c.aline(bx0, by, bx1, by, BONE, 0.20 * pa, 2.2);
    let prog = if !is_rew {
        smoothstep(0.35, 2.30, u)
    } else {
        1.0 - smoothstep(2.75, 4.90, u)
    };
    let wc = if is_rew { VERM } else { JADE };
    c.aline(bx0, by, lerp(bx0, bx1, prog), by, wc, 0.92 * pa, 3.4);
    c.dot(lerp(bx0, bx1, prog), by, 5.6, wc, 0.98 * pa);
    c.text(bx0, by + 24.0, 12.5, &pre.f_mono, "FORWARD / 1,024 TICKS", 1.45, if !is_rew { JADE } else { MUTED }, 0.95 * pa, Align::Left);
    c.text(bx1, by + 24.0, 12.5, &pre.f_mono, "UNCALL / BIT-EXACT", 1.45, if is_rew { VERM } else { MUTED }, 0.95 * pa, Align::Right);
    c.text(876.0, 852.0, 13.5, &pre.f_mono, "MAX |DELTA|", 1.6, AMBER, 0.95 * pa, Align::Left);
    c.text(1060.0, 866.0, 46.0, &pre.f_display, "0.000000", 0.0, JADE_HOT, env * smoothstep(0.9, 1.4, u).max(env * smoothstep(4.2, 4.8, u)), Align::Left);
    let ba = pa * smoothstep(1.10, 1.58, u);
    c.brackets(1450.0, 808.0, 338.0, 58.0, 14.0, 2.0, JADE, 0.80 * ba);
    c.text(1619.0, 844.0, 13.5, &pre.f_mono, "372 HITS / 0 LEFT", 1.4, JADE_HOT, 0.96 * ba, Align::Center);
}

// ------------------------------------------------------------------ scene 05: silicon parity

fn parity_wave(x: f32) -> f32 {
    0.55 * (x * 6.4).sin() + 0.28 * (x * 13.7 + 1.1).sin() + 0.17 * (x * 23.1 + 0.4).sin()
}

fn scene_parity(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "05", "SILICON PARITY", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 300.0 - (1.0 - ease_out_cubic(smoothstep(0.16, 0.78, u))) * 20.0, 80.0, &pre.f_display, "SAME MATH.", 0.0, BONE, env * smoothstep(0.16, 0.66, u), Align::Left);
    c.text(94.0, 386.0 - (1.0 - ease_out_cubic(smoothstep(0.28, 0.88, u))) * 20.0, 80.0, &pre.f_display, "SAME BITS.", 0.0, JADE_HOT, env * smoothstep(0.28, 0.76, u), Align::Left);
    c.text(100.0, 438.0, 24.0, &pre.f_medium, "Apple Neural Engine vs Metal GPU.", 0.2, BONE, env * smoothstep(0.42, 0.90, u), Align::Left);
    c.text(100.0, 472.0, 13.0, &pre.f_mono, "TWO SILICON PATHS / ONE EXACT RESULT / ZERO DIFFERENCE", 0.95, MUTED, 0.94 * env * smoothstep(0.52, 0.98, u), Align::Left);
    let rows = [
        ("ANE path: .cy fn lowered to HWX/e5rt", JADE),
        ("Metal path: gpu fn", CYAN),
        ("Hardware parity difference: 0.0", AMBER),
        ("No Python / no CUDA / no emulation", JADE),
        ("Bit-exact outputs on both paths", JADE),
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
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "Two different pieces of silicon. One exact answer.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);

    let pa = env * smoothstep(0.22, 0.68, u);
    if pa <= 0.0 {
        return;
    }
    glass_panel(c, 860.0, 330.0, 964.0, 540.0, pa, JADE);
    c.text(896.0, 372.0, 13.5, &pre.f_mono, "DUAL PATH EXECUTION / ANE vs METAL", 1.5, AMBER, pa, Align::Left);
    c.text(1790.0, 372.0, 11.5, &pre.f_mono, "PARITY 0.0", 1.2, JADE_HOT, 0.92 * pa, Align::Right);
    let gx0 = 1010.0f32;
    let gx1 = 1740.0f32;
    let p = smoothstep(0.35, 3.00, u);
    let scan_x = lerp(gx0, gx1, p);
    c.aline(scan_x, 420.0, scan_x, 654.0, BONE, 0.18 * pa, 1.6);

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
            let y = yc - parity_wave(fr * 6.4) * 28.0;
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
    draw_lane(c, 474.0, JADE_HOT, "ANE", "fn / HWX");
    draw_lane(c, 596.0, CYAN, "METAL GPU", "gpu fn");
    c.hline(896.0, 660.0, 894.0, 1.0, BONE, 0.14 * pa);
    c.text(892.0, 706.0, 14.0, &pre.f_mono, "DELTA", 1.3, AMBER, 0.95 * pa, Align::Left);
    c.text(892.0, 726.0, 10.5, &pre.f_mono, "ANE - METAL", 1.0, MUTED, 0.9 * pa, Align::Left);
    c.aline(1010.0, 706.0, 1740.0, 706.0, BONE, 0.14 * pa, 1.8);
    c.aline(1010.0, 706.0, scan_x, 706.0, JADE_HOT, 0.94 * pa, 3.0);
    c.dot(scan_x, 706.0, 4.8, JADE_HOT, 0.98 * pa);
    c.text(1740.0, 690.0, 12.5, &pre.f_mono, "0.000000", 1.3, JADE_HOT, 0.95 * pa, Align::Right);

    c.text(896.0, 836.0, 82.0, &pre.f_display, "0.0", 0.0, JADE_HOT, env * smoothstep(0.95, 1.50, u), Align::Left);
    let ba = pa * smoothstep(1.05, 1.55, u);
    c.brackets(1120.0, 782.0, 664.0, 70.0, 16.0, 2.0, JADE, 0.78 * ba);
    check_mark(c, 1154.0, 815.0, 18.0, JADE_HOT, 0.95 * ba);
    c.text(1462.0, 814.0, 15.0, &pre.f_mono, "HARDWARE PARITY / 0.0 DIFFERENCE", 1.45, JADE_HOT, 0.96 * ba, Align::Center);
    c.text(1462.0, 838.0, 11.5, &pre.f_mono, "ANE fn == METAL gpu fn / BIT-EXACT", 1.15, MUTED, 0.92 * ba, Align::Center);
}

// ------------------------------------------------------------------ scene 06: fail-closed proof

fn scene_closed(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "06", "FAIL-CLOSED", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 296.0 - (1.0 - ease_out_cubic(smoothstep(0.16, 0.78, u))) * 20.0, 84.0, &pre.f_display, "FAIL-CLOSED.", 0.0, BONE, env * smoothstep(0.16, 0.66, u), Align::Left);
    c.text(100.0, 348.0, 24.0, &pre.f_medium, "One bad value stops the answer.", 0.2, BONE, env * smoothstep(0.30, 0.78, u), Align::Left);
    c.text(100.0, 382.0, 13.0, &pre.f_mono, "COYOTE-NOMAD / FAIL-CLOSED PROOF HARNESS / REPRODUCIBLE RECEIPTS", 0.95, MUTED, 0.94 * env * smoothstep(0.38, 0.84, u), Align::Left);

    let pa = env * smoothstep(0.24, 0.68, u);
    if pa > 0.0 {
        glass_panel(c, 96.0, 432.0, 900.0, 424.0, pa, JADE);
        c.text(128.0, 468.0, 12.0, &pre.f_mono, "make prove / ALL COYOTE-NOMAD PROOFS PASSED", 1.3, AMBER, 0.9 * pa, Align::Left);
        let rows: [(bool, &str); 6] = [
            (true, "0 heap allocations / 1,024 live ticks"),
            (true, "0.214 ms median tick / ~5,800 pkt/s"),
            (true, "372 adversarial packets -> max |DELTA| 0"),
            (true, "ANE vs Metal parity / 0.0 difference"),
            (false, "Tampered frame or wrong identity -> REJECTED"),
            (true, "ALL COYOTE-NOMAD PROOFS PASSED"),
        ];
        for (i, &(pass, line)) in rows.iter().enumerate() {
            let ts = 0.42 + i as f32 * 0.30;
            let a = pa * smoothstep(ts, ts + 0.26, u);
            if a <= 0.005 {
                continue;
            }
            let y = 520.0 + i as f32 * 44.0;
            let col = if pass { JADE } else { VERM };
            if !pass {
                c.fill_rect(116.0, y - 25.0, 868.0, 38.0, VERM, 0.055 * a);
                c.hline(116.0, y - 25.0, 868.0, 1.0, VERM, 0.22 * a);
                c.hline(116.0, y + 13.0, 868.0, 1.0, VERM, 0.22 * a);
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
        c.text(1540.0, 708.0, 18.0, &pre.f_mono, "0 UNVERIFIED CLAIMS", 1.3, JADE_HOT, 0.95 * sa, Align::Center);
        c.text(1540.0, 742.0, 18.0, &pre.f_mono, "0 SILENT FALLBACKS", 1.3, JADE_HOT, 0.95 * sa, Align::Center);
        c.brackets(1320.0, 774.0, 440.0, 58.0, 14.0, 2.0, JADE, 0.78 * sa);
        check_mark(c, 1350.0, 804.0, 17.0, JADE_HOT, 0.95 * sa);
        c.text(1560.0, 809.0, 12.0, &pre.f_mono, "ALL COYOTE-NOMAD PROOFS PASSED", 1.0, JADE_HOT, 0.96 * sa, Align::Center);
    }
    c.text(100.0, 946.0, 23.0, &pre.f_medium, "If a proof fails, the answer stops. No silent fallback.", 0.3, BONE, env * smoothstep(1.85, 2.35, u), Align::Left);
}

// ------------------------------------------------------------------ scene 07: the swarm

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

fn scene_swarm(c: &mut Canvas, pre: &Pre, u: f32, t: f32, env: f32) {
    let _ = t;
    kicker(c, pre, "07", "THE SWARM", AMBER, 98.0, 190.0, env * smoothstep(0.08, 0.50, u));
    c.text(94.0, 280.0 - (1.0 - ease_out_cubic(smoothstep(0.14, 0.74, u))) * 20.0, 86.0, &pre.f_display, "16 DRONES.", 0.0, BONE, env * smoothstep(0.14, 0.62, u), Align::Left);
    c.text(94.0, 354.0 - (1.0 - ease_out_cubic(smoothstep(0.24, 0.84, u))) * 20.0, 64.0, &pre.f_display, "REVERSIBLE MATH.", 0.0, JADE_HOT, env * smoothstep(0.24, 0.72, u), Align::Left);
    c.text(100.0, 396.0, 13.5, &pre.f_mono, "S.Y.N.A.P.S.E / COYOTE-APPLE .CY + PURE RUST HOT LOOP", 1.2, MUTED, 0.94 * env * smoothstep(0.38, 0.84, u), Align::Left);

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
    c.text(x[0] + 30.0, y + 270.0 + dy1, 15.5, &pre.f_mono, "over 1,024 live ticks", 0.7, BONE, 0.95 * c1, Align::Left);
    c.hline(x[0] + 30.0, y + 294.0 + dy1, w - 60.0, 1.0, BONE, 0.14 * c1);
    c.text(x[0] + 30.0, y + 322.0 + dy1, 11.5, &pre.f_mono, "PURE RUST HOT LOOP", 1.3, JADE, 0.94 * c1, Align::Left);
    c.text(x[0] + 30.0, y + 346.0 + dy1, 11.5, &pre.f_mono, "NO GC / NO RUNTIME PAUSE", 1.3, MUTED, 0.92 * c1, Align::Left);

    // Card 2: instant reflexes.
    let c2 = env * smoothstep(0.46, 0.88, u);
    let dy2 = (1.0 - ease_out_cubic(smoothstep(0.46, 1.04, u))) * 20.0;
    stat_card(c, pre, x[1], y + dy2, w, h, "INSTANT REFLEXES", JADE, c2);
    let p2 = ease_out_cubic(smoothstep(0.85, 2.05, u));
    c.text(x[1] + 26.0, y + 186.0 + dy2, 104.0, &pre.f_display, &format!("{:.3}", 0.214 * p2), 0.0, JADE_HOT, c2, Align::Left);
    c.text(x[1] + 30.0, y + 238.0 + dy2, 15.5, &pre.f_mono, "ms median tick speed", 0.7, BONE, 0.95 * c2, Align::Left);
    c.text(x[1] + 30.0, y + 266.0 + dy2, 15.5, &pre.f_mono, "~5,800 packets / second", 0.7, AMBER_HOT, 0.95 * c2, Align::Left);
    c.hline(x[1] + 30.0, y + 294.0 + dy2, w - 60.0, 1.0, BONE, 0.14 * c2);
    c.text(x[1] + 30.0, y + 322.0 + dy2, 11.5, &pre.f_mono, "FANLESS MACBOOK AIR", 1.3, JADE, 0.94 * c2, Align::Left);
    c.text(x[1] + 30.0, y + 346.0 + dy2, 11.5, &pre.f_mono, "SUB-MILLISECOND REFLEX LOOP", 1.3, MUTED, 0.92 * c2, Align::Left);

    // Card 3: built-in time travel.
    let c3 = env * smoothstep(0.64, 1.06, u);
    let dy3 = (1.0 - ease_out_cubic(smoothstep(0.64, 1.22, u))) * 20.0;
    stat_card(c, pre, x[2], y + dy3, w, h, "BUILT-IN TIME TRAVEL", AMBER, c3);
    let p3 = ease_out_cubic(smoothstep(1.05, 2.45, u));
    let hits = (372.0 * p3).round() as i32;
    c.text(x[2] + 26.0, y + 190.0 + dy3, 122.0, &pre.f_display, &format!("{}", hits), 0.0, AMBER_HOT, c3, Align::Left);
    c.text(x[2] + 30.0, y + 238.0 + dy3, 15.5, &pre.f_mono, "spoofed / adversarial packets", 0.7, BONE, 0.95 * c3, Align::Left);
    c.text(x[2] + 30.0, y + 266.0 + dy3, 15.5, &pre.f_mono, "erased cleanly by uncall", 0.7, BONE, 0.95 * c3, Align::Left);
    c.hline(x[2] + 30.0, y + 294.0 + dy3, w - 60.0, 1.0, BONE, 0.14 * c3);
    c.text(x[2] + 30.0, y + 322.0 + dy3, 11.5, &pre.f_mono, "MAX |DELTA| = 0.000000", 1.3, JADE_HOT, 0.94 * c3, Align::Left);
    c.text(x[2] + 30.0, y + 346.0 + dy3, 11.5, &pre.f_mono, "NO CRASH / NO GUESS", 1.3, MUTED, 0.92 * c3, Align::Left);

    c.text(960.0, 912.0, 23.0, &pre.f_medium, "Built on reversible math. Verified by a fail-closed harness.", 0.2, BONE, env * smoothstep(1.80, 2.30, u), Align::Center);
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

    c.text(960.0, 164.0, 14.0, &pre.f_mono, "S.Y.N.A.P.S.E / REVERSIBLE SWARM FILM 2026", 2.2, JADE, 0.95 * a, Align::Center);
    let title = "S.Y.N.A.P.S.E.";
    let tsize = 150.0f32;
    let ty = 348.0 - (1.0 - ease_out_cubic(smoothstep(0.12, 0.80, u))) * 26.0;
    c.text_sh(960.0, ty, tsize, &pre.f_accent, title, 0.0, BONE, a, Align::Center);
    let tw = pre.f_accent.width(tsize, title, 0.0);
    let up = ease_out_cubic(smoothstep(0.40, 1.05, u));
    c.fill_rect(960.0 - tw * 0.5 * up, 372.0, tw * up, 5.0, VERM, 0.95 * a);
    c.text_sh(960.0, 466.0, 52.0, &pre.f_display, "EVERY BIT ACCOUNTED FOR.", 0.6, JADE_HOT, a * smoothstep(0.35, 0.90, u), Align::Center);
    c.text(960.0, 520.0, 26.0, &pre.f_medium, "Reversible math. Real-time reflexes. Zero Python.", 0.2, BONE, a * smoothstep(0.48, 1.00, u), Align::Center);
    c.text(960.0, 556.0, 13.5, &pre.f_mono, "COYOTE-APPLE .CY + PURE RUST HOT LOOP / 16-DRONE SWARM", 1.4, MUTED, a * smoothstep(0.58, 1.10, u), Align::Center);

    let chips = [
        ("0 ALLOCATIONS", JADE),
        ("0.214 ms TICK", JADE),
        ("~5,800 pkt/s", AMBER),
        ("0.000000 DELTA", JADE),
        ("0.0 PARITY", CYAN),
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
    c.text(960.0, 776.0, 14.0, &pre.f_mono, "CODE + VERIFICATION HARNESS DETAILS IN THE FIRST COMMENT", 1.3, BONE, 0.95 * a * smoothstep(1.32, 1.78, u), Align::Center);
    let ta = 0.88 * a * smoothstep(1.45, 1.90, u);
    c.text(960.0, 818.0, 12.5, &pre.f_mono, "#Robotics #DroneSwarm #RustLang #SystemsEngineering #AppleSilicon", 0.8, MUTED, ta, Align::Center);
    c.text(960.0, 842.0, 12.5, &pre.f_mono, "#ReversibleComputing #DefenseTech #BuildInPublic", 0.8, MUTED, ta, Align::Center);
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
        1 => scene_alloc(c, pre, u, t, env),
        2 => scene_reflex(c, pre, u, t, env),
        3 => scene_reversible(c, pre, u, t, env),
        4 => scene_uncall(c, pre, u, t, env),
        5 => scene_parity(c, pre, u, t, env),
        6 => scene_closed(c, pre, u, t, env),
        7 => scene_swarm(c, pre, u, t, env),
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
            "build/stills".to_string()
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

    let out = args.get(1).cloned().unwrap_or_else(|| "build/sypnapse_swarm_film_4k60.mp4".to_string());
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
    let wav_path = format!("build/swarm_audio_{}x{}.wav", w, h);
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
