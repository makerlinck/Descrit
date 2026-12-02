//! 发送前的图像处理：透明区域合成到白底 → 只缩小到长边不超过 `max_edge` → JPEG。
//!
//! JPEG 先用质量 90；超过 [`MAX_IMAGE_BYTES`] 时依次改用质量 80、70；仍然超过时以质量 70 每次把长边乘以
//! [`SHRINK_FACTOR`] 再编码（从合成后的原图缩小，不在缩小过的图上累积），直到不超过上限，或长边小于 16 像素
//! （这时发送最后一次的结果）。宽高比保持不变，不裁剪、不补边。

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use descrit_app::{RemoteError, RgbaImage, SentImage};
use image::ExtendedColorType;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;

/// 单张图像的上限（JPEG 字节，base64 之前）：3.5 MiB。base64 之后约 4.7 MB，低于常见网关 5 MB 的单图上限。
pub const MAX_IMAGE_BYTES: u64 = 3_670_016;

/// 依次尝试的 JPEG 质量。
pub const QUALITIES: [u8; 3] = [90, 80, 70];

/// 质量降到最低仍然超过上限时，每次把长边乘以这个系数。
pub const SHRINK_FACTOR: f64 = 0.8;

/// 继续缩小的最小长边。
const MIN_EDGE: u32 = 16;

/// 编码后的图像。
#[derive(Clone, Debug)]
pub struct EncodedImage {
    pub jpeg: Vec<u8>,
    /// 实际发送的尺寸与字节数
    pub sent: SentImage,
}

impl EncodedImage {
    /// 标准 base64（带填充）。
    pub fn base64(&self) -> String {
        STANDARD.encode(&self.jpeg)
    }
}

/// 按模块文档的规则编码。图像的缓冲区与尺寸不符、或无法编码为 JPEG（如边长超过 65535）时为
/// `Rejected`，status 为 0（在本地拒绝，没有发出请求）。
pub fn encode_jpeg(image: &RgbaImage, max_edge: u32) -> Result<EncodedImage, RemoteError> {
    encode_with_limit(image, max_edge, MAX_IMAGE_BYTES)
}

pub(crate) fn encode_with_limit(
    image: &RgbaImage,
    max_edge: u32,
    limit: u64,
) -> Result<EncodedImage, RemoteError> {
    let full = on_white(image)?;
    let (w, h) = fit(full.width(), full.height(), max_edge.max(1));
    let base = resized(&full, w, h);
    let mut last = Vec::new();
    for quality in QUALITIES {
        last = encode(&base, quality)?;
        if last.len() as u64 <= limit {
            return Ok(done(last, w, h));
        }
    }
    let quality = QUALITIES[QUALITIES.len() - 1];
    let (mut cw, mut ch) = (w, h);
    loop {
        let edge = (f64::from(cw.max(ch)) * SHRINK_FACTOR).floor() as u32;
        if edge < MIN_EDGE {
            return Ok(done(last, cw, ch));
        }
        (cw, ch) = fit(full.width(), full.height(), edge);
        last = encode(&resized(&full, cw, ch), quality)?;
        if last.len() as u64 <= limit {
            return Ok(done(last, cw, ch));
        }
    }
}

fn done(jpeg: Vec<u8>, width: u32, height: u32) -> EncodedImage {
    let sent = SentImage {
        width,
        height,
        bytes: jpeg.len() as u64,
    };
    EncodedImage { jpeg, sent }
}

/// 长边不超过 `max_edge` 的尺寸（只缩小；短边按比例取整，至少 1）。
pub(crate) fn fit(width: u32, height: u32, max_edge: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= max_edge {
        return (width, height);
    }
    let scale = |side: u32| {
        ((f64::from(side) * f64::from(max_edge) / f64::from(long)).round() as u32)
            .clamp(1, max_edge)
    };
    if width >= height {
        (max_edge, scale(height))
    } else {
        (scale(width), max_edge)
    }
}

fn resized(img: &image::RgbImage, width: u32, height: u32) -> image::RgbImage {
    if img.width() == width && img.height() == height {
        img.clone()
    } else {
        image::imageops::resize(img, width, height, FilterType::CatmullRom)
    }
}

/// RGBA → RGB，透明区域合成到白底。
fn on_white(image: &RgbaImage) -> Result<image::RgbImage, RemoteError> {
    let (w, h) = (image.width, image.height);
    let invalid = || RemoteError::Rejected {
        status: 0,
        message: format!(
            "the image buffer ({} bytes) does not match its size {w}x{h}",
            image.pixels.len()
        ),
    };
    if w == 0 || h == 0 || image.pixels.len() as u64 != u64::from(w) * u64::from(h) * 4 {
        return Err(invalid());
    }
    let mut rgb = Vec::with_capacity(image.pixels.len() / 4 * 3);
    for px in image.pixels.as_chunks::<4>().0 {
        let a = u32::from(px[3]);
        for &c in &px[..3] {
            rgb.push(((u32::from(c) * a + 255 * (255 - a) + 127) / 255) as u8);
        }
    }
    image::RgbImage::from_raw(w, h, rgb).ok_or_else(invalid)
}

