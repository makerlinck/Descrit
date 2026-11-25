//! WD14 预处理，与 SmilingWolf 的推理代码（wd-tagger Space 的 `prepare_image`，Pillow + numpy）逐值一致：
//!
//! 1. 按 alpha 合成到白底（Pillow `Image.alpha_composite` 的整数算法）；
//! 2. 以长边为边长补成正方形，白色填充，原图居中（偏移向下取整）；
//! 3. 边长不等于 `input_size` 时用双三次插值缩放（Pillow `Image.resize(.., BICUBIC)` 的定点算法，见下）；
//! 4. 转为 BGR、float32、取值 0–255，不做归一化；形状 `[1, size, size, 3]`。
//!
//! **为什么不用 `image` 的 CatmullRom**（plan §3.5.6 原定的做法）：核函数相同（a = −0.5 的三次卷积，缩小时
//! 按比例放宽支撑），但 Pillow 先水平、后垂直，两遍之间把中间结果舍入并截断到 u8，系数是 22 位定点数；`image`
//! 先垂直、后水平，中间结果为 f32、不截断。锐利的边缘处两者的过冲截断不同：在黄金测试的图片上，CatmullRom
//! 与 Pillow 的最大误差为 2（缩小 96→64）、6（96→37）、8（黑白细条纹 150→64）、20（放大 20→64），达不到
//! 验收要求的 ≤ 1.0。这里按 Pillow 的 `Resample.c`（`precompute_coeffs`、`normalize_coeffs_8bpc`、
//! `ImagingResampleHorizontal_8bpc` / `Vertical_8bpc`）原样实现，结果与 Python 参考实现逐值相同。

use descrit_app::{PreparedInput, RgbaImage};

/// 白底与补边的颜色。
const WHITE: u8 = 255;

/// WD14 预处理（只用 CPU）。`image` 必须满足 `RgbaImage` 的约定（`pixels.len() == width * height * 4`，
/// 宽高不为 0），`input_size` 不为 0；否则 panic（会话的 `prepare` 先做校验并返回错误）。
pub fn preprocess(image: &RgbaImage, input_size: u32) -> PreparedInput {
    let (w, h) = (image.width as usize, image.height as usize);
    assert!(
        w > 0 && h > 0 && image.pixels.len() == w * h * 4,
        "RgbaImage buffer does not match {}x{}",
        image.width,
        image.height
    );
    assert!(input_size > 0, "input_size must be positive");
    let size = input_size as usize;
    let side = w.max(h);
    let (pad_left, pad_top) = ((side - w) / 2, (side - h) / 2);
    let padded = Padded {
        image,
        side,
        pad_left,
        pad_top,
    };

    let rgb = if side == size {
        let mut out = vec![WHITE; size * size * 3];
        for y in 0..h {
            padded.composite_row(y, &mut out[(pad_top + y) * size * 3..][..size * 3]);
        }
        out
    } else {
        resize_bicubic(&padded, size)
    };

    // RGB → BGR，float32
    let mut data = Vec::with_capacity(size * size * 3);
    for &[r, g, b] in rgb.as_chunks::<3>().0 {
        data.extend_from_slice(&[f32::from(b), f32::from(g), f32::from(r)]);
    }
    PreparedInput {
        shape: vec![1, size, size, 3],
        data,
    }
}

/// 合成到白底并补成正方形之后的图像（不实际分配整张正方形图，按行生成）。
struct Padded<'a> {
    image: &'a RgbaImage,
    side: usize,
    pad_left: usize,
    pad_top: usize,
}

impl Padded<'_> {
    /// 把原图第 `y` 行合成到白底，写进正方形图对应行 `row`（长度 `side * 3`，调用方已填白）。
    fn composite_row(&self, y: usize, row: &mut [u8]) {
        let w = self.image.width as usize;
        let src = &self.image.pixels[y * w * 4..][..w * 4];
        let dst = &mut row[self.pad_left * 3..][..w * 3];
        for (&[r, g, b, a], d) in src
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<3>().0)
        {
            *d = alpha_over_white(r, g, b, a);
        }
    }

    /// 正方形图的第 `y` 行（RGB）写进 `row`；返回该行是否全白（补边的行）。
    fn row(&self, y: usize, row: &mut [u8]) -> bool {
        row.fill(WHITE);
        let h = self.image.height as usize;
        if y < self.pad_top || y >= self.pad_top + h {
            return true;
        }
        self.composite_row(y - self.pad_top, row);
        false
    }
}

