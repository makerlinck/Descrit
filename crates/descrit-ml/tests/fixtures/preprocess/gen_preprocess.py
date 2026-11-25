"""WD14 预处理的 Python 参考实现，生成 tests/preprocess_golden.rs 使用的输入图片与期望张量。

预处理照搬 SmilingWolf 的 wd-tagger Space（app.py 的 `Predictor.prepare_image`），图片按 Space 的方式读取：
EXIF 方向校正（`ImageOps.exif_transpose`）后转为 RGBA。

运行（在仓库根目录）：

    uv run --with pillow --with numpy python -I crates/descrit-ml/tests/fixtures/preprocess/gen_preprocess.py \
        crates/descrit-ml/tests/fixtures/preprocess

输出：
- 输入图片：alpha.png、wide.png、exif6.jpg、exact.png、small.png（固定随机种子，可重复生成）；
- 期望张量 `<图片>.<边长>.bgr`：`[边长, 边长, 3]` 的 BGR u8 原始字节（预处理结果都是 0–255 的整数，
  按 u8 保存，测试中转成 float32 比较）；
- versions.txt：生成时的 Pillow 与 numpy 版本。
"""

import sys
from pathlib import Path

import numpy as np
import PIL
from PIL import Image, ImageDraw, ImageOps


def prepare_image(image: Image.Image, target_size: int) -> np.ndarray:
    """SmilingWolf/wd-tagger app.py: Predictor.prepare_image（原样）。"""
    canvas = Image.new("RGBA", image.size, (255, 255, 255))
    canvas.alpha_composite(image)
    image = canvas.convert("RGB")

    # Pad image to square
    image_shape = image.size
    max_dim = max(image_shape)
    pad_left = (max_dim - image_shape[0]) // 2
    pad_top = (max_dim - image_shape[1]) // 2

    padded_image = Image.new("RGB", (max_dim, max_dim), (255, 255, 255))
    padded_image.paste(image, (pad_left, pad_top))

    # Resize
    if max_dim != target_size:
        padded_image = padded_image.resize(
            (target_size, target_size),
            Image.BICUBIC,
        )

    # Convert to numpy array
    image_array = np.asarray(padded_image, dtype=np.float32)

    # Convert PIL-native RGB to BGR
    image_array = image_array[:, :, ::-1]

    return np.expand_dims(image_array, axis=0)


def load(path: Path) -> Image.Image:
    with Image.open(path) as im:
        im = ImageOps.exif_transpose(im)
        return im.convert("RGBA")


def alpha_png(rng: np.random.Generator) -> Image.Image:
    """96×60，彩色渐变 + 径向透明度 + 硬边的不透明黑块与完全透明的洞。"""
    w, h = 96, 60
    y, x = np.mgrid[0:h, 0:w]
    rgba = np.zeros((h, w, 4), dtype=np.uint8)
    rgba[..., 0] = (x * 255 // (w - 1)).astype(np.uint8)
    rgba[..., 1] = (y * 255 // (h - 1)).astype(np.uint8)
    rgba[..., 2] = rng.integers(0, 256, (h, w), dtype=np.uint8)
    r = np.hypot(x - w / 2, y - h / 2)
    rgba[..., 3] = np.clip(255 - r * 6, 0, 255).astype(np.uint8)
    rgba[5:20, 60:90] = [0, 0, 0, 255]
    rgba[40:55, 10:30, 3] = 0
    rgba[30:45, 70:85] = [250, 20, 120, 128]
    return Image.fromarray(rgba, "RGBA")


def wide_png(rng: np.random.Generator) -> Image.Image:
    """150×41 不透明，黑白竖条、细线与噪声：锐利的边缘考验重采样的过冲截断。"""
    w, h = 150, 41
    rgb = np.full((h, w, 3), 255, dtype=np.uint8)
    for i in range(0, w, 7):
        rgb[:, i : i + 3] = 0
    rgb[18:23, :] = [200, 30, 30]
    rgb[:, 100:] = rng.integers(0, 256, (h, w - 100, 3), dtype=np.uint8)
    im = Image.fromarray(rgb, "RGB")
    d = ImageDraw.Draw(im)
    d.ellipse((20, 5, 50, 35), outline=(0, 0, 0), width=2)
    return im


def exif6_jpg() -> tuple[Image.Image, bytes]:
    """存储为 48×88，EXIF 方向 6（顺时针旋转 90°），显示为 88×48。

    不同的 JPEG 解码器（Pillow 的 libjpeg-turbo 与 Rust 的 zune-jpeg）的 IDCT 与 YCbCr→RGB 舍入不同，
    普通内容解码后可以相差 2–3，这与预处理无关。所以这里用灰度、quality 100（量化步长为 1）、
    每个 8×8 块内为常数的图：各解码器都能还原出原值。块的灰度互不对称，方向错了比对必然失败；
    块之间的锐利边缘同时考验缩放。
    """
    w, h = 48, 88
    levels = np.array(
        [[(bx * 37 + by * 23 + bx * by * 11) % 256 for bx in range(w // 8)] for by in range(h // 8)],
        dtype=np.uint8,
    )
    levels[0, 0] = 0
    levels[-1, -1] = 255
    gray = np.kron(levels, np.ones((8, 8), dtype=np.uint8))
    im = Image.fromarray(gray, "L")
    exif = Image.Exif()
    exif[0x0112] = 6
    return im, exif.tobytes()


def exact_png(rng: np.random.Generator) -> Image.Image:
    """64×64 随机颜色与透明度：边长等于 input_size，不缩放，逐像素检验 alpha 合成。"""
    rgba = rng.integers(0, 256, (64, 64, 4), dtype=np.uint8)
    rgba[:8, :, 3] = 0
    rgba[8:16, :, 3] = 255
    return Image.fromarray(rgba, "RGBA")


def small_png(rng: np.random.Generator) -> Image.Image:
    """20×13：放大到 64。"""
    rgba = rng.integers(0, 256, (13, 20, 4), dtype=np.uint8)
    rgba[..., 3] = np.where(rgba[..., 3] > 64, 255, rgba[..., 3])
    return Image.fromarray(rgba, "RGBA")


CASES = {
    "alpha.png": [64, 37],
    "wide.png": [64],
    "exif6.jpg": [64],
    "exact.png": [64],
    "small.png": [64],
}


def main() -> None:
    out = Path(sys.argv[1])
    out.mkdir(parents=True, exist_ok=True)
    rng = np.random.default_rng(20261125)

    alpha_png(rng).save(out / "alpha.png")
    wide_png(rng).save(out / "wide.png")
    im, exif = exif6_jpg()
    im.save(out / "exif6.jpg", "JPEG", quality=100, exif=exif)
    exact_png(rng).save(out / "exact.png")
    small_png(rng).save(out / "small.png")

    for name, sizes in CASES.items():
        image = load(out / name)
        for size in sizes:
            tensor = prepare_image(image, size)
            assert tensor.shape == (1, size, size, 3), tensor.shape
            assert np.all(tensor == np.round(tensor)), "Pillow 的结果应为整数"
            (out / f"{name}.{size}.bgr").write_bytes(tensor.astype(np.uint8).tobytes())
            print(f"{name} {image.size} -> {size}")

    (out / "versions.txt").write_text(
        f"Pillow {PIL.__version__}\nnumpy {np.__version__}\n", encoding="utf-8"
    )


if __name__ == "__main__":
    main()
