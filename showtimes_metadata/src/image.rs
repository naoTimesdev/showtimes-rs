//! Some image related functions to handle cover image

use std::num::NonZeroUsize;

use crate::errors::{MetadataError, MetadataImageError};
use gambaran::{
    OpenOptions,
    convert::{Space, Target},
    core::{decoder::Source, error::Result as ImageResult, pixel::SampleType},
};
use kmeans_colors::{Kmeans, Sort, get_kmeans_hamerly};
use palette::{IntoColor, Lab, Srgb};

/// The colors are taken from a copy of the image that fits in this size
const SAMPLE_SIZE: (u32, u32) = (256, 256);
/// Refuse images with more pixels than this, before they are decoded
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

/// Gets the dominant colors of an image given as a byte array.
///
/// Returns a vector of up to 5 colors in the format of 0xRRGGBB, the most prominent color of
/// the image is the first one.
///
/// The colors are determined by the k-means clustering algorithm. This takes a while, so do not
/// call it directly from async code.
pub fn get_dominant_colors(image_bytes: &[u8]) -> Result<Vec<u32>, MetadataError> {
    let pixels = sample_pixels(image_bytes).map_err(MetadataImageError::LoadError)?;
    let lab_pixels: Vec<Lab> = pixels
        .as_chunks()
        .0
        .iter()
        .map(|&[red, green, blue]| {
            Srgb::new(red, green, blue)
                .into_linear::<f32>()
                .into_color()
        })
        .collect();

    let mut result = Kmeans::new();
    for i in 0..2 {
        let run_result = get_kmeans_hamerly(5, 20, 5.0, false, &lab_pixels, i);
        if run_result.score < result.score {
            result = run_result;
        }
    }

    let mut colors = Lab::sort_indexed_colors(&result.centroids, &result.indices);
    colors.sort_unstable_by(|a, b| (b.percentage).total_cmp(&a.percentage));

    if colors.is_empty() {
        return Err(MetadataImageError::NoDominantColor.into());
    }
    Ok(colors
        .into_iter()
        .map(|color| {
            let color: Srgb = color.centroid.into_color();
            let color = color.into_format::<u8>();
            u32::from_be_bytes([0, color.red, color.green, color.blue])
        })
        .collect())
}

/// Decode an image into a small copy, as 8-bit RGB
fn sample_pixels(image_bytes: &[u8]) -> ImageResult<Vec<u8>> {
    let options = OpenOptions {
        threads: NonZeroUsize::MIN,
        max_pixels: Some(MAX_PIXELS),
        ..OpenOptions::default()
    };
    let image = gambaran::open(Source::from_bytes(image_bytes), options)?;

    image
        .thumbnail(SAMPLE_SIZE, image.resize_options("area", false)?, false)?
        .convert(Target {
            space: Some(Space::Rgb),
            alpha: Some(false),
            depth: Some(8),
            sample: Some(SampleType::Integer),
            ..Target::default()
        })?
        .tobytes()
}

/// Parse a hex color string into a [`u32`].
///
/// Format should be: `#RRGGBB`.
pub fn hex_to_u32(hex: &str) -> Result<u32, MetadataError> {
    hex.strip_prefix('#')
        .filter(|digits| digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit()))
        .and_then(|digits| u32::from_str_radix(digits, 16).ok())
        .ok_or_else(|| MetadataImageError::InvalidHexColor(hex.to_string()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_hex_to_u32() {
        assert_eq!(hex_to_u32("#E6E6E6").unwrap(), 15132390);
        assert_eq!(hex_to_u32("#E2B7D1").unwrap(), 14858193);
        assert_eq!(hex_to_u32("#485591").unwrap(), 4740497);
    }

    #[test]
    fn test_invalid_hex_colors() {
        for hex in ["", "E6E6E6", "#E6E6E", "#E6E6E6FF", "#+6E6E6", "#ああ"] {
            assert!(hex_to_u32(hex).is_err(), "{hex}");
        }
    }

    #[test]
    fn test_dominant_color_of_each_format() {
        // Three quarters is #C83232, the rest #3232C8
        for (name, data) in [
            (
                "gif",
                include_bytes!("../tests/images/cover.gif").as_slice(),
            ),
            ("jpg", include_bytes!("../tests/images/cover.jpg")),
            ("avif", include_bytes!("../tests/images/cover.avif")),
            ("jxl", include_bytes!("../tests/images/cover.jxl")),
            ("png", include_bytes!("../tests/images/cover.png")),
            ("webp", include_bytes!("../tests/images/cover.webp")),
        ] {
            let color = get_dominant_colors(data).unwrap()[0];
            let [_, red, green, blue] = color.to_be_bytes();
            let is_close = |a: u8, b: u8| a.abs_diff(b) <= 6;
            assert!(
                is_close(red, 0xC8) && is_close(green, 0x32) && is_close(blue, 0x32),
                "{name}: {color:06X}"
            );
        }
        assert!(get_dominant_colors(b"not an image").is_err());
    }
}
