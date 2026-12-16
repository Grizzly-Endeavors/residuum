//! Fitting an outbound image into what Teams shows inline.
//!
//! A bot with no Microsoft Graph permission can still post a picture: the
//! activity carries it as an attachment whose `contentUrl` is a base64 data
//! URI. Teams shows such a picture only within its limits for inline images
//! ("Send and receive inline images", Microsoft Learn): at most 1024 × 1024
//! pixels and 1 MB, as PNG, JPEG or a still GIF. A browser screenshot is
//! usually wider than that, so an image outside the limits is scaled down to
//! fit and encoded again: PNG first, since screenshots are mostly text, then
//! JPEG when the PNG is still over 1 MB.

use std::io::Cursor;

use base64::Engine as _;
use image::{DynamicImage, ImageFormat};

/// Largest width or height Teams shows inline.
pub(super) const MAX_DIMENSION: u32 = 1024;
/// Largest inline image Teams accepts, before base64 encoding.
pub(super) const MAX_BYTES: usize = 1024 * 1024;
const JPEG_QUALITY: u8 = 85;

/// An image ready to post inline: within Teams' limits, in a format it shows.
#[derive(Debug)]
pub(super) struct InlineImage {
    pub(super) media_type: &'static str,
    pub(super) bytes: Vec<u8>,
    /// The original and new size when the image had to be scaled down.
    pub(super) resized: Option<((u32, u32), (u32, u32))>,
}

impl InlineImage {
    pub(super) fn data_uri(&self) -> String {
        format!(
            "data:{};base64,{}",
            self.media_type,
            base64::engine::general_purpose::STANDARD.encode(&self.bytes)
        )
    }
}

/// Why an image could not be fitted, worded to finish "I couldn't show it
/// here because …".
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(super) enum FitError {
    #[error("it isn't an image format I can read")]
    Unreadable,
    #[error("it is still over Teams' 1 MB limit for pictures after shrinking it")]
    TooLarge,
}

/// Fit `bytes` into Teams' inline image limits, scaling and re-encoding only
/// when the image is outside them. CPU-bound: call it off the async runtime.
pub(super) fn fit(bytes: &[u8]) -> Result<InlineImage, FitError> {
    let format = image::guess_format(bytes).map_err(|e| unreadable(&e))?;
    // Anything else, a GIF included, is re-encoded below: Teams won't show
    // an animated GIF, and a still one's frame as a PNG looks the same.
    let shown_as_is = if format == ImageFormat::Png {
        Some("image/png")
    } else if format == ImageFormat::Jpeg {
        Some("image/jpeg")
    } else {
        None
    };
    let (width, height) = image::ImageReader::with_format(Cursor::new(bytes), format)
        .into_dimensions()
        .map_err(|e| unreadable(&e))?;
    let within_size = width <= MAX_DIMENSION && height <= MAX_DIMENSION;

    if let Some(media_type) = shown_as_is
        && within_size
        && bytes.len() <= MAX_BYTES
    {
        return Ok(InlineImage {
            media_type,
            bytes: bytes.to_vec(),
            resized: None,
        });
    }

    let mut picture =
        image::load_from_memory_with_format(bytes, format).map_err(|e| unreadable(&e))?;
    let resized = if within_size {
        None
    } else {
        picture = picture.resize(
            MAX_DIMENSION,
            MAX_DIMENSION,
            image::imageops::FilterType::Triangle,
        );
        Some(((width, height), (picture.width(), picture.height())))
    };

    // A photo stays a JPEG; anything else tries PNG first so text stays sharp.
    if format != ImageFormat::Jpeg
        && let Some(png) = encode_png(&picture)
        && png.len() <= MAX_BYTES
    {
        return Ok(InlineImage {
            media_type: "image/png",
            bytes: png,
            resized,
        });
    }
    match encode_jpeg(&picture) {
        Some(jpeg) if jpeg.len() <= MAX_BYTES => Ok(InlineImage {
            media_type: "image/jpeg",
            bytes: jpeg,
            resized,
        }),
        Some(_) => Err(FitError::TooLarge),
        None => Err(FitError::Unreadable),
    }
}

