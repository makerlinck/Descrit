//! 图像：读取宽高（EXIF 方向校正后）与生成 JPEG 缩略图。

use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};

use descrit_app::{ImageDecoder, ImageInfo, MediaError, Thumbnailer};
use descrit_domain::{AssetId, MediaType, oriented_size, thumbnail_size};
use image::codecs::jpeg::JpegEncoder;
use image::error::ImageError;
use image::metadata::Orientation;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, RgbImage};

use crate::fs::temp_name;

/// 透明区域铺的中性灰底。
const MATTE: [u8; 3] = [128, 128, 128];
const JPEG_QUALITY: u8 = 85;
const THUMB_SIZES: [u32; 2] = [256, 512];

/// 像素数上限（按文件头中的宽高判断，不解码）：1 亿像素，RGBA8 解码约 400 MB。
pub const MAX_PIXELS: u64 = 100_000_000;
/// 单边上限。
pub const MAX_SIDE: u32 = 30_000;
/// 一次解码允许分配的内存上限（image 的 Limits；例如 16 位 PNG 会超过）。
pub const MAX_DECODE_ALLOC: u64 = 512 * 1024 * 1024;
/// 同时解码的图片数上限：解码是内存的主要来源，导入任务与按需生成 512 缩略图共用。
pub const MAX_CONCURRENT_DECODES: usize = 3;

/// 缩略图缓存：`cache/thumbs/<sha256>_<size>.jpg`。
pub struct ImageThumbnailer {
    root: PathBuf,
    decodes: Permits,
}

impl ImageThumbnailer {
    pub fn new(root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Self {
            root,
            decodes: Permits::new(MAX_CONCURRENT_DECODES),
        })
    }

    fn path(&self, id: &AssetId, size: u32) -> PathBuf {
        self.root.join(format!("{id}_{size}.jpg"))
    }
}

fn image_format(media: MediaType) -> ImageFormat {
    match media {
        MediaType::Jpeg => ImageFormat::Jpeg,
        MediaType::Png => ImageFormat::Png,
        MediaType::Webp => ImageFormat::WebP,
    }
}

fn media_err(e: impl std::fmt::Display) -> MediaError {
    MediaError::unreadable(e.to_string())
}

/// 解码错误：触及 Limits 的为 TooLarge。
fn decode_err(e: ImageError) -> MediaError {
    match e {
        ImageError::Limits(l) => MediaError::too_large(l.to_string()),
        other => media_err(other),
    }
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    limits
}

/// 文件头中的宽高超过上限时为 TooLarge。
fn check_size(width: u32, height: u32) -> Result<(), MediaError> {
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(MediaError::too_large(format!(
            "{width}x{height} exceeds the limit of {MAX_PIXELS} pixels / {MAX_SIDE} per side"
        )));
    }
    Ok(())
}

/// 计数信号量（只用标准库）：限制同时进行的解码。
struct Permits {
    free: Mutex<usize>,
    released: Condvar,
}

struct Permit<'a>(&'a Permits);

impl Permits {
    fn new(n: usize) -> Self {
        Self {
            free: Mutex::new(n),
            released: Condvar::new(),
        }
    }

    fn acquire(&self) -> Permit<'_> {
        let mut free = self.free.lock().expect("permits lock");
        while *free == 0 {
            free = self.released.wait(free).expect("permits lock");
        }
        *free -= 1;
        Permit(self)
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self.0.free.lock().expect("permits lock") += 1;
        self.0.released.notify_one();
    }
}

/// EXIF 方向（1–8）；没有 EXIF 或无法解析时为 1。
fn exif_orientation(path: &Path) -> u16 {
    let Ok(file) = File::open(path) else { return 1 };
    let Ok(exif) = exif::Reader::new().read_from_container(&mut BufReader::new(file)) else {
        return 1;
    };
    exif.get_field(exif::Tag::Orientation, exif::In::PRIMARY)
        .and_then(|f| f.value.get_uint(0))
        .filter(|v| (1..=8).contains(v))
        .map_or(1, |v| v as u16)
}

fn reader(
    path: &Path,
    format: Option<ImageFormat>,
) -> Result<ImageReader<BufReader<File>>, MediaError> {
    let file = BufReader::new(File::open(path).map_err(media_err)?);
    match format {
        Some(f) => Ok(ImageReader::with_format(file, f)),
        None => ImageReader::new(file)
            .with_guessed_format()
            .map_err(media_err),
    }
}

