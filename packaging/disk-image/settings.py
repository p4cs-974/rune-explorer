"""dmgbuild settings for the download: the window people see when they open the disk image.

The background carries the first-launch steps, because macOS blocks an app that isn't notarized
and its message doesn't say how to allow it.
"""
from pathlib import Path

here = Path(defines["here"])  # noqa: F821 (dmgbuild provides `defines`)
app = Path(defines["app"])  # noqa: F821

format = "ULMO"
files = [str(app)]
symlinks = {"Applications": "/Applications"}

background = str(here / "background.tiff")
window_rect = ((200, 200), (660, 550))  # includes the title bar, about 30 points
icon_size = 112
text_size = 13
icon_locations = {app.name: (180, 170), "Applications": (480, 170)}
