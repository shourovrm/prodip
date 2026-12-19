//! Getting pictures ready for a model: decoded, scaled down when large, and
//! base64-encoded. Large images cost many tokens and models scale them down
//! anyway, so sending them smaller loses little.

use std::io::Cursor;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use image::{ImageFormat, imageops::FilterType};

use crate::message::Part;
use crate::{Context, Result};

/// The longest side a picture keeps; larger ones are scaled down to this.
const MAX_SIDE: u32 = 1568;

/// Turns image file bytes (PNG, JPEG or WebP) into a message part.
///
/// # Errors
/// Fails when the bytes are not an image of a supported type.
pub fn image_part(bytes: &[u8]) -> Result<Part> {
    let format = image::guess_format(bytes).context("recognising the image type")?;
    let picture =
        image::load_from_memory_with_format(bytes, format).context("decoding the image")?;
    if picture.width() <= MAX_SIDE && picture.height() <= MAX_SIDE {
        return Ok(Part::Image {
            media_type: format.to_mime_type().to_string(),
            data: STANDARD.encode(bytes),
        });
    }
    let smaller = picture.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle);
    let mut png = Cursor::new(Vec::new());
    smaller
        .write_to(&mut png, ImageFormat::Png)
        .context("encoding the scaled image")?;
    Ok(Part::Image {
        media_type: "image/png".to_string(),
        data: STANDARD.encode(png.into_inner()),
    })
}

/// Whether a file name looks like a picture `image_part` can read.
#[must_use]
pub fn is_image_path(path: &std::path::Path) -> bool {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase());
    matches!(extension.as_deref(), Some("png" | "jpg" | "jpeg" | "webp"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, RgbImage};

    fn png_of_size(width: u32, height: u32) -> Vec<u8> {
        let picture = DynamicImage::ImageRgb8(RgbImage::new(width, height));
        let mut bytes = Cursor::new(Vec::new());
        picture.write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }

    fn decoded_size(part: &Part) -> (u32, u32) {
        let Part::Image { data, .. } = part else {
            panic!("not an image")
        };
        let picture = image::load_from_memory(&STANDARD.decode(data).unwrap()).unwrap();
        (picture.width(), picture.height())
    }

    #[test]
    fn a_small_image_is_sent_as_it_is() {
        let part = image_part(&png_of_size(10, 20)).unwrap();
        assert_eq!(decoded_size(&part), (10, 20));
    }

    #[test]
    fn a_large_image_is_scaled_to_the_longest_side() {
        let part = image_part(&png_of_size(3136, 1000)).unwrap();
        assert_eq!(decoded_size(&part), (1568, 500));
    }

    #[test]
    fn text_is_not_an_image() {
        assert!(image_part(b"hello").is_err());
    }
}
