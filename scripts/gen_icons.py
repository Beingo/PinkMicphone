#!/usr/bin/env python3
"""生成 KeyBridge 的按键（keycap）图标。

产物（src-tauri/icons/）：
  32x32.png / 128x128.png / 128x128@2x.png / icon.png / icon.ico
  tray-normal.png / tray-pressed.png（32x32，托盘用）

设计：深色圆角底座 + 立体键帽（顶面略窄、下方有裙边/厚度），
未按下为冷灰键帽，按下为青色发光键帽。
"""
from __future__ import annotations

from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter

ROOT = Path(__file__).resolve().parent.parent
OUT = ROOT / "src-tauri" / "icons"
S = 1024


def vertical_gradient(size: tuple[int, int], stops) -> Image.Image:
    w, h = size
    img = Image.new("RGBA", (1, h))
    px = img.load()
    stops = sorted(stops, key=lambda s: s[0])
    for y in range(h):
        t = y / max(1, h - 1)
        left, right = stops[0], stops[-1]
        for i in range(len(stops) - 1):
            if stops[i][0] <= t <= stops[i + 1][0]:
                left, right = stops[i], stops[i + 1]
                break
        span = max(1e-6, right[0] - left[0])
        k = min(1.0, max(0.0, (t - left[0]) / span))
        px[0, y] = tuple(int(round(left[1][j] + (right[1][j] - left[1][j]) * k)) for j in range(4))
    return img.resize((w, h), Image.BILINEAR)


def rounded_mask(size: tuple[int, int], radius: int) -> Image.Image:
    mask = Image.new("L", size, 0)
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, size[0] - 1, size[1] - 1), radius=radius, fill=255)
    return mask


def gradient_rounded(size: tuple[int, int], radius: int, stops) -> Image.Image:
    grad = vertical_gradient(size, stops)
    grad.putalpha(rounded_mask(size, radius))
    return grad


def soft_shadow(base: Image.Image, box, radius: int, blur: int, alpha: int, dy: int = 0) -> None:
    layer = Image.new("RGBA", base.size, (0, 0, 0, 0))
    x0, y0, x1, y1 = box
    ImageDraw.Draw(layer).rounded_rectangle(
        (x0, y0 + dy, x1, y1 + dy), radius=radius, fill=(2, 6, 23, alpha)
    )
    base.alpha_composite(layer.filter(ImageFilter.GaussianBlur(blur)))


def make_keycap(pressed: bool) -> Image.Image:
    img = Image.new("RGBA", (S, S), (0, 0, 0, 0))

    # 底座投影 + 底座
    soft_shadow(img, (64, 86, 960, 992), 200, 44, 130, dy=16)
    plate = gradient_rounded((S - 128, S - 128), 196, [(0.0, (30, 41, 59, 255)), (1.0, (7, 12, 24, 255))])
    img.alpha_composite(plate, (64, 64))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((64, 64, S - 65, S - 65), radius=196, outline=(51, 65, 85, 255), width=6)
    if pressed:
        d.rounded_rectangle((70, 70, S - 71, S - 71), radius=192, outline=(34, 211, 238, 90), width=6)

    # 键帽投影
    soft_shadow(img, (172, 150, 852, 812), 150, 36, 160, dy=22)

    # 裙边（比顶面宽，形成立体感）
    skirt = gradient_rounded(
        (S - 300, 200),
        104,
        [(0.0, (120, 136, 158, 255)), (1.0, (45, 58, 78, 255))],
    )
    img.alpha_composite(skirt, (150, 700))

    # 键帽顶面（比裙边窄）
    if pressed:
        stops = [(0.0, (207, 250, 254, 255)), (0.42, (34, 211, 238, 255)), (1.0, (3, 105, 161, 255))]
    else:
        stops = [(0.0, (248, 250, 252, 255)), (0.5, (226, 232, 240, 255)), (1.0, (165, 180, 200, 255))]
    top = gradient_rounded((S - 356, 640), 112, stops)
    img.alpha_composite(top, (178, 128))

    # 顶面高光
    hl = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    ImageDraw.Draw(hl).rounded_rectangle((230, 158, S - 230, 360), radius=86, fill=(255, 255, 255, 80))
    img.alpha_composite(hl.filter(ImageFilter.GaussianBlur(26)))

    # 顶面符号：左上角 “K” 键帽字符（真实键帽的字符位置）
    from PIL import ImageFont

    font = ImageFont.truetype("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf", 300)
    txt = Image.new("RGBA", (S, S), (0, 0, 0, 0))
    dt = ImageDraw.Draw(txt)
    glyph = (255, 255, 255, 235) if pressed else (71, 85, 105, 255)
    dt.text((268, 170), "K", font=font, fill=glyph)
    if not pressed:
        # 轻微内阴影，让字符像刻在键帽上
        shade = Image.new("RGBA", (S, S), (0, 0, 0, 0))
        ImageDraw.Draw(shade).text((272, 176), "K", font=font, fill=(15, 23, 42, 40))
        img.alpha_composite(shade.filter(ImageFilter.GaussianBlur(2)))
    img.alpha_composite(txt.filter(ImageFilter.GaussianBlur(1.2)))

    if pressed:
        glow = Image.new("RGBA", (S, S), (0, 0, 0, 0))
        ImageDraw.Draw(glow).rounded_rectangle(
            (96, 96, S - 97, S - 97), radius=186, outline=(34, 211, 238, 210), width=20
        )
        img.alpha_composite(glow.filter(ImageFilter.GaussianBlur(26)))

    return img


