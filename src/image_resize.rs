use crate::{
    errors::{self, ErrorCode},
    files,
};
use base64::Engine;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, Rgb, RgbImage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io::Cursor,
    path::{Path, PathBuf},
};

const MAX_EDGE: u32 = 1568;
const MAX_PIXELS: u64 = 25_000_000;
const TARGET_BYTES: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Encoding {
    Png,
    Jpeg,
    Webp,
}

impl Encoding {
    fn mime(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ModelImage {
    id: uuid::Uuid,
    encoding: Encoding,
}

pub fn directory(data_dir: &Path) -> PathBuf {
    data_dir.join("model-images")
}

pub struct PreparedImage {
    bytes: Vec<u8>,
    encoding: Encoding,
    pub width: u32,
    pub height: u32,
    pub original_width: u32,
    pub original_height: u32,
    pub reuse_original: bool,
}

impl PreparedImage {
    pub fn mime(&self) -> &'static str {
        self.encoding.mime()
    }

    pub fn save(&self, directory: &Path) -> anyhow::Result<ModelImage> {
        let stored = ModelImage {
            id: uuid::Uuid::new_v4(),
            encoding: self.encoding,
        };
        std::fs::create_dir_all(directory)?;
        files::atomic_write_path(&stored.path(directory), &self.bytes, true)?;
        Ok(stored)
    }
}

impl ModelImage {
    pub fn path(&self, directory: &Path) -> PathBuf {
        directory.join(self.id.to_string())
    }

    pub fn wire_part(&self, directory: &Path) -> anyhow::Result<Value> {
        let bytes = files::read_bytes(&self.path(directory))?;
        Ok(wire_part(self.encoding.mime(), &bytes))
    }
}

pub fn wire_part(mime: &str, bytes: &[u8]) -> Value {
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    json!({"type":"image_url","image_url":{"url":format!("data:{mime};base64,{data}")}})
}

pub fn supported_format(bytes: &[u8]) -> Option<ImageFormat> {
    image::guess_format(bytes)
        .ok()
        .filter(|format| match format {
            ImageFormat::Bmp => bytes.get(14..18).is_some_and(|header| {
                matches!(header, [12 | 16 | 40 | 52 | 56 | 64 | 108 | 124, 0, 0, 0])
            }),
            ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP | ImageFormat::Gif => true,
            _ => false,
        })
}

pub fn prepare(bytes: &[u8], format: ImageFormat) -> anyhow::Result<PreparedImage> {
    let invalid = |error: image::ImageError| {
        errors::error(
            ErrorCode::UnsupportedImage,
            format!("无法处理图片：{error}"),
        )
    };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(invalid)?;
    use image::ImageDecoder;
    let (original_width, original_height) = decoder.dimensions();
    errors::require(
        u64::from(original_width) * u64::from(original_height) <= MAX_PIXELS,
        ErrorCode::UnsupportedImage,
        "图片像素数超过 2500 万",
    )?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(invalid)?;
    let original_encoding = match format {
        ImageFormat::Png => Some(Encoding::Png),
        ImageFormat::Jpeg => Some(Encoding::Jpeg),
        ImageFormat::WebP => Some(Encoding::Webp),
        _ => None,
    };
    let fits = original_width.max(original_height) <= MAX_EDGE;
    let (encoding, output, reuse_original) = if let Some(encoding) =
        original_encoding.filter(|_| fits && bytes.len() <= TARGET_BYTES)
    {
        (encoding, bytes.to_vec(), true)
    } else {
        if !fits {
            image = image.resize(MAX_EDGE, MAX_EDGE, image::imageops::FilterType::Triangle);
        }
        let mut png = Cursor::new(Vec::new());
        image
            .write_to(&mut png, ImageFormat::Png)
            .map_err(invalid)?;
        let png = png.into_inner();
        let (encoding, output) = if png.len() <= TARGET_BYTES {
            (Encoding::Png, png)
        } else {
            let mut rgb = RgbImage::new(image.width(), image.height());
            let rgba = image.to_rgba8();
            for (x, y, pixel) in rgba.enumerate_pixels() {
                let alpha = u32::from(pixel[3]);
                let blend =
                    |channel: u8| ((u32::from(channel) * alpha + 255 * (255 - alpha)) / 255) as u8;
                rgb.put_pixel(
                    x,
                    y,
                    Rgb([blend(pixel[0]), blend(pixel[1]), blend(pixel[2])]),
                );
            }
            let mut jpeg = Vec::new();
            image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
                .encode_image(&rgb)
                .map_err(invalid)?;
            if jpeg.len() < png.len() {
                (Encoding::Jpeg, jpeg)
            } else {
                (Encoding::Png, png)
            }
        };
        if let Some(original) = original_encoding.filter(|_| fits && bytes.len() <= output.len()) {
            (original, bytes.to_vec(), true)
        } else {
            (encoding, output, false)
        }
    };
    Ok(PreparedImage {
        bytes: output,
        encoding,
        width: image.width(),
        height: image.height(),
        original_width,
        original_height,
        reuse_original,
    })
}