/// 把透明像素合成到中性灰底上。
fn flatten(img: DynamicImage) -> RgbImage {
    if !img.has_alpha() {
        return img.into_rgb8();
    }
    let rgba = img.into_rgba8();
    RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let p = rgba.get_pixel(x, y).0;
        let a = u16::from(p[3]);
        let mix = |c: u8, m: u8| ((u16::from(c) * a + u16::from(m) * (255 - a) + 127) / 255) as u8;
        image::Rgb([
            mix(p[0], MATTE[0]),
            mix(p[1], MATTE[1]),
            mix(p[2], MATTE[2]),
        ])
    })
}

impl Thumbnailer for ImageThumbnailer {
    fn probe(&self, src: &Path, media: MediaType) -> Result<ImageInfo, MediaError> {
        let (width, height) = reader(src, Some(image_format(media)))?
            .into_dimensions()
            .map_err(decode_err)?;
        if width == 0 || height == 0 {
            return Err(MediaError::unreadable("image has zero size"));
        }
        check_size(width, height)?;
        let (width, height) = oriented_size(width, height, exif_orientation(src));
        Ok(ImageInfo { width, height })
    }

    fn ensure(&self, id: &AssetId, src: &Path, size: u32) -> Result<PathBuf, MediaError> {
        if !THUMB_SIZES.contains(&size) {
            return Err(MediaError::unreadable(format!(
                "unsupported thumbnail size {size}"
            )));
        }
        let target = self.path(id, size);
        if target.exists() {
            return Ok(target);
        }
        let (width, height) = reader(src, None)?.into_dimensions().map_err(decode_err)?;
        check_size(width, height)?;
        let _permit = self.decodes.acquire();
        let mut decoder = reader(src, None)?;
        decoder.limits(limits());
        let mut img = decoder.decode().map_err(decode_err)?;
        if let Some(o) = Orientation::from_exif(exif_orientation(src) as u8) {
            img.apply_orientation(o);
        }
        let (w, h) = thumbnail_size(img.width(), img.height(), size);
        if (w, h) != (img.width(), img.height()) {
            img = img.thumbnail_exact(w, h);
        }
        let rgb = flatten(img);

        let temp = self.root.join(format!(".{}.tmp", temp_name("thumb")));
        let write = || -> Result<(), MediaError> {
            let mut out = BufWriter::new(File::create(&temp).map_err(media_err)?);
            JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
                .encode_image(&rgb)
                .map_err(media_err)?;
            drop(out);
            fs::rename(&temp, &target).map_err(media_err)
        };
        write().inspect_err(|_| {
            let _ = fs::remove_file(&temp);
        })?;
        Ok(target)
    }

    fn remove_all(&self, id: &AssetId) -> io::Result<()> {
        for size in THUMB_SIZES {
            match fs::remove_file(self.path(id, size)) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }
}

impl ImageThumbnailer {
    /// 在解码的并发上限内解码、按 EXIF 方向校正，再交给 `then`（在持有许可时执行，缩小在其中完成）。
    fn decode_with<T>(
        &self,
        src: &Path,
        media: MediaType,
        then: impl FnOnce(DynamicImage) -> T,
    ) -> Result<T, MediaError> {
        let format = image_format(media);
        let (width, height) = reader(src, Some(format))?
            .into_dimensions()
            .map_err(decode_err)?;
        if width == 0 || height == 0 {
            return Err(MediaError::unreadable("image has zero size"));
        }
        check_size(width, height)?;
        let _permit = self.decodes.acquire();
        let mut decoder = reader(src, Some(format))?;
        decoder.limits(limits());
        let mut img = decoder.decode().map_err(decode_err)?;
        if let Some(o) = Orientation::from_exif(exif_orientation(src) as u8) {
            img.apply_orientation(o);
        }
        Ok(then(img))
    }
}

fn to_rgba(img: DynamicImage) -> descrit_app::RgbaImage {
    let rgba = img.into_rgba8();
    descrit_app::RgbaImage {
        width: rgba.width(),
        height: rgba.height(),
        pixels: rgba.into_raw(),
    }
}

/// 标注用的解码：与缩略图共用像素上限、解码内存上限与并发上限，按 EXIF 方向校正后转为 RGBA8。
impl ImageDecoder for ImageThumbnailer {
    fn decode(&self, src: &Path, media: MediaType) -> Result<descrit_app::RgbaImage, MediaError> {
        self.decode_with(src, media, to_rgba)
    }

