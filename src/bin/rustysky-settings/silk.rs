//! A continuous field of folded satin behind the glass. No desktop sampling.
use eframe::egui::ColorImage;
use image::{Rgba, RgbaImage, imageops::fast_blur};
use std::sync::OnceLock;

pub(super) fn textures(dark: bool) -> &'static [ColorImage; 2] {
    static ART: [OnceLock<[ColorImage; 2]>; 2] = [OnceLock::new(), OnceLock::new()];
    ART[dark as usize].get_or_init(|| {
        const HEIGHT: u32 = 640;
        let wallpaper = RgbaImage::from_fn(HEIGHT * 3 / 2, HEIGHT, |x, y| {
            let [r, g, b] = silk(x as f32 / HEIGHT as f32, y as f32 / HEIGHT as f32, dark);
            Rgba([r, g, b, 255])
        });
        let image = |art: &RgbaImage| {
            ColorImage::from_rgba_unmultiplied(
                [art.width() as usize, art.height() as usize],
                art.as_raw(),
            )
        };
        [image(&wallpaper), image(&fast_blur(&wallpaper, 10.))]
    })
}

fn silk(x: f32, y: f32, dark: bool) -> [u8; 3] {
    let ridge = |d: f32, w: f32| (-(d / w).powi(2)).exp();
    let u = x - 0.75;
    let v = y - 0.5;
    let z = v + u * 0.56 - 0.18 * (u * 5.2 + v * 1.9).sin();
    let mut light = 0.12 + 0.23 * ridge(z + 0.22, 0.36);
    for (i, offset) in [-0.56, -0.27, 0.02, 0.22, 0.53].into_iter().enumerate() {
        let f = i as f32;
        let d = z - offset + 0.10 * (u * 3.8 + v * 2.2 + f * 1.22).sin();
        light += 0.40 * ridge(d + 0.045, 0.094)
            + 0.19 * ridge(d + 0.01, 0.024)
            + 0.16 * ridge(d, 0.0035)
            - 0.26 * ridge(d - 0.075, 0.082);
    }
    let cool = ridge(u - 0.29, 0.56) * 0.9 + 0.10;
    let (base, range) = if dark {
        ([17., 19., 20.], [90., 84., 73.])
    } else {
        ([150., 154., 150.], [95., 86., 79.])
    };
    let grain = ((x * 12677. + y * 35453.).sin() * 46579.).fract() * 1.35;
    std::array::from_fn(|i| {
        let tint = [-27., 6., 8.][i] * cool * light;
        (base[i] + range[i] * light + tint + grain).clamp(0., if dark { 116. } else { 242. }) as u8
    })
}
