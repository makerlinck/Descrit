"""生成 tests/real_model.rs 使用的 circle.png：512×384 的白底上一个实心黑圆（不抗锯齿）。

运行（在仓库根目录）：

    uv run --with pillow python -I crates/descrit-ml/tests/fixtures/real_model/gen_circle.py \
        crates/descrit-ml/tests/fixtures/real_model/circle.png
"""

import sys

from PIL import Image, ImageDraw

image = Image.new("RGB", (512, 384), (255, 255, 255))
ImageDraw.Draw(image).ellipse((136, 72, 376, 312), fill=(0, 0, 0))
image.save(sys.argv[1], optimize=True)
