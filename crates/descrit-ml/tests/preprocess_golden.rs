//! 预处理的黄金测试：与 Python 参考实现（Pillow，fixtures/preprocess/gen_preprocess.py）逐值比对。
//!
//! 图片用 descrit-store 的 `ImageThumbnailer`（服务中真正使用的 `ImageDecoder`，含 EXIF 方向校正）解码，
//! Python 一侧用 `ImageOps.exif_transpose`。验收标准是每个值的误差 ≤ 1.0；本实现按 Pillow 的定点算法缩放，
//! 所以这里进一步要求逐值相同。JPEG 用例的内容选成各解码器都能精确还原的（见 gen_preprocess.py），
//! 否则 Pillow 的 libjpeg-turbo 与 zune-jpeg 本身的解码差异（实测普通内容可达 2–3）会混进比较。

use std::fs;
use std::path::{Path, PathBuf};

use descrit_app::ImageDecoder;
use descrit_domain::MediaType;
use descrit_ml::preprocess;
use descrit_store::ImageThumbnailer;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/preprocess")
}

/// (图片, 媒体类型, EXIF 校正后的宽高, input_size)
const CASES: [(&str, MediaType, (u32, u32), u32); 6] = [
    ("alpha.png", MediaType::Png, (96, 60), 64),
    ("alpha.png", MediaType::Png, (96, 60), 37),
    ("wide.png", MediaType::Png, (150, 41), 64),
    ("exif6.jpg", MediaType::Jpeg, (88, 48), 64),
    ("exact.png", MediaType::Png, (64, 64), 64),
    ("small.png", MediaType::Png, (20, 13), 64),
];

#[test]
fn preprocessing_matches_the_python_reference() {
    let tmp = tempfile::tempdir().unwrap();
    let decoder = ImageThumbnailer::new(tmp.path().join("thumbs")).unwrap();
    for (name, media, (w, h), size) in CASES {
        let image = decoder.decode(&fixtures().join(name), media).unwrap();
        assert_eq!(
            (image.width, image.height),
            (w, h),
            "{name}: EXIF 校正后的宽高"
        );
        let out = preprocess(&image, size);
        let n = size as usize;
        assert_eq!(out.shape, vec![1, n, n, 3], "{name}");
        let expected = fs::read(fixtures().join(format!("{name}.{size}.bgr"))).unwrap();
        assert_eq!(expected.len(), n * n * 3, "{name}: fixture size");
        assert_eq!(out.data.len(), expected.len(), "{name}");

        let mut max_err = 0f32;
        let mut differing = 0usize;
        for (i, (got, want)) in out.data.iter().zip(&expected).enumerate() {
            let err = (got - f32::from(*want)).abs();
            if err > 0.0 {
                differing += 1;
            }
            assert!(
                err <= 1.0,
                "{name} → {size}: value {i} (y {}, x {}, channel {} of BGR) is {got}, expected {want}",
                i / (n * 3),
                i / 3 % n,
                i % 3
            );
            max_err = max_err.max(err);
        }
        println!(
            "{name} → {size}: max error {max_err}, {differing} of {} values differ",
            expected.len()
        );
        assert_eq!(differing, 0, "{name} → {size}: 应与 Pillow 逐值相同");
    }
}
