//! Pictures attached to journal entries.

use anyhow::Context;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{overlay, FilterType};
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageReader, Rgba, RgbaImage, RgbImage};
use std::io::Cursor;

pub const MAX_PER_ENTRY: usize = 4;

/// Sharp on any phone screen at a small fraction of a camera file's size.
const MAX_SIDE: u32 = 1600;
const JPEG_QUALITY: u8 = 82;

/// Turns a picked picture into what is stored: upright, no larger than needed,
/// and encoded anew. The last part leaves out everything a camera adds to the
/// file, such as where the picture was taken.
pub fn prepare(file: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut decoder = ImageReader::new(Cursor::new(file))
        .with_guessed_format()?
        .into_decoder()
        .context("this kind of picture can't be opened")?;
    // Unreadable camera data is no reason to refuse the picture itself.
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let picture = DynamicImage::from_decoder(decoder).context("the picture is damaged")?;

    let mut picture = shrink(picture, MAX_SIDE);
    picture.apply_orientation(orientation);

    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY).encode_image(&flatten(picture))?;
    Ok(jpeg)
}

/// A stored picture as pixels, with neither side longer than `max_side`.
pub fn decode(jpeg: &[u8], max_side: u32) -> anyhow::Result<RgbImage> {
    let picture = image::load_from_memory(jpeg).context("the picture is damaged")?;
    Ok(shrink(picture, max_side).into_rgb8())
}

fn shrink(picture: DynamicImage, max_side: u32) -> DynamicImage {
    if picture.width().max(picture.height()) <= max_side {
        return picture;
    }
    picture.resize(max_side, max_side, FilterType::CatmullRom)
}

/// JPEG has no transparency, and dropping it would leave those parts black.
fn flatten(picture: DynamicImage) -> RgbImage {
    if !picture.color().has_alpha() {
        return picture.into_rgb8();
    }
    let white = Rgba([255, 255, 255, 255]);
    let mut page = RgbaImage::from_pixel(picture.width(), picture.height(), white);
    overlay(&mut page, &picture.into_rgba8(), 0, 0);
    DynamicImage::from(page).into_rgb8()
}
