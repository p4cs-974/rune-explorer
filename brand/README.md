# Brand

Rune Explorer has two app icons, both painted in Anomaly's brush style.

| Icon | Master | Use |
| --- | --- | --- |
| **Split** (main) | `masters/split.png` | Default app icon, and the logo everywhere else: README, GitHub, T3, the website |
| **Line** (alternate) | `masters/line.png` | An app icon users can switch to |

Both masters are 1024 px full-bleed squares, generated with Gemini (`gemini-nano-banana-3`). The rest of `dist/` is built from them:

```sh
python3 brand/build.py   # needs Pillow; macOS for iconutil
```

| File | What it is |
| --- | --- |
| `dist/macos/AppIcon-Split.icns`, `AppIcon-Line.icns` | App icons on Apple's macOS grid: an 824 px squircle tile with a drop shadow on a 1024 px canvas, 16 to 1024 px |
| `dist/macos/AppIcon-*.png` | The same icons as 1024 px PNGs, used to switch icons at runtime |
| `dist/web/` | Favicons and touch icons for the website |
| `dist/social-preview.png` | GitHub's 1280×640 social preview |

To change an icon, replace its master and rerun the build. Never edit `dist/` by hand.

## Switching icons in the app

The app bundles both `AppIcon-*.png` files and stores the user's choice. Applying it takes two calls:

1. `NSApp.applicationIconImage = image` changes the Dock icon while the app runs.
2. `NSWorkspace.shared.setIcon(image, forFile: Bundle.main.bundlePath)` changes the icon Finder, Launchpad and the Dock show when the app is closed. Passing `nil` puts Split back.

Apply the choice at launch too, because an app update replaces the bundle and drops the custom icon. Check the second call against code signing before release: it writes into the bundle.

## Website

The site will live at `p4cs.com.br/explorer`. Copy `dist/web/` there and add:

```html
<link rel="icon" href="/explorer/favicon.ico" sizes="48x48">
<link rel="icon" href="/explorer/favicon-32.png" type="image/png" sizes="32x32">
<link rel="apple-touch-icon" href="/explorer/apple-touch-icon.png">
<meta property="og:image" content="https://p4cs.com.br/explorer/social-preview.png">
```

Copy `dist/social-preview.png` next to them for link previews.