/// Pillow `ImagingAlphaComposite`（AlphaComposite.c）在目标为不透明白色时的结果。
#[inline]
fn alpha_over_white(r: u8, g: u8, b: u8, a: u8) -> [u8; 3] {
    if a == 0 {
        return [WHITE; 3];
    }
    const PRECISION_BITS: u32 = 7;
    let a = u32::from(a);
    let dst_a = 255u32;
    let blend = dst_a * (255 - a);
    let outa255 = a * 255 + blend;
    let coef1 = a * 255 * 255 * (1 << PRECISION_BITS) / outa255;
    let coef2 = 255 * (1 << PRECISION_BITS) - coef1;
    let mix = |c: u8| {
        let tmp = u32::from(c) * coef1 + u32::from(WHITE) * coef2 + (0x80 << PRECISION_BITS);
        (((tmp >> 8) + tmp) >> 8 >> PRECISION_BITS) as u8
    };
    [mix(r), mix(g), mix(b)]
}

/// Pillow 8 位图像的定点精度（Resample.c 的 `PRECISION_BITS`）。
const PRECISION_BITS: u32 = 32 - 8 - 2;

/// Pillow 的 BICUBIC 核（a = −0.5），支撑为 2。
fn bicubic(x: f64) -> f64 {
    const A: f64 = -0.5;
    let x = x.abs();
    if x < 1.0 {
        ((A + 2.0) * x - (A + 3.0)) * x * x + 1.0
    } else if x < 2.0 {
        (((x - 5.0) * x + 8.0) * x - 4.0) * A
    } else {
        0.0
    }
}

/// 一个方向上的卷积系数（Resample.c 的 `precompute_coeffs` + `normalize_coeffs_8bpc`）。
struct Coeffs {
    /// 每个输出位置的系数个数上限
    ksize: usize,
    /// 每个输出位置：(第一个输入下标, 系数个数)
    bounds: Vec<(usize, usize)>,
    /// `out_size * ksize` 个定点系数
    k: Vec<i32>,
}

impl Coeffs {
    fn new(in_size: usize, out_size: usize) -> Self {
        let scale = in_size as f64 / out_size as f64;
        let filterscale = scale.max(1.0);
        let support = 2.0 * filterscale;
        let ksize = support.ceil() as usize * 2 + 1;
        let mut bounds = Vec::with_capacity(out_size);
        let mut k = vec![0i32; out_size * ksize];
        let mut pre = vec![0f64; ksize];
        for xx in 0..out_size {
            let center = (xx as f64 + 0.5) * scale;
            let ss = 1.0 / filterscale;
            // C 的 (int) 向零取整；负数在下面截断为 0
            let xmin = ((center - support + 0.5) as i64).max(0) as usize;
            let xmax = ((center + support + 0.5) as i64).min(in_size as i64) as usize - xmin;
            let mut ww = 0.0;
            for (x, p) in pre.iter_mut().enumerate().take(xmax) {
                let w = bicubic((x as f64 + xmin as f64 - center + 0.5) * ss);
                *p = w;
                ww += w;
            }
            let row = &mut k[xx * ksize..][..ksize];
            for (x, slot) in row.iter_mut().enumerate().take(xmax) {
                let v = if ww != 0.0 { pre[x] / ww } else { pre[x] };
                let scaled = v * f64::from(1u32 << PRECISION_BITS);
                *slot = if v < 0.0 {
                    (scaled - 0.5) as i32
                } else {
                    (scaled + 0.5) as i32
                };
            }
            bounds.push((xmin, xmax));
        }
        Self { ksize, bounds, k }
    }

    #[inline]
    fn taps(&self, out: usize) -> (usize, &[i32]) {
        let (min, n) = self.bounds[out];
        (min, &self.k[out * self.ksize..][..n])
    }
}

/// 定点累加结果 → u8（Resample.c 的 `clip8`：算术右移后截断到 0–255）。
#[inline]
fn clip8(v: i32) -> u8 {
    (v >> PRECISION_BITS).clamp(0, 255) as u8
}

/// 舍入用的初值（0.5）。
const HALF: i32 = 1 << (PRECISION_BITS - 1);