fn unreadable(e: &image::ImageError) -> FitError {
    tracing::debug!(error = %e, "could not read an image for teams");
    FitError::Unreadable
}

fn encode_png(picture: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    match picture.write_to(&mut Cursor::new(&mut out), ImageFormat::Png) {
        Ok(()) => Some(out),
        Err(e) => {
            tracing::warn!(error = %e, "failed to encode an image as PNG for teams");
            None
        }
    }
}

fn encode_jpeg(picture: &DynamicImage) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY);
    match picture.to_rgb8().write_with_encoder(encoder) {
        Ok(()) => Some(out),
        Err(e) => {
            tracing::warn!(error = %e, "failed to encode an image as JPEG for teams");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Vec::new();
        picture
            .write_to(&mut Cursor::new(&mut out), format)
            .expect("test image encodes");
        out
    }

    fn flat(width: u32, height: u32) -> DynamicImage {
        DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([30, 120, 200]),
        ))
    }

    /// Random pixels, which PNG can't compress. Gray noise is still small
    /// as a JPEG (about 0.7 MB at 1024 × 1024); colour noise isn't (about
    /// 1.7 MB).
    fn noise(width: u32, height: u32, gray: bool) -> DynamicImage {
        let mut state: u32 = 0x9E37_79B9;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            state.to_le_bytes()[0]
        };
        DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, |_, _| {
            if gray {
                let v = next();
                image::Rgb([v, v, v])
            } else {
                image::Rgb([next(), next(), next()])
            }
        }))
    }

    #[test]
    fn a_small_png_is_sent_unchanged() {
        let png = encode(&flat(800, 600), ImageFormat::Png);

        let fitted = fit(&png).expect("a small png fits");

        assert_eq!(fitted.media_type, "image/png");
        assert_eq!(
            fitted.bytes, png,
            "an image within the limits is not re-encoded"
        );
        assert_eq!(fitted.resized, None);
    }

    #[test]
    fn a_screenshot_wider_than_teams_allows_is_scaled_to_fit() {
        let png = encode(&flat(1280, 720), ImageFormat::Png);

        let fitted = fit(&png).expect("a wide screenshot fits once scaled");

        assert_eq!(fitted.media_type, "image/png");
        assert_eq!(fitted.resized, Some(((1280, 720), (1024, 576))));
        let shown = image::load_from_memory(&fitted.bytes).expect("result decodes");
        assert_eq!((shown.width(), shown.height()), (1024, 576));
    }

    #[test]
    fn a_png_still_over_a_megabyte_after_scaling_becomes_a_jpeg() {
        let png = encode(&noise(1024, 1024, true), ImageFormat::Png);
        assert!(png.len() > MAX_BYTES, "the test image must start over 1 MB");

        let fitted = fit(&png).expect("gray noise fits as a jpeg");

        assert_eq!(fitted.media_type, "image/jpeg");
        assert!(
            fitted.bytes.len() <= MAX_BYTES,
            "{} bytes",
            fitted.bytes.len()
        );
        assert_eq!(fitted.resized, None, "it was already within 1024 px");
    }

    #[test]
    fn an_image_over_a_megabyte_even_as_a_jpeg_is_too_large() {
        let png = encode(&noise(1024, 1024, false), ImageFormat::Png);

        assert_eq!(fit(&png).unwrap_err(), FitError::TooLarge);
    }

    #[test]
    fn a_gif_is_sent_as_a_png() {
        let gif = encode(&flat(64, 64), ImageFormat::Gif);

        let fitted = fit(&gif).expect("a gif fits");

        assert_eq!(fitted.media_type, "image/png");
        assert_eq!(
            image::guess_format(&fitted.bytes).expect("result has a format"),
            ImageFormat::Png
        );
    }

    #[test]
    fn bytes_that_are_not_an_image_are_unreadable() {
        assert_eq!(
            fit(b"%PDF-1.7 not a picture").unwrap_err(),
            FitError::Unreadable
        );
    }

    #[test]
    fn data_uri_carries_the_media_type_and_base64_bytes() {
        let image = InlineImage {
            media_type: "image/png",
            bytes: b"png!".to_vec(),
            resized: None,
        };

        assert_eq!(image.data_uri(), "data:image/png;base64,cG5nIQ==");
    }
}
