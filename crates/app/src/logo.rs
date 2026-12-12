//! The Postman-Rust logo: a rust-orange disc with a white paper plane ("send").
//! Drawn in code so the same geometry is used for the window icon, the app bundle icon
//! (`postman-rust --write-icon <file.png>`) and the in-app header.

use egui::{Color32, Pos2, Sense, Ui, Vec2, pos2};

/// Brand color (rust orange).
pub const BRAND: Color32 = Color32::from_rgb(242, 84, 27);
const BRAND_DARK: Color32 = Color32::from_rgb(214, 64, 14);

/// Paper plane in unit coordinates (0..1), two triangles: upper wing and lower wing.
const UPPER: [(f32, f32); 3] = [(0.22, 0.53), (0.79, 0.23), (0.50, 0.61)];
const LOWER: [(f32, f32); 3] = [(0.50, 0.61), (0.79, 0.23), (0.61, 0.79)];

fn in_tri(p: (f32, f32), t: &[(f32, f32); 3]) -> bool {
    let s = |a: (f32, f32), b: (f32, f32), c: (f32, f32)| (a.0 - c.0) * (b.1 - c.1) - (b.0 - c.0) * (a.1 - c.1);
    let d1 = s(p, t[0], t[1]);
    let d2 = s(p, t[1], t[2]);
    let d3 = s(p, t[2], t[0]);
    let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
    let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
    !(neg && pos)
}

/// Color of the logo at unit coordinate `p` (premultiplied-free RGBA).
fn sample(p: (f32, f32)) -> [f32; 4] {
    let (dx, dy) = (p.0 - 0.5, p.1 - 0.5);
    if dx * dx + dy * dy > 0.25 {
        return [0.0; 4];
    }
    let (r, g, b) = if in_tri(p, &UPPER) {
        (255.0, 255.0, 255.0)
    } else if in_tri(p, &LOWER) {
        (255.0, 222.0, 208.0)
    } else {
        // Subtle vertical shading of the disc.
        let t = p.1;
        let lerp = |a: u8, b: u8| a as f32 + (b as f32 - a as f32) * t;
        (lerp(BRAND.r(), BRAND_DARK.r()), lerp(BRAND.g(), BRAND_DARK.g()), lerp(BRAND.b(), BRAND_DARK.b()))
    };
    [r, g, b, 255.0]
}

/// RGBA pixels (unmultiplied alpha) of a `size`×`size` logo, 4×4 supersampled.
pub fn rgba(size: u32) -> Vec<u8> {
    const SS: u32 = 4;
    let mut out = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let mut acc = [0.0f32; 4];
            for sy in 0..SS {
                for sx in 0..SS {
                    let u = (x as f32 + (sx as f32 + 0.5) / SS as f32) / size as f32;
                    let v = (y as f32 + (sy as f32 + 0.5) / SS as f32) / size as f32;
                    let c = sample((u, v));
                    let a = c[3] / 255.0;
                    acc[0] += c[0] * a;
                    acc[1] += c[1] * a;
                    acc[2] += c[2] * a;
                    acc[3] += a;
                }
            }
            let n = (SS * SS) as f32;
            let a = acc[3] / n;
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

pub fn icon_data() -> egui::IconData {
    let size = 256;
    egui::IconData { rgba: rgba(size), width: size, height: size }
}

/// Paint the logo into a `size`×`size` square.
pub fn paint(ui: &mut Ui, size: f32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    let p = ui.painter();
    p.circle_filled(rect.center(), size / 2.0, BRAND);
    let map = |(x, y): (f32, f32)| -> Pos2 { pos2(rect.left() + x * size, rect.top() + y * size) };
    let tri = |t: &[(f32, f32); 3], c: Color32| {
        egui::Shape::convex_polygon(t.iter().map(|&q| map(q)).collect(), c, egui::Stroke::NONE)
    };
    p.add(tri(&UPPER, Color32::WHITE));
    p.add(tri(&LOWER, Color32::from_rgb(255, 222, 208)));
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
        let center = ((32 * 64 + 32) * 4) as usize;
        assert_eq!(px[center + 3], 255);
        let png = encode_png(&px, 64, 64);
        assert_eq!(&png[1..4], b"PNG");
    }
}