    /// 缩小在解码的并发上限内完成，只保留缩小后的图像（同时持有的原尺寸图像不超过并发上限）。
    fn decode_scaled(
        &self,
        src: &Path,
        media: MediaType,
        max_edge: u32,
    ) -> Result<descrit_app::RgbaImage, MediaError> {
        self.decode_with(src, media, |img| {
            let (w, h) = thumbnail_size(img.width(), img.height(), max_edge.max(1));
            if (w, h) == (img.width(), img.height()) {
                to_rgba(img)
            } else {
                to_rgba(img.thumbnail_exact(w, h))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageEncoder, Rgba, RgbaImage};

    /// 只含 Orientation 一项的 TIFF（大端），作为 JPEG 的 EXIF 数据。
    fn exif_orientation_tiff(orientation: u16) -> Vec<u8> {
        let mut t = b"MM\x00\x2a\x00\x00\x00\x08".to_vec();
        t.extend_from_slice(&1u16.to_be_bytes());
        t.extend_from_slice(&0x0112u16.to_be_bytes());
        t.extend_from_slice(&3u16.to_be_bytes());
        t.extend_from_slice(&1u32.to_be_bytes());
        t.extend_from_slice(&orientation.to_be_bytes());
        t.extend_from_slice(&[0, 0]);
        t.extend_from_slice(&0u32.to_be_bytes());
        t
    }

    fn jpeg(width: u32, height: u32, orientation: Option<u16>) -> Vec<u8> {
        let img = RgbImage::from_pixel(width, height, image::Rgb([200, 30, 30]));
        let mut out = Vec::new();
        let mut enc = JpegEncoder::new_with_quality(&mut out, 90);
        if let Some(o) = orientation {
            enc.set_exif_metadata(exif_orientation_tiff(o)).unwrap();
        }
        enc.write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgb8)
            .unwrap();
        out
    }

    #[test]
    fn probe_applies_exif_orientation() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = ImageThumbnailer::new(dir.path().join("thumbs")).unwrap();
        let rotated = dir.path().join("rotated.jpg");
        fs::write(&rotated, jpeg(64, 32, Some(6))).unwrap();
        let plain = dir.path().join("plain.jpg");
        fs::write(&plain, jpeg(64, 32, None)).unwrap();
        assert_eq!(exif_orientation(&rotated), 6);
        assert_eq!(
            thumbs.probe(&rotated, MediaType::Jpeg).unwrap(),
            ImageInfo {
                width: 32,
                height: 64
            }
        );
        assert_eq!(
            thumbs.probe(&plain, MediaType::Jpeg).unwrap(),
            ImageInfo {
                width: 64,
                height: 32
            }
        );

        let id = AssetId::from_digest(&[1; 32]);
        let path = thumbs.ensure(&id, &rotated, 256).unwrap();
        let thumb = image::open(&path).unwrap();
        assert_eq!(
            (thumb.width(), thumb.height()),
            (32, 64),
            "缩略图按方向校正，且不放大"
        );
    }

    #[test]
    fn thumbnail_downscales_and_flattens_alpha() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = ImageThumbnailer::new(dir.path().join("thumbs")).unwrap();
        let src = dir.path().join("a.png");
        RgbaImage::from_pixel(1000, 500, Rgba([255, 0, 0, 0]))
            .save(&src)
            .unwrap();
        let id = AssetId::from_digest(&[2; 32]);
        let small = image::open(thumbs.ensure(&id, &src, 256).unwrap()).unwrap();
        assert_eq!((small.width(), small.height()), (256, 128));
        let px = small.to_rgb8().get_pixel(10, 10).0;
        assert!(
            px.iter().all(|c| (120..=136).contains(c)),
            "透明区域为中性灰：{px:?}"
        );
        let large = image::open(thumbs.ensure(&id, &src, 512).unwrap()).unwrap();
        assert_eq!(large.width(), 512);
        assert!(thumbs.ensure(&id, &src, 100).is_err());
        thumbs.remove_all(&id).unwrap();
        assert!(!thumbs.path(&id, 256).exists() && !thumbs.path(&id, 512).exists());
    }

    /// 只有文件头（IHDR）的 PNG：宽高可以任意大，文件很小。
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut ihdr = width.to_be_bytes().to_vec();
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        for (kind, data) in [(&b"IHDR"[..], &ihdr[..]), (b"IDAT", &[]), (b"IEND", &[])] {
            let mut chunk = kind.to_vec();
            chunk.extend_from_slice(data);
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(&chunk);
            out.extend_from_slice(&crc32(&chunk).to_be_bytes());
        }
        out
    }

