# Brand

Rune Explorer has two app icons, both painted in Anomaly's brush style.

| Icon | Master | Use |
| --- | --- | --- |
| **Split** (main) | `masters/split.png` | Default app icon, and the logo everywhere else: README, GitHub, T3, the website |
| **Line** (alternate) | `masters/line.png` | An app icon users can switch to |

Both masters are 1024 px full-bleed squares, generated with Gemini (`gemini-nano-banana-3`). Everything else is built from them:

```sh
python3 brand/build.py   # needs Pillow and ffmpeg; macOS for iconutil
```

| File | What it is |
| --- | --- |
| `dist/macos/AppIcon-Split.icns`, `AppIcon-Line.icns` | App icons on Apple's macOS grid: an 824 px squircle tile with a drop shadow on a 1024 px canvas, 16 to 1024 px |
| `dist/macos/AppIcon-*.png` | The same icons as 1024 px PNGs, used to switch icons at runtime |
| `../site/public/explorer/` icons, favicons and `social-preview.png` | The website's icons, and the 1280×640 preview it and GitHub use for links |
| `../site/public/explorer/icon-laugh.mp4` | The main icon growing fangs and back, from `masters/split-laugh.mp4` (made with Gemini Omni). It lies exactly over `icon-512.png` |

To change an icon, replace its master, rerun the build and commit the output. Never edit the built files by hand.

## Switching icons in the app

The app bundles both `AppIcon-*.png` files and stores the user's choice. Applying it takes two calls:

1. `NSApp.applicationIconImage = image` changes the Dock icon while the app runs.
2. `NSWorkspace.shared.setIcon(image, forFile: Bundle.main.bundlePath)` changes the icon Finder, Launchpad and the Dock show when the app is closed. Passing `nil` puts Split back.

Apply the choice at launch too, because an app update replaces the bundle and drops the custom icon. Check the second call against code signing before release: it writes into the bundle.

## Website

`site/` is the page at [p4cs.com.br/explorer](https://p4cs.com.br/explorer): a static-assets Worker, `rune-explorer-site`. Cloudflare Workers Builds deploys it on every push to `main` that touches `site/`, by running `npx wrangler deploy` in `site/`. There is no build step: the icons come from `brand/build.py`, and OpenMono (`OpenMono-Regular.woff2`, SIL OFL 1.1, from [anomalyco/openmono](https://github.com/anomalyco/openmono)) is committed with its `OFL.txt`.