fn encode(img: &image::RgbImage, quality: u8) -> Result<Vec<u8>, RemoteError> {
    let mut out = Vec::new();
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode(
            img.as_raw(),
            img.width(),
            img.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|e| RemoteError::Rejected {
            status: 0,
            message: format!("cannot encode the image as JPEG: {e}"),
        })?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 确定性的噪声（JPEG 压缩不了，便于让字节数超过上限）。
    fn noise(width: u32, height: u32) -> RgbaImage {
        let mut state = 0x2545_f491_4f6c_dd1du64;
        let mut pixels = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..width * height {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            let b = state.to_le_bytes();
            pixels.extend_from_slice(&[b[0], b[1], b[2], 255]);
        }
        RgbaImage {
            width,
            height,
            pixels,
        }
    }

    fn decode(jpeg: &[u8]) -> image::RgbImage {
        image::load_from_memory_with_format(jpeg, image::ImageFormat::Jpeg)
            .unwrap()
            .to_rgb8()
    }

    #[test]
    fn only_shrinks_to_the_long_edge() {
        assert_eq!(fit(100, 50, 40), (40, 20));
        assert_eq!(fit(50, 100, 40), (20, 40));
        assert_eq!(fit(30, 20, 40), (30, 20));
        assert_eq!(fit(1000, 1, 10), (10, 1));
        let img = noise(120, 60);
        let e = encode_jpeg(&img, 48).unwrap();
        assert_eq!((e.sent.width, e.sent.height), (48, 24));
        assert_eq!(e.sent.bytes, e.jpeg.len() as u64);
        let d = decode(&e.jpeg);
        assert_eq!((d.width(), d.height()), (48, 24));
        let e = encode_jpeg(&img, 4096).unwrap();
        assert_eq!((e.sent.width, e.sent.height), (120, 60));
    }

    #[test]
    fn transparency_is_composited_on_white() {
        // 左半边完全透明的红色，右半边不透明的蓝色
        let (w, h) = (32u32, 16u32);
        let mut pixels = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                if x < w / 2 {
                    pixels.extend_from_slice(&[255, 0, 0, 0]);
                } else {
                    pixels.extend_from_slice(&[0, 0, 255, 255]);
                }
            }
        }
        let e = encode_jpeg(
            &RgbaImage {
                width: w,
                height: h,
                pixels,
            },
            64,
        )
        .unwrap();
        let d = decode(&e.jpeg);
        let left = d.get_pixel(2, 8).0;
        assert!(left.iter().all(|c| *c > 240), "{left:?}");
        let right = d.get_pixel(29, 8).0;
        assert!(right[2] > 200 && right[0] < 40, "{right:?}");
        assert_eq!(e.base64(), STANDARD.encode(&e.jpeg));
    }

    #[test]
    fn oversized_images_degrade_quality_then_size() {
        let img = noise(96, 96);
        let rgb = on_white(&img).unwrap();
        let sizes: Vec<u64> = QUALITIES
            .iter()
            .map(|q| encode(&rgb, *q).unwrap().len() as u64)
            .collect();
        assert!(sizes[0] > sizes[1] && sizes[1] > sizes[2], "{sizes:?}");

        let e = encode_with_limit(&img, 96, sizes[0]).unwrap();
        assert_eq!((e.sent.bytes, e.sent.width), (sizes[0], 96));
        let e = encode_with_limit(&img, 96, sizes[0] - 1).unwrap();
        assert_eq!((e.sent.bytes, e.sent.width), (sizes[1], 96));
        let e = encode_with_limit(&img, 96, sizes[1] - 1).unwrap();
        assert_eq!((e.sent.bytes, e.sent.width), (sizes[2], 96));
        // 质量 70 仍然超过：长边 96 → 76
        let e = encode_with_limit(&img, 96, sizes[2] - 1).unwrap();
        assert_eq!((e.sent.width, e.sent.height), (76, 76));
        assert!(e.sent.bytes < sizes[2]);
        let d = decode(&e.jpeg);
        assert_eq!((d.width(), d.height()), (76, 76));
        // 再小：76 → 60 → 48 …，直到不超过上限
        let e = encode_with_limit(&img, 96, sizes[2] / 3).unwrap();
        assert!(e.sent.width < 76 && e.sent.bytes <= sizes[2] / 3, "{e:?}");
        // 上限小到做不到时，长边缩到 16 像素以下之前停止，发送最后一次的结果
        let e = encode_with_limit(&img, 96, 1).unwrap();
        assert!(
            e.sent.width >= MIN_EDGE && e.sent.width < 20,
            "{:?}",
            e.sent
        );
    }

    #[test]
    fn invalid_buffers_are_rejected_locally() {
        let img = RgbaImage {
            width: 4,
            height: 4,
            pixels: vec![0; 10],
        };
        assert!(matches!(
            encode_jpeg(&img, 64),
            Err(RemoteError::Rejected { status: 0, .. })
        ));
        let img = RgbaImage {
            width: 0,
            height: 4,
            pixels: vec![],
        };
        assert!(encode_jpeg(&img, 64).is_err());
    }
}
