# Pixel Studio

English ｜ [繁體中文](README.md)

A Rust + [Slint](https://slint.dev) image editor that aims to **replace and surpass MS Paint**: painting, layers, stickers, social-media post images, offline auto-redaction and batch conversion, on Windows, Linux and macOS.

Downloads: [Releases](https://github.com/stevenke1981/pixel-studio/releases)
- Windows: `pixel-studio-setup-windows-x64.exe` (installer) or `pixel-studio-windows-x64.zip` (portable)
- Linux: `pixel-studio-linux-x64.tar.gz`
- macOS (Intel + Apple silicon): `pixel-studio-macos-universal-app.zip`

![Main window](docs/slint-main.png)
![Sticker library](docs/slint-stickers.png)
![Auto redact: detected text boxes, red = pre-selected sensitive data](docs/slint-redact.png)

## Pro Image Editing Suite

- **Live RGB / Luma Histogram**: displays real-time R, G, B and BT.709 luminance curves in the Adjust and Info panels with mean luma, standard deviation, and shadow/highlight clipping percentages.
- **Pro Tonal & Colour Grading**: **Levels** (input black/white, gamma, output range), **Shadows / Highlights** recovery, **Vibrance** (skin-tone-protected saturation), **Clarity** (midtone local micro-contrast), **Color Balance** (independent R/G/B channel shifts), and **Threshold** (binary black-and-white cutoff).
- **8 One-Click Color Looks**: `Vivid`, `Cinematic Teal & Orange`, `Matte Film`, `Moody B&W`, `Warm Golden`, `Crisp Cool`, `High Key`, and `Cyberpunk`.
- **10 Layer Blend Modes & Layer Productivity**: `Normal`, `Multiply`, `Screen`, `Overlay`, `Darken`, `Lighten`, `Soft Light`, `Color Dodge`, `Difference`, and `Exclusion`, plus **Merge Down**, **Center on Canvas**, **Flip H/V**, and **Rotate 90°**.
- **3 New Tools (20 tools total)**:
  - **Gradient (`G`)**: drag linear or radial two-colour gradients between colour 1 and colour 2, clipped to any active selection mask.
  - **Mosaic selection**: Make a selection, then click the mosaic icon on the floating toolbar or choose **Mosaic selection** from the canvas context menu. Block size is automatic by default. Set a pixel size in **Adjust** for manual control. Layered images prompt before flattening, and Undo restores the layers.
  - **Magic Wand (`W`)**: tolerance-based contiguous or global colour selection producing a smart bitmap mask for local filters or cropping.
  - **Clone Stamp (`O`)**: right-click or `Alt`+click to sample a source point, then brush with adjustable hardness to clone pixels cleanly.
- **Cutout, Auto Trim & Card Framing**: **Remove Solid Background** (configurable colour, tolerance, feathering, and edge-connected mode), **Auto Trim** (transparent margins or uniform corner borders), **Rounded Corners**, **Drop Shadow**, and **Framed Card** (padded card with rounded corners, border, background, and shadow).
- **Spatial & Stylize Effects**: **Tilt-Shift**, **Pixelate**, **Film Grain**, **Emboss**, **Edge Detect** / **Sketch**, and **Oil Paint**.

## Crop and tape stickers

- Select the Crop tool and choose a rectangle, circle, or freehand outline in the Adjust panel. Drag a freehand outline and release to close it. Choose whether to keep or remove the selected content, then press Enter or Apply crop. Removed pixels become transparent; keeping a nonrectangular selection trims to its bounds and makes the outside transparent. Masked crops flatten visible layers, which Undo restores. Export to PNG or another transparency-capable format to preserve transparency.
- Select the Tape sticker brush, choose one of ten patterns and a width in the Tools panel, and drag to apply it. Each stroke is a separate editable layer that can be moved, adjusted, or undone. Tape is translucent decoration; use the redaction tool to conceal sensitive information.

## v0.7.0 · 4K viewing and transparent paint layers

- View 3840 × 2160 images at full resolution. Roll the wheel to zoom at the pointer in viewer mode. Middle-click to toggle 100% and fit, or middle-drag to pan. In the editor, use Ctrl+wheel to zoom.
- Press **Ctrl+Shift+N** for a transparent paint layer. Brushes, eraser and fill edit the selected image layer. Choose **Select base image** to paint on the base. Save a `.pixel-project` to keep the layers editable.
- See the [v0.7.0 release notes and limitations](https://github.com/stevenke1981/pixel-studio/blob/v0.7.0/docs/releases/v0.7.0.zh-TW.md) (Traditional Chinese).

## v0.6.0: one-click C2PA removal, movable C2PA dialog

- **One-click C2PA removal** in the top bar, floating quick toolbar, Tools menu and C2PA dialog. Saves `name_no_c2pa.ext` next to the original with no dialog and never overwrites (`_2`, `_3` on name clashes). "Write C2PA on save" is then turned off so the next save does not sign the image again. The copy comes from the source file, without unsaved edits.
- **Draggable C2PA dialog**: move it by its header, double-click to recentre; the header and Close button stay visible and the raw JSON is collapsed by default.
- **The window stays on screen**: if it opens past the right or bottom edge of the work area it is moved back.

See the [v0.6.0 release notes and limitations](https://github.com/stevenke1981/pixel-studio/blob/v0.6.0/docs/releases/v0.6.0.zh-TW.md) (Traditional Chinese).

## v0.5.0: pro editing, selection mosaic, multi-image C2PA, PNG/JPEG file associations

- **Pro image suite**: histogram, levels, shadows/highlights, 8 color looks, 10 blend modes, gradient / magic wand / clone stamp, cutout, auto trim, card framing and stylize effects (see above).
- **Selection mosaic, shaped crop and tape sticker brush**.
- **Collapsible inspector (F4) and focus mode (Tab)**: the inspector collapses to a remembered 46px icon rail; Tab temporarily hides the tool column and inspector.
- **Multi-image C2PA**: add or remove credentials for several images at once from the C2PA dialog; outputs go to a new folder and never overwrite the originals.
- **PNG/JPEG file associations**: Pixel Studio is listed under Windows Settings > Apps > Default apps; open that page from the installer, the Settings tab or `pixel-studio --set-default` (see "Shell menu and file associations").
- JFIF format, plus a format picker for Save / Save As.

See the [v0.5.0 release notes and limitations](https://github.com/stevenke1981/pixel-studio/blob/v0.5.0/docs/releases/v0.5.0.zh-TW.md) (Traditional Chinese).

## v0.4.1: individual redaction deletion and editing safety

Select, delete and undo individual automatic or manual redaction boxes, independently of their apply checkboxes. This version also fixes unsaved-edit protection, atomic writes, gesture cancellation and stale OCR results. See the [Traditional Chinese release notes and limitations](https://github.com/stevenke1981/pixel-studio/blob/v0.4.1/docs/releases/v0.4.1.zh-TW.md). Native Windows mouse/keyboard interaction and GUI export for the new feature have not been fully validated; testing-backend checks and CI screenshots do not replace native interaction acceptance.

## v0.4.0: icon buttons, menu bar, Windows CJK font, smaller binaries

- **All function buttons are now SVG icons** (top bar, tool palette, floating toolbar, Adjust, Layers, Stickers, Redact, Batch). Hovering shows the name and shortcut. Buttons have hover, pressed, disabled and active states, plus screen-reader labels. The icon set is original (130 SVGs total; 129 generated by `scripts/gen-icons.py` plus `tool-tape.svg`).
- **Windows-style menu bar**: File, Edit, View, Image, Layer, Tools, Help. Open a menu with Alt+letter, move with the arrow keys, run with Enter, close with Esc; shortcuts are shown in the menus. It includes recent files, print, properties, cut/delete, rulers, status bar, full screen, an image/canvas size dialog, a shortcuts list (F1) and About.
- **New shortcuts**: single-key tools (S P B L A K E F I T M C H U R, Shift+R), X to swap colours, Ctrl+X/E/P/R/W/J/]/[, F11.
- **Windows CJK font**: the UI font is set to Microsoft JhengHei UI, falling back to YaHei UI, PMingLiU, then SimSun. Characters like 啟 now display correctly.
- **Binary size**: Linux pixel-studio went from 80.5 MB to 33.7 MB, and studio-cli from 45.0 MB to 17.7 MB.

![Menu bar](docs/menu-bar.png)
![Tooltip](docs/tooltip.png)
![Icons](docs/icons.png)

## v0.3.1: quick toolbar, C2PA dialog, timestamped names

- **Floating quick toolbar**: undo, redo, quick save (Ctrl+S; asks for format/quality only the first time, then overwrites), save as, copy, paste, crop to selection, rotate, fit / 100%, grid (Ctrl+G). Drag the grip to move it; dock or hide it (top bar "Show/Hide toolbar"). Its position is remembered. Tooltips list the shortcuts, and buttons are disabled when unavailable.
- **Canvas context menu**: right-click with the Select, Crop, Text or Shapes tool for undo/redo, copy/paste, select all, crop, delete layer, rotate, zoom, grid and save.
- **C2PA content credentials dialog** (Info tab → "C2PA content credentials…"): shows validation state, manifest count, title/creator/action and the raw JSON. You can add credentials and save a copy of the current image, write C2PA on save, or strip C2PA to a copy (same extension; the source is never overwritten). Batch add/remove shows progress and results. When you open a file, the fields are pre-filled from its manifest (or the filename is used as the title).
- **Default filenames**: Save, Save As, export, screenshot and paste-as-new default to `pixelstudio_YYYYMMDD_HHMMSS.<ext>` in local time, and you can still edit the name. The CLI `convert/redact/crop/blur-region/pano360` output argument is now optional and uses the same pattern.
- Redaction boxes can be dragged to move them and resized from the bottom-right corner. With the Select tool, drag the canvas right, bottom or corner handle to resize the canvas.

![Quick toolbar](docs/toolbar.png)
![C2PA dialog](docs/c2pa-dialog.png)

## v0.3.0: Slint UI

- The GUI moved from egui to Slint. Windows uses the Skia renderer (the software renderer's partial redraw left transparent areas on some systems) and falls back to the software renderer if Skia cannot start.
- The canvas is a pixel buffer; brush strokes recomposite only the dirty rectangle, and layers are re-rendered only when they change.
- Document logic (painting, layers, undo, stickers, redaction, project files) lives in a UI-independent, unit-tested `doc.rs`.
- Shortcuts: Ctrl+O/S/Z/Y/V/C/A/D/G, Ctrl+Shift+V paste as layer, Del delete layer, arrows nudge a layer (Shift ×10), Enter crop, Esc cancel, +/-/0/1 zoom, Ctrl+wheel zoom, middle-drag or the Pan tool to pan; drop image files onto the window to open them.

## Compared with Paint

| Feature | Paint | Pixel Studio |
|---|---|---|
| Pencil, brush, eraser, fill, colour picker, text | ✓ | ✓ (plus highlighter, airbrush, calligraphy, mosaic, gradient (G), clone stamp (O)) |
| Shapes: line, arrow, rectangle, ellipse, triangle | ✓ | ✓ (colour 1 outline, optional colour 2 fill; shapes stay editable layers) |
| Select, crop, resize, rotate, flip | ✓ | ✓ (rectangle/circle/freehand & Magic Wand (W) selection, crop to selection, auto trim, resize image and canvas size) |
| Zoom, undo/redo | ✓ | ✓ (crisp pixels when zoomed + pixel grid, Ctrl+G) |
| Layers, transparency | partial | ✓ text / image / shape / sticker layers: 10 blend modes, move, reorder, merge down, center, flip, rotate 90°, hide, opacity |
| Brightness, contrast, saturation, hue, blur, sharpen | ✗ | ✓ plus exposure, temperature, tint, sepia, vignette, posterize, auto contrast, grayscale, invert, live histogram, levels, shadows/highlights, vibrance, clarity, color balance, threshold, 8 color looks, tilt-shift, grain, oil paint, remove-bg, rounded corners/drop shadow/framed card |
| Sticker library (arrows, callouts, hearts/stars, checks/crosses, numbers, highlight boxes, emoji, NEW/HOT/SALE labels, generic social icons) | ✗ | ✓ 65 original SVGs: search, click or drag to insert, resize, recolour, outline, shadow |
| Social canvas presets | ✗ | ✓ IG post 1080×1080, IG portrait 1080×1350, IG story 1080×1920, FB 1200×630, X 1600×900, YouTube thumbnail 1280×720, LINE 1040×1040 |
| Quick text styles (outlined / shadowed titles) | ✗ | ✓ |
| Auto redaction | ✗ | ✓ offline text detection, pre-selects phones, emails, TW IDs, cards, URLs, addresses |
| Paste clipboard as a new image, screenshots | partial | ✓ |
| Formats | PNG/JPEG/BMP/GIF/TIFF/HEIC | PNG, JPEG, JFIF, BMP, GIF, ICO, WebP (lossless + lossy with quality), TIFF |
| Batch convert, animated GIF, 360° panorama, C2PA | ✗ | ✓ |
| Right-click menu, Open With | built in | ✓ "Edit / Open with Pixel Studio", never hijacks your default app |

## Auto Redact (Redact tab)

1. Click **Detect text**. Text is detected locally with the [ocrs](https://github.com/robertknight/ocrs) models (bundled in the installer and archives, ~12 MB; downloaded once on first use when running from source).
2. Boxes are drawn over the image. Lines recognised as phone numbers (TW + international), emails, Taiwan national IDs (checksum), credit cards (Luhn), URLs or addresses are pre-selected (red).
3. With the Redact boxes tool, click a box or its list label to select it (orange outline). Delete/Backspace, right-click or its row delete button removes only that box; Ctrl+Z undoes and Ctrl+Y redoes. Drag empty space to add a manual box. List checkboxes and keyword selection control which boxes are applied, independently of the orange editing selection. Delete does not remove boxes while editing text or while a dialog is open.
4. Pick a style: **solid box (default, any colour)**, mosaic or blur, plus padding. Mosaic and blur can sometimes be partially reversed; use a solid box for secrets.
5. Applying flattens layers into the pixels (destructive). Exports strip EXIF/XMP by default; tick "Keep EXIF/ICC metadata" in the Tools or Redact tab to keep it.
6. Manual **Boxes** and **Redact brush** tools are included.

Boxes are previews and are not saved in project files; apply them before saving the output. Deleting a preview box does not remove redaction already applied to image pixels.

**Limitation:** detection is script-agnostic, so Chinese and English lines are both boxed, but *recognition* currently reads Latin letters, digits and symbols only. Chinese-only content (for example a Chinese street address) is not auto-selected and must be clicked manually.

CLI: `studio-cli [--json] redact in.png [out.png] [--style solid|mosaic|blur] [--keyword WORD] [--all] [--keep-metadata]`

## Command-line interface (`studio-cli`)

Every core image operation is available headlessly via `studio-cli`, with `--json` for structured machine-readable output:

```bash
studio-cli [--json] info in.png
studio-cli [--json] histogram in.png [--bins]
studio-cli [--json] convert in.png [out.webp] --format webp [--quality 92]
studio-cli [--json] filter in.png [out.png] [--rotate 90|180|270] [--flip-h] [--flip-v] \
  [--brightness 10] [--contrast 15] [--saturation 10] [--exposure 0.5] [--hue 30] \
  [--sepia 0.5] [--vignette 0.3] [--temperature 20] [--tint -10] [--auto-contrast] \
  [--posterize 8] [--blur 2.0] [--sharpen 1.5] [--grayscale] [--invert] \
  [--levels "10,1.1,245"] [--shadows 20] [--highlights -15] [--vibrance 25] [--clarity 30] \
  [--color-balance "15,-5,-10"] [--threshold 128] \
  [--look vivid|cinematic|matte|moody-bw|warm|cool|high-key|cyberpunk] \
  [--grain 0.25] [--pixelate 8] [--emboss 0.8] [--edge-detect] [--sketch] \
  [--oil-paint 3] [--tilt-shift "0.5,0.25,6.0"]
studio-cli [--json] remove-bg in.jpg [out.png] [--color "#FFFFFF"] [--tolerance 32] [--feather 8] [--edge-only]
studio-cli [--json] trim in.png [out.png] [--corner-tolerance 12]
studio-cli [--json] frame in.png [out.png] [--padding 24] [--round-corners 16] [--shadow-sigma 12] [--shadow-x 0] [--shadow-y 6] [--background "#F4F6F9FF"] [--border-width 0] [--border-color "#D0D7DEFF"]
studio-cli [--json] resize in.png [out.png] --width 1080 --height 1080 [--fit | --canvas --background "#FFFFFFFF"]
studio-cli [--json] crop in.png [out.png] --x 0 --y 0 --width 800 --height 600
studio-cli [--json] blur-region in.png [out.png] --x 100 --y 100 --width 200 --height 80 [--sigma 12]
studio-cli [--json] redact in.png [out.png] [--style solid|mosaic|blur] [--keyword WORD] [--all]
studio-cli [--json] pano360 in.jpg [out.jpg] [--mode pad|crop|stretch]
studio-cli [--json] c2pa-info in.jpg
studio-cli [--json] c2pa-remove-file in.jpg out.jpg
studio-cli [--json] c2pa-add in_dir out_dir [--title Title] [--creator Creator]
studio-cli [--json] c2pa-remove in_dir out_dir
studio-cli [--json] c2pa-add-files FILE_OR_DIR... [--new-folder] [--output-dir DIR] [--title TITLE] [--creator NAME]
studio-cli [--json] c2pa-remove-files FILE_OR_DIR... [--new-folder] [--output-dir DIR]
studio-cli [--json] batch in_dir out_dir --format webp [--max-width 1920] [--watermark-text Text]
studio-cli [--json] gif frames_dir out.gif [--delay-ms 120]
```

## Shell menu and file associations

- Installer tasks: right-click menu, add to "Open with" (on by default, keeps your default app), make default for PNG/JPEG (off by default), desktop icon.
- **Default app for PNG/JPEG**: tick that installer task, click "Set as default for PNG/JPEG…" in the Settings tab, or run `pixel-studio --set-default`. Windows opens Default apps > Pixel Studio; choose Pixel Studio for `.png`, `.jpg` and `.jpeg`. Windows requires the user to confirm this, so the app never forces it. Linux uses `xdg-mime`; on macOS use Get Info in Finder.
- Portable: `pixel-studio --register-shell` (current user only; HKCU on Windows), undo with `--unregister-shell`. The entries store the executable path, so run it again after moving the app.
- Linux: `.desktop` (Open With), Nautilus scripts, Dolphin service menu, Nemo actions. macOS: Finder Quick Actions, and the `.app` declares image document types.
- Arguments: `pixel-studio [--edit|--view] FILE`

## Languages

Traditional Chinese (default on Chinese systems) and English (default elsewhere). Switch in the Settings tab (remembered) or set `PIXEL_STUDIO_LANG=en`.

## Building

```bash
cargo build --release          # target/release/pixel-studio and studio-cli
./scripts/fetch-models.sh      # optional: OCR models into models/
cargo test --workspace
```

## Icon licence

All stickers and the app icon are original artwork for this project (MIT). **No platform trademarks** (Facebook, Instagram, X, LINE, YouTube…) are included; the social category uses generic icons (like, share, comment, play, bell, camera, mention, hashtag, location).

## License

MIT