def rounded_tray(pressed: bool) -> Image.Image:
    """小尺寸托盘图标：在 128px 上绘制后 LANCZOS 缩小到 32px。"""
    size = 128
    img = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    # 深色底板（浅色任务栏上也有对比度）
    d.rounded_rectangle((1, 1, size - 2, size - 2), radius=26, fill=(13, 20, 34, 255))
    d.rounded_rectangle((1, 1, size - 2, size - 2), radius=26, outline=(71, 85, 105, 255), width=3)
    if pressed:
        edge = (3, 105, 161, 255)
        top = (34, 211, 238, 255)
    else:
        edge = (100, 116, 139, 255)
        top = (226, 232, 240, 255)
    # 裙边（比顶面宽）
    d.rounded_rectangle((15, 80, size - 15, 110), radius=11, fill=edge)
    # 顶面
    d.rounded_rectangle((20, 20, size - 20, 90), radius=13, fill=top)
    if pressed:
        # 按下：中心亮点 + 边缘光
        d.rounded_rectangle((20, 20, size - 20, 90), radius=13, outline=(255, 255, 255, 160), width=3)
        d.ellipse((size // 2 - 12, 44, size // 2 + 12, 68), fill=(255, 255, 255, 240))
    else:
        d.rounded_rectangle((30, 26, size - 30, 56), radius=9, fill=(255, 255, 255, 120))
    return img.resize((32, 32), Image.LANCZOS)


def preview_sheet(files: list[Path]) -> Image.Image:
    cell = 160
    sheet = Image.new("RGBA", (cell * len(files), cell), (24, 26, 32, 255))
    for i, f in enumerate(files):
        im = Image.open(f).convert("RGBA")
        for size, dx in ((16, 8), (32, 40), (48, 90)):
            thumb = im.resize((size, size), Image.LANCZOS)
            sheet.alpha_composite(thumb, (i * cell + dx, 60 + (48 - size) // 2))
    return sheet


def main() -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    normal = make_keycap(False)
    pressed = make_keycap(True)

    normal.resize((32, 32), Image.LANCZOS).save(OUT / "32x32.png")
    normal.resize((128, 128), Image.LANCZOS).save(OUT / "128x128.png")
    normal.resize((256, 256), Image.LANCZOS).save(OUT / "128x128@2x.png")
    normal.resize((512, 512), Image.LANCZOS).save(OUT / "icon.png")
    normal.save(
        OUT / "icon.ico",
        sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)],
    )
    rounded_tray(False).save(OUT / "tray-normal.png")
    rounded_tray(True).save(OUT / "tray-pressed.png")
    pressed.resize((256, 256), Image.LANCZOS).save(OUT / "icon-pressed.png")
    sheet = preview_sheet([OUT / "tray-normal.png", OUT / "tray-pressed.png", OUT / "32x32.png"])
    sheet.save(OUT / "preview-sizes.png")
    print("icons written to", OUT)


if __name__ == "__main__":
    main()