/// Pillow `ImagingResample`（BICUBIC，8 位）：先水平、后垂直，中间结果为 u8。
fn resize_bicubic(src: &Padded<'_>, size: usize) -> Vec<u8> {
    let side = src.side;
    let horiz = Coeffs::new(side, size);
    let vert = Coeffs::new(side, size);
    // 垂直方向实际用到的输入行
    let first = vert.bounds[0].0;
    let last = vert.bounds[size - 1].0 + vert.bounds[size - 1].1;

    // 水平：每一行 side → size。补边的行全白，结果相同，只算一次
    let mut temp = vec![0u8; (last - first) * size * 3];
    let mut row = vec![0u8; side * 3];
    let mut white_row: Option<Vec<u8>> = None;
    for y in first..last {
        let out = &mut temp[(y - first) * size * 3..][..size * 3];
        let blank = src.row(y, &mut row);
        if blank && let Some(white) = &white_row {
            out.copy_from_slice(white);
            continue;
        }
        resample_row(&row, &horiz, out);
        if blank {
            white_row = Some(out.to_vec());
        }
    }

    // 垂直：每一列 (last - first) → size。按行累加（整数加法与 Pillow 逐列累加的结果相同，但访存连续）
    let mut out = vec![0u8; size * size * 3];
    let stride = size * 3;
    let mut acc = vec![0i32; stride];
    for yy in 0..size {
        let (ymin, k) = vert.taps(yy);
        let ymin = ymin - first;
        acc.fill(HALF);
        for (y, &kv) in k.iter().enumerate() {
            let src = &temp[(ymin + y) * stride..][..stride];
            for (a, &s) in acc.iter_mut().zip(src) {
                *a += i32::from(s) * kv;
            }
        }
        for (d, &a) in out[yy * stride..][..stride].iter_mut().zip(&acc) {
            *d = clip8(a);
        }
    }
    out
}

/// 一行 RGB 的水平重采样。
fn resample_row(row: &[u8], c: &Coeffs, out: &mut [u8]) {
    let row = row.as_chunks::<3>().0;
    for (xx, px) in out.as_chunks_mut::<3>().0.iter_mut().enumerate() {
        let (xmin, k) = c.taps(xx);
        let (mut r, mut g, mut b) = (HALF, HALF, HALF);
        for (&[pr, pg, pb], &kv) in row[xmin..].iter().zip(k) {
            r += i32::from(pr) * kv;
            g += i32::from(pg) * kv;
            b += i32::from(pb) * kv;
        }
        *px = [clip8(r), clip8(g), clip8(b)];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid(w: u32, h: u32, rgba: [u8; 4]) -> RgbaImage {
        RgbaImage {
            width: w,
            height: h,
            pixels: rgba.repeat((w * h) as usize),
        }
    }

    #[test]
    fn composite_matches_pillow_endpoints() {
        assert_eq!(alpha_over_white(10, 20, 30, 0), [255; 3]);
        assert_eq!(alpha_over_white(10, 20, 30, 255), [10, 20, 30]);
        assert_eq!(alpha_over_white(0, 0, 0, 255), [0; 3]);
        // 半透明黑：(0·128 + 255·127) / 255 = 127
        assert_eq!(alpha_over_white(0, 0, 0, 128), [127; 3]);
        // 不透明时与原值相同，所有取值都成立
        for c in 0..=255u8 {
            assert_eq!(alpha_over_white(c, c, c, 255), [c; 3]);
        }
    }

    #[test]
    fn shape_layout_and_bgr() {
        let img = solid(4, 2, [10, 20, 30, 255]);
        let out = preprocess(&img, 4);
        assert_eq!(out.shape, vec![1, 4, 4, 3]);
        assert_eq!(out.data.len(), 48);
        // 第 0 行是补边（白），第 1、2 行是原图（BGR），第 3 行是补边
        assert_eq!(&out.data[..3], &[255.0, 255.0, 255.0]);
        assert_eq!(&out.data[12..15], &[30.0, 20.0, 10.0]);
        assert_eq!(&out.data[45..], &[255.0, 255.0, 255.0]);
    }

    #[test]
    fn constant_images_stay_constant_after_resizing() {
        for (w, h, size) in [(300, 200, 64), (17, 40, 64), (64, 64, 448), (1, 1, 7)] {
            let out = preprocess(&solid(w, h, [255, 255, 255, 255]), size);
            assert!(out.data.iter().all(|v| *v == 255.0), "{w}x{h} → {size}");
            let out = preprocess(&solid(w, w, [0, 128, 255, 255]), size);
            for px in out.data.as_chunks::<3>().0 {
                assert_eq!(px, &[255.0, 128.0, 0.0], "{w}x{w} → {size}");
            }
        }
    }

    #[test]
    #[should_panic(expected = "does not match")]
    fn rejects_inconsistent_buffers() {
        preprocess(
            &RgbaImage {
                width: 2,
                height: 2,
                pixels: vec![0; 15],
            },
            4,
        );
    }
}
