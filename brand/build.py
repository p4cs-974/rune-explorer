#!/usr/bin/env python3
"""Build every icon file from the two masters in brand/masters.

Run from anywhere: python3 brand/build.py
Needs Pillow, ffmpeg, and macOS for iconutil (the .icns step).
"""
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageDraw, ImageFilter, ImageFont

BRAND = Path(__file__).resolve().parent
MASTERS = BRAND / "masters"
DIST = BRAND / "dist"
# The website serves these from git, so Cloudflare deploys without a build step.
SITE = BRAND.parent / "site" / "public" / "explorer"

# Main icon first. The app ships both and lets the user switch.
ICONS = {"split": "Split", "line": "Line"}
MAIN = "split"

# Apple's macOS icon grid: an 824 px tile centred on a 1024 px canvas.
CANVAS, TILE = 1024, 824


def squircle_mask(size, n=5.0, supersample=4):
    """A superellipse close to Apple's continuous-corner tile."""
    big = size * supersample
    mask = Image.new("L", (big, big), 0)
    draw = ImageDraw.Draw(mask)
    r = big / 2
    for y in range(big):
        dy = abs(y + 0.5 - r) / r
        if dy >= 1:
            continue
        dx = (1 - dy**n) ** (1 / n) * r
        draw.line([(r - dx, y), (r + dx, y)], fill=255)
    return mask.resize((size, size), Image.LANCZOS)


def macos_icon(art):
    """The art on a squircle tile with Apple's drop shadow, on a transparent 1024 canvas."""
    tile = art.resize((TILE, TILE), Image.LANCZOS).convert("RGBA")
    mask = squircle_mask(TILE)
    tile.putalpha(mask)

    canvas = Image.new("RGBA", (CANVAS, CANVAS), (0, 0, 0, 0))
    offset = (CANVAS - TILE) // 2
    shadow = Image.new("RGBA", (CANVAS, CANVAS), (0, 0, 0, 0))
    shadow_alpha = Image.new("L", (CANVAS, CANVAS), 0)
    shadow_alpha.paste(mask, (offset, offset + 12))
    shadow_alpha = shadow_alpha.filter(ImageFilter.GaussianBlur(14)).point(lambda a: a * 0.45)
    shadow.putalpha(shadow_alpha)
    canvas = Image.alpha_composite(canvas, shadow)
    canvas.alpha_composite(tile, (offset, offset))
    return canvas


def write_icns(icon, out):
    sizes = [16, 32, 128, 256, 512]
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "AppIcon.iconset"
        iconset.mkdir()
        for s in sizes:
            icon.resize((s, s), Image.LANCZOS).save(iconset / f"icon_{s}x{s}.png")
            icon.resize((s * 2, s * 2), Image.LANCZOS).save(iconset / f"icon_{s}x{s}@2x.png")
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(out)], check=True)


def web_icons(art, mac, out):
    """Favicons and touch icons for p4cs.com.br/explorer."""
    # Browser tabs and README: the rounded tile, so it reads as an app icon.
    trimmed = mac.crop(mac.getbbox())
    trimmed.resize((512, 512), Image.LANCZOS).save(out / "icon-512.png")
    trimmed.resize((192, 192), Image.LANCZOS).save(out / "icon-192.png")
    trimmed.resize((32, 32), Image.LANCZOS).save(out / "favicon-32.png")
    trimmed.save(out / "favicon.ico", sizes=[(16, 16), (32, 32), (48, 48)])
    # iOS rounds the corners itself, so the touch icon stays full-bleed.
    art.resize((180, 180), Image.LANCZOS).convert("RGB").save(out / "apple-touch-icon.png")


def social_preview(mac, out):
    """GitHub's 1280x640 social preview, set in the Anomaly manner: black, white, tight Helvetica."""
    w, h = 1280, 640
    img = Image.new("RGB", (w, h), (0, 0, 0))
    size = 240
    icon = mac.crop(mac.getbbox()).resize((size, size), Image.LANCZOS)
    img.paste(icon, ((w - size) // 2, 78), icon)
    draw = ImageDraw.Draw(img)
    neue = "/System/Library/Fonts/HelveticaNeue.ttc"
    title = ImageFont.truetype(neue, 100, index=10)
    label = ImageFont.truetype(str(SITE / "OpenMono-Regular.woff2"), 28)
    gray = (170, 170, 170)

    def centered(text, baseline, font, tracking, fill):
        gap = tracking * font.size
        width = sum(font.getlength(ch) for ch in text) + gap * (len(text) - 1)
        x = (w - width) / 2
        for ch in text:
            draw.text((x, baseline), ch, font=font, fill=fill, anchor="ls")
            x += font.getlength(ch) + gap

    centered("Rune Explorer", 438, title, -0.045, "white")
    draw.text((w // 2, 504), "A file manager for macOS.", font=label, fill=gray, anchor="ms")
    img.save(out)


def laugh_video(out):
    """The main icon growing fangs and back, framed so that it lies exactly over icon-512.png:
    the tile is 585 px wide in the video and 474 of the icon's 512."""
    subprocess.run(["ffmpeg", "-y", "-loglevel", "error", "-i", str(MASTERS / "split-laugh.mp4"),
                    "-vf", "format=yuv444p,crop=632:632:324:44", "-an", "-c:v", "libx264", "-preset", "veryslow",
                    "-crf", "20", "-pix_fmt", "yuv420p", "-movflags", "+faststart", str(out)], check=True)


def main():
    if DIST.exists():
        shutil.rmtree(DIST)
    (DIST / "macos").mkdir(parents=True)
    for key, name in ICONS.items():
        art = Image.open(MASTERS / f"{key}.png").convert("RGB")
        mac = macos_icon(art)
        mac.save(DIST / "macos" / f"AppIcon-{name}.png")
        write_icns(mac, DIST / "macos" / f"AppIcon-{name}.icns")
        if key == MAIN:
            web_icons(art, mac, SITE)
            social_preview(mac, SITE / "social-preview.png")
            laugh_video(SITE / "icon-laugh.mp4")
    for f in sorted([*DIST.rglob("*"), *SITE.glob("*.png"), SITE / "favicon.ico", SITE / "icon-laugh.mp4"]):
        if f.is_file():
            print(f.relative_to(BRAND.parent), f.stat().st_size)


if __name__ == "__main__":
    main()
