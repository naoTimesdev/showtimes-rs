//! A simple image/avatar handling

use std::num::NonZeroUsize;

use gambaran::{
    OpenOptions,
    core::{
        decoder::Source,
        identify::{Format, identify},
    },
};
use tokio::io::AsyncReadExt;

/// The maximum image size in bytes
pub const MAX_IMAGE_SIZE: u64 = 2 * 1024 * 1024;
/// The maximum image dimension in pixels
pub const MAX_IMAGE_DIMENSION: u32 = 2048;

/// A simple image/avatar handling format type
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormatMini {
    /// PNG
    Png,
    /// JPEG
    Jpeg,
    /// GIF
    Gif,
    /// WEBP
    WebP,
    /// JPEG XL
    Jxl,
    /// AVIF, with either AV1 or AV2
    Avif,
}

impl ImageFormatMini {
    /// Convert the image format into a content type
    pub fn as_content_type(&self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::WebP => "image/webp",
            Self::Jxl => "image/jxl",
            Self::Avif => "image/avif",
        }
    }

    /// Convert the image format into an extension
    pub fn as_extension(&self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::WebP => "webp",
            Self::Jxl => "jxl",
            Self::Avif => "avif",
        }
    }
}

/// Detect the image format from the first bytes
pub fn detect_format(data: &[u8]) -> Option<ImageFormatMini> {
    match identify(data)? {
        Format::Png => Some(ImageFormatMini::Png),
        Format::Jpeg => Some(ImageFormatMini::Jpeg),
        Format::Gif => Some(ImageFormatMini::Gif),
        Format::Webp => Some(ImageFormatMini::WebP),
        Format::Jxl => Some(ImageFormatMini::Jxl),
        Format::Avif => Some(ImageFormatMini::Avif),
        _ => None,
    }
}

/// Read an uploaded image, and check that it can be decoded
///
/// # Errors
/// - Image is too large (2MB max)
/// - Invalid image format when loading
/// - Image width/height too large (2048px max)
pub async fn read_upload_data(
    image_data: tokio::fs::File,
) -> std::io::Result<(ImageFormatMini, Vec<u8>)> {
    let mut data = Vec::new();
    // One byte more than allowed, to notice when it is too large
    image_data
        .take(MAX_IMAGE_SIZE + 1)
        .read_to_end(&mut data)
        .await?;

    tokio::task::spawn_blocking(move || check_image(&data).map(|format| (format, data)))
        .await?
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

fn check_image(data: &[u8]) -> Result<ImageFormatMini, String> {
    if data.len() as u64 > MAX_IMAGE_SIZE {
        return Err("Image size too large, max 2MB".to_string());
    }
    let format = detect_format(data).ok_or("Invalid image format")?;

    let options = OpenOptions {
        threads: NonZeroUsize::MIN,
        ..OpenOptions::default()
    };
    // This only reads the header, so a huge image is refused before it is decoded
    let image = gambaran::open(Source::from_bytes(data), options)
        .map_err(|e| format!("Invalid image: {e}"))?;
    if image.height() > MAX_IMAGE_DIMENSION {
        return Err("Image height too large, max 2048px".to_string());
    }
    if image.width() > MAX_IMAGE_DIMENSION {
        return Err("Image width too large, max 2048px".to_string());
    }
    image.load().map_err(|e| format!("Invalid image: {e}"))?;

    Ok(format)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_check_image() {
        let png = include_bytes!("../../../showtimes_metadata/tests/images/cover.png");
        let jxl = include_bytes!("../../../showtimes_metadata/tests/images/cover.jxl");
        let avif = include_bytes!("../../../showtimes_metadata/tests/images/cover.avif");
        let av2 = include_bytes!("../../../showtimes_metadata/tests/images/av2.avif");
        assert_eq!(check_image(png), Ok(ImageFormatMini::Png));
        assert_eq!(check_image(jxl), Ok(ImageFormatMini::Jxl));
        assert_eq!(check_image(avif), Ok(ImageFormatMini::Avif));
        assert_eq!(check_image(av2), Ok(ImageFormatMini::Avif));

        // 4096 pixels wide, according to its header
        let mut wide = png.to_vec();
        wide[16..20].copy_from_slice(&4096u32.to_be_bytes());
        let too_large = vec![0; MAX_IMAGE_SIZE as usize + 1];
        for bad in [
            &png[..40],
            &avif[..200],
            b"BM not supported",
            b"",
            &wide,
            &too_large,
        ] {
            assert!(check_image(bad).is_err());
        }
    }
}