    #[test]
    fn oversized_images_are_too_large_not_unsupported() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = ImageThumbnailer::new(dir.path().join("thumbs")).unwrap();
        for (w, h) in [(20_000, 20_000), (40_000, 10), (10_001, 10_000)] {
            let src = dir.path().join(format!("{w}x{h}.png"));
            fs::write(&src, png_header(w, h)).unwrap();
            let err = thumbs.probe(&src, MediaType::Png).unwrap_err();
            assert_eq!(
                err.kind,
                descrit_app::MediaErrorKind::TooLarge,
                "{w}x{h}: {err}"
            );
            let err = thumbs
                .ensure(&AssetId::from_digest(&[9; 32]), &src, 256)
                .unwrap_err();
            assert_eq!(err.kind, descrit_app::MediaErrorKind::TooLarge, "{w}x{h}");
        }
        // 在上限之内的文件头：不是 TooLarge（数据缺失导致无法解码）
        let src = dir.path().join("ok.png");
        fs::write(&src, png_header(100, 100)).unwrap();
        assert!(thumbs.probe(&src, MediaType::Png).is_ok());
        let err = thumbs
            .ensure(&AssetId::from_digest(&[8; 32]), &src, 256)
            .unwrap_err();
        assert_eq!(err.kind, descrit_app::MediaErrorKind::Unreadable);
    }

    #[test]
    fn decodes_are_bounded() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let permits = Arc::new(Permits::new(2));
        let (active, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let threads: Vec<_> = (0..8)
            .map(|_| {
                let (permits, active, peak) = (permits.clone(), active.clone(), peak.clone());
                std::thread::spawn(move || {
                    let _p = permits.acquire();
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(now, Ordering::SeqCst);
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(peak.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn decode_scaled_only_shrinks() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = ImageThumbnailer::new(dir.path().join("thumbs")).unwrap();
        let rotated = dir.path().join("rotated.jpg");
        fs::write(&rotated, jpeg(64, 32, Some(6))).unwrap();
        let img = thumbs.decode_scaled(&rotated, MediaType::Jpeg, 16).unwrap();
        assert_eq!((img.width, img.height), (8, 16), "按方向校正之后缩小");
        assert_eq!(img.pixels.len(), 8 * 16 * 4);
        let img = thumbs
            .decode_scaled(&rotated, MediaType::Jpeg, 1000)
            .unwrap();
        assert_eq!((img.width, img.height), (32, 64), "不放大");
        let big = dir.path().join("big.png");
        fs::write(&big, png_header(20_000, 20_000)).unwrap();
        assert!(thumbs.decode_scaled(&big, MediaType::Png, 512).is_err());
    }

    #[test]
    fn decode_applies_orientation_and_limits() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = ImageThumbnailer::new(dir.path().join("thumbs")).unwrap();
        let rotated = dir.path().join("rotated.jpg");
        fs::write(&rotated, jpeg(64, 32, Some(6))).unwrap();
        let img = thumbs.decode(&rotated, MediaType::Jpeg).unwrap();
        assert_eq!((img.width, img.height), (32, 64));
        assert_eq!(img.pixels.len(), 32 * 64 * 4);
        let src = dir.path().join("a.png");
        RgbaImage::from_pixel(3, 2, Rgba([1, 2, 3, 4]))
            .save(&src)
            .unwrap();
        let img = thumbs.decode(&src, MediaType::Png).unwrap();
        assert_eq!(&img.pixels[..4], &[1, 2, 3, 4], "保留 alpha");
        let big = dir.path().join("big.png");
        fs::write(&big, png_header(20_000, 20_000)).unwrap();
        assert_eq!(
            thumbs.decode(&big, MediaType::Png).unwrap_err().kind,
            descrit_app::MediaErrorKind::TooLarge
        );
        let bad = dir.path().join("bad.png");
        fs::write(&bad, b"\x89PNG\r\n\x1a\n garbage").unwrap();
        assert_eq!(
            thumbs.decode(&bad, MediaType::Png).unwrap_err().kind,
            descrit_app::MediaErrorKind::Unreadable
        );
    }

    #[test]
    fn corrupt_image_fails() {
        let dir = tempfile::tempdir().unwrap();
        let thumbs = ImageThumbnailer::new(dir.path().join("thumbs")).unwrap();
        let src = dir.path().join("bad.png");
        fs::write(&src, b"\x89PNG\r\n\x1a\n garbage").unwrap();
        assert!(thumbs.probe(&src, MediaType::Png).is_err());
        assert!(
            thumbs
                .ensure(&AssetId::from_digest(&[3; 32]), &src, 256)
                .is_err()
        );
    }
}
