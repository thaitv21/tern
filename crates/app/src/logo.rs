//! The Tern logo: a deep-teal rounded square with a white tern whose swept wings form a
//! forward chevron. Drawn in code so the same geometry is used for the window icon, the app
//! bundle icon (`tern --write-icon <file.png>`) and the in-app header.
//!
//! Geometry is in unit coordinates (0..1) of the design square, matching a 100×100 viewBox.

use egui::{Color32, Pos2, Sense, Ui, Vec2, pos2};

/// Brand color (deep teal).
pub const BRAND: Color32 = Color32::from_rgb(15, 110, 86);
const WING_LIGHT: Color32 = Color32::from_rgb(159, 225, 203);
const TAIL: Color32 = Color32::from_rgb(93, 202, 165);

/// Background rounded square: inset and corner radius.
const BG_INSET: f32 = 0.04;
const BG_RADIUS: f32 = 0.22;

type Tri = [(f32, f32); 3];
/// Upper wing (white), lower wing (light teal) and tail feather (mid teal).
const SHAPES: [(Tri, Color32); 3] = [
    ([(0.20, 0.62), (0.80, 0.30), (0.56, 0.52)], Color32::WHITE),
    ([(0.56, 0.52), (0.80, 0.30), (0.62, 0.72)], WING_LIGHT),
    ([(0.20, 0.62), (0.56, 0.52), (0.44, 0.58)], TAIL),
];

/// Padding used for OS icons, so the rounded square sits on the platform icon grid.
pub const ICON_PADDING: f32 = 0.06;

fn cross(a: (f32, f32), b: (f32, f32), c: (f32, f32)) -> f32 {
    (b.0 - a.0) * (c.1 - a.1) - (b.1 - a.1) * (c.0 - a.0)
}

fn in_tri(p: (f32, f32), t: &Tri) -> bool {
    let d1 = cross(t[0], t[1], p);
    let d2 = cross(t[1], t[2], p);
    let d3 = cross(t[2], t[0], p);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

fn in_background(p: (f32, f32)) -> bool {
    let (lo, hi, r) = (BG_INSET, 1.0 - BG_INSET, BG_RADIUS);
    if p.0 < lo || p.0 > hi || p.1 < lo || p.1 > hi {
        return false;
    }
    let dx = (lo + r - p.0).max(p.0 - (hi - r)).max(0.0);
    let dy = (lo + r - p.1).max(p.1 - (hi - r)).max(0.0);
    dx * dx + dy * dy <= r * r
}

/// Color of the logo at unit coordinate `p`.
fn sample(p: (f32, f32)) -> [f32; 4] {
    if !in_background(p) {
        return [0.0; 4];
    }
    let c = SHAPES.iter().find(|(t, _)| in_tri(p, t)).map(|(_, c)| *c).unwrap_or(BRAND);
    [c.r() as f32, c.g() as f32, c.b() as f32, 255.0]
}

/// RGBA pixels (unmultiplied alpha) of a `size`×`size` logo with `pad` (fraction of the size)
/// of transparent margin on every side, 4×4 supersampled.
pub fn rgba_padded(size: u32, pad: f32) -> Vec<u8> {
    const SS: u32 = 4;
    let scale = 1.0 - 2.0 * pad;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (x as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    let c = sample(((u - pad) / scale, (v - pad) / scale));
                    let a = c[3] / 255.0;
                    acc[0] += c[0] * a;
                    acc[1] += c[1] * a;
                    acc[2] += c[2] * a;
                    acc[3] += a;
                }
            }
            let a = acc[3] / (SS * SS) as f32;
            if a > 0.0 {
                out.extend_from_slice(&[
                    (acc[0] / acc[3]).round() as u8,
                    (acc[1] / acc[3]).round() as u8,
                    (acc[2] / acc[3]).round() as u8,
                    (a * 255.0).round() as u8,
                ]);
            } else {
                out.extend_from_slice(&[0, 0, 0, 0]);
            }
        }
    }
    out
}

/// OS icon pixels (with [`ICON_PADDING`]).
pub fn rgba(size: u32) -> Vec<u8> {
    rgba_padded(size, ICON_PADDING)
}

pub fn icon_data() -> egui::IconData {
    let size = 256;
    egui::IconData { rgba: rgba(size), width: size, height: size }
}

/// Paint the logo into a `size`×`size` square (no padding).
pub fn paint(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let p = ui.painter();
    let bg = egui::Rect::from_min_max(rect.min + Vec2::splat(BG_INSET * size), rect.max - Vec2::splat(BG_INSET * size));
    p.rect_filled(bg, BG_RADIUS * size, BRAND);
    let map = |(x, y): (f32, f32)| -> Pos2 { pos2(rect.left() + x * size, rect.top() + y * size) };
    for (t, c) in &SHAPES {
        // Keep a consistent (clockwise on screen) winding so anti-aliasing feathers outward.
        let mut pts: Vec<Pos2> = t.iter().map(|&q| map(q)).collect();
        if cross(t[0], t[1], t[2]) < 0.0 {
            pts.reverse();
        }
        p.add(egui::Shape::convex_polygon(pts, *c, egui::Stroke::NONE));
    }
    resp
}

/// Encode RGBA pixels as a PNG (no compression; good enough for icon generation).
pub fn encode_png(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    fn crc32(data: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
            }
        }
        !crc
    }
    fn chunk(out: &mut Vec<u8>, ty: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut c = ty.to_vec();
        c.extend_from_slice(data);
        out.extend_from_slice(&c);
        out.extend_from_slice(&crc32(&c).to_be_bytes());
    }
    // Raw scanlines with filter byte 0.
    let mut raw = Vec::with_capacity(((width * 4 + 1) * height) as usize);
    for y in 0..height as usize {
        raw.push(0);
        raw.extend_from_slice(&rgba[y * width as usize * 4..(y + 1) * width as usize * 4]);
    }
    // zlib stream with stored (uncompressed) deflate blocks.
    let mut z = vec![0x78, 0x01];
    for (i, block) in raw.chunks(65_535).enumerate() {
        let last = (i + 1) * 65_535 >= raw.len();
        z.push(u8::from(last));
        z.extend_from_slice(&(block.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(block.len() as u16)).to_le_bytes());
        z.extend_from_slice(block);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());

    let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &z);
    chunk(&mut out, b"IEND", &[]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logo_pixels() {
        let px = rgba(64);
        assert_eq!(px.len(), 64 * 64 * 4);
        assert_eq!(px[3], 0, "corner is transparent");
        // A pixel on the upper wing is white.
        let wing = ((26 * 64 + 40) * 4) as usize;
        assert_eq!(&px[wing..wing + 3], &[255, 255, 255]);
        let center = ((32 * 64 + 32) * 4) as usize;
        assert_eq!(px[center + 3], 255);
        let png = encode_png(&px, 64, 64);
        assert_eq!(&png[1..4], b"PNG");
    }
}
