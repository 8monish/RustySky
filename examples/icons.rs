//! Draws the packaged icons from the mark the application itself draws.
//! Run `cargo run --example icons` after changing the mark.
use std::{error::Error, fs, io::Cursor};

use image::RgbaImage;

fn main() -> Result<(), Box<dyn Error>> {
    let folder = concat!(env!("CARGO_MANIFEST_DIR"), "/packaging/icons");
    fs::write(format!("{folder}/rustysky.png"), png(&logo(1024)?)?)?;

    // Old Windows code reads only the largest size as PNG, so the others are
    // bitmaps.
    let sizes = [16u32, 20, 24, 32, 40, 48, 64, 256];
    let mut directory = [0u16, 1, sizes.len() as u16].map(u16::to_le_bytes).concat();
    let mut images = Vec::new();
    for size in sizes {
        let pixels = logo(size)?;
        let image = if size == 256 {
            png(&pixels)?
        } else {
            bitmap(&pixels)
        };
        let offset = 6 + 16 * sizes.len() + images.len();
        // A size of 256 is stored as 0.
        directory.extend([size as u8, size as u8, 0, 0, 1, 0, 32, 0]);
        directory.extend((image.len() as u32).to_le_bytes());
        directory.extend((offset as u32).to_le_bytes());
        images.extend(image);
    }
    directory.extend(images);
    fs::write(format!("{folder}/rustysky.ico"), directory)?;
    Ok(())
}

fn logo(size: u32) -> Result<RgbaImage, &'static str> {
    let pixels = rustysky::overlay::logo(size).ok_or("The mark could not be drawn")?;
    let colors = pixels.pixels().iter().flat_map(|pixel| {
        let c = pixel.demultiply();
        [c.red(), c.green(), c.blue(), c.alpha()]
    });
    RgbaImage::from_raw(size, size, colors.collect()).ok_or("The mark has the wrong size")
}

fn png(pixels: &RgbaImage) -> image::ImageResult<Vec<u8>> {
    let mut file = Cursor::new(Vec::new());
    pixels.write_to(&mut file, image::ImageFormat::Png)?;
    Ok(file.into_inner())
}

/// The headerless bitmap format of icons: rows from the bottom up, then a
/// mask, which is unused because the pixels have their own transparency.
fn bitmap(pixels: &RgbaImage) -> Vec<u8> {
    let size = pixels.width();
    let mut image = Vec::new();
    for field in [40, size, size * 2, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
        image.extend(field.to_le_bytes());
    }
    for row in pixels.rows().rev() {
        for pixel in row {
            let [r, g, b, a] = pixel.0;
            image.extend([b, g, r, a]);
        }
    }
    let mask = size.div_ceil(32) * 4 * size;
    image.resize(image.len() + mask as usize, 0);
    image
}
