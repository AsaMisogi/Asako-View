<div align="center">
  <img src="assets/icon.svg" alt="AsakoView double-page icon" width="92" height="92" />
  <h1>AsakoView</h1>
  <p>
    <a href="README.md">简体中文</a> ·
    <strong>English</strong> ·
    <a href="README.ja.md">日本語</a>
  </p>
  <p><strong>A fast, quiet, native Windows reader for reading and lightweight editing across formats</strong></p>
  <p>
    Built natively with <strong>Rust + GPUI + PDFium</strong>. Read and annotate PDFs and e-books, view PPT / PPTX presentations offline, browse massive images and animations, batch-edit photos, write Markdown and code, and lightly edit Word and Excel — all inside one cohesive window.
  </p>
  <p>
    <a href="https://view.asogi.fun"><strong>Official Website (view.asogi.fun)</strong></a> ·
    <a href="https://www.bilibili.com/video/BV1qNSEzxESa/"><strong>Video Demo (Bilibili)</strong></a> ·
    <a href="https://github.com/AsaMisogi/Asako-View/releases">GitHub Releases</a> ·
    <a href="https://pd.qq.com/s/4ewp1j3x4u?b=5"><strong>QQ Channel</strong></a> ·
    <a href="https://pan.baidu.com/s/1Seh2yY_KcOSN6OE5is15RA?pwd=avvv">Baidu Netdisk Mirror (Code: avvv)</a>
  </p>
  <p>
    Windows x64 Native ·
    <a href="LICENSE">MIT License</a> ·
    Author: <strong>朝禊ASOGI</strong> ·
    <a href="https://space.bilibili.com/315312">Bilibili</a> ·
    <a href="https://github.com/AsaMisogi/Asako-View">GitHub Repository</a>
  </p>
</div>

> I have long loved Xodo PDF's silky zooming and panning, Honeyview's clean speed, Typora's out-of-the-box simplicity, and Obsidian's dual-view reading and extensibility... I used all of them for a very long time, yet each now has its own quirks — slow startups, cluttered complexity, or commercial features — and juggling separate apps isn't convenient anymore, gradually drifting away from how I actually work.
>
> So recently, taking the strengths of these favorite everyday tools and addressing their weak spots for my own needs, I built a better file viewer for myself.
>
> And since it's already built, I figured I might as well share it publicly — hope it helps everyone with the same needs.

- **Official Website**: [https://view.asogi.fun](https://view.asogi.fun)
- **Video Demo (Bilibili)**: [https://www.bilibili.com/video/BV1qNSEzxESa/](https://www.bilibili.com/video/BV1qNSEzxESa/)
- **Baidu Netdisk Mirror** (permanent link): [https://pan.baidu.com/s/1Seh2yY_KcOSN6OE5is15RA?pwd=avvv](https://pan.baidu.com/s/1Seh2yY_KcOSN6OE5is15RA?pwd=avvv) (Access Code: `avvv`)

<p align="center">
  <img src="docs/media/01-hero-split.png" alt="AsakoView split-view workspace: PDF reading and annotations on the left, live Markdown notes on the right" width="100%" />
</p>

**[v1.7.0 · One file, two views](CHANGELOG.md#170---2026-12-28)** · Press **Ctrl+E** to move between source and a web page, vector image, spreadsheet, CSS palette, or document tree. Each theme now has light and dark variants, and Theme Studio lets you design your own.

---

## Why AsakoView?

- **One window for daily reading and light editing**: Manage PDFs, PPT / PPTX presentations, images & animations, Markdown, plain text, code, JSON, Word, Excel, e-books, and comics in unified tabs instead of juggling half a dozen apps.
- **Native speed, smooth even on huge files**: No embedded browser engine. Hundreds of PDF pages are rasterized on demand; smooth zooming up to **6400%** keeps fine text razor-sharp, and multi-hundred-megapixel canvases stream lossless tiles for only what is visible.
- **Flexible split view, read side by side**: Drag any tab to the left or right edge of the viewport to compare side by side, add more panes, switch to top/bottom stacking, enable synchronized scrolling, tear off independent windows, or press `F10` for a frameless floating content window.
- **Non-destructive by default**: The built-in single-image editor exports copies; batch editing defaults to copies and asks for explicit confirmation before overwriting originals. In-place saves for text, Office, and PDF verify disk versions first and write via atomic temp-file replacement. All settings and annotations are stored separately from the application binaries.
- **Calm, uncluttered, and customizable**: Hovering over tabs never pops up intrusive file paths over your content. Four warm built-in themes, four independently searchable font roles, custom themes, and open Rhai script plugins are supported out of the box.

---

## Feature Highlights

### 1. Multi-Pane Split View, Cross-Window Docking & Borderless Mode

Drag any tab to the **left or right edge of the document area** and drop it to open a split view — read a textbook or paper on the left, take Markdown notes on the right, and dock a reference image as a third pane. Whichever pane you click or scroll becomes active for toolbar actions and shortcuts. Drag dividers to resize and double-click to equalize widths. Press `Ctrl+\` to split with the adjacent tab, drag a tab downward to tear it into a new window, or drag it back onto another window's tab bar to merge without reloading.

To compare two versions, align each pane where you want to start and toggle **Sync scroll & pan** in the title bar. Scrolling or panning one pane moves the others proportionally regardless of file format. Next to it, **Top/bottom split** works great for wide images, spreadsheets, and landscape pages.

<p align="center">
  <img src="docs/media/demo-split-dock.gif" alt="Drag a tab to the viewport edge to split panes, resize the divider, and double-click to equalize" width="90%" />
</p>

Want a reference image or page pinned neatly on screen? Press **`F10`** for a **borderless content window** with smooth enter/exit transitions — only the document or image remains. Left-drag moves the window, the scroll wheel scales proportionally around the cursor, and transparent pixels reveal what is behind the window. Hold `Alt` to pan or interact with the content, right-click to toggle **Lock window position** and **Always on top**, and press `Esc` to exit as the chrome **expands smoothly outward from the current zoomed content bounds** without covering the image. Also includes animated **`F11` / `Ctrl+Shift+B`** toolbar collapsing and **`Alt+Left / Alt+Right`** jump-back navigation.

<p align="center">
  <img src="docs/media/15-borderless.png" alt="F10 borderless content window with lock position and always-on-top context menu" width="92%" />
</p>

---

### 2. Desk Home, File Tree, Live Search & Productivity Tools

Click **`+`** (`Ctrl+T`) or press `Alt+Home` to visit the Desk Home: drag and drop any file or folder to open, or click a card to create a blank **Markdown, Plain Text, Word, Excel, CSV, or JSON** draft (start typing immediately; choose a save location on your first `Ctrl+S`). The shelf below tracks your recent reading progress and lets you remove single entries or clear history without touching files on disk.

<p align="center">
  <img src="docs/media/02-home-welcome.png" alt="AsakoView Desk Home with six blank draft cards and recent reading shelf" width="96%" />
</p>

Press **`Ctrl+Shift+E`** while reading (or drop a multi-level folder) to open the **File Tree** (supports OneDrive and cloud-synced folders): clicking deep files switches the document in place and highlights the selection while **preserving your parent folder root, expanded branches, and scroll position** (`Ctrl+Click` or `+` inherits the current view into a new tab while keeping unsaved edits). Includes an always-available **Go up (`↑`)** button, clickable breadcrumbs, **Set as root folder**, **Locate current file**, and **Return to starting folder**. Toggle **Show all files** to browse unfamiliar or extensionless files. Press **`Ctrl+F`** for live search with an expandable **Results list** showing surrounding context. Right-click selected text to find in document or open a Bing lookup in your system browser.

<p align="center">
  <img src="docs/media/12-tree-find.png" alt="Directory file tree on the left with live in-document search and results list on the right" width="96%" />
</p>

<details>
<summary><strong>More: Favorites, Independent Workspaces & Ctrl+K Command Palette</strong></summary>

<br />

Click the **Workspace switcher ▾** in the top-left corner to jump between dedicated workspaces (e.g. Study, Work, Reference). Open **Manage workspaces** to create workspaces, add files/folders, or import/export `.asakoworkspace` files.

- **Session & settings isolation**: Ordinary windows do not auto-remember tabs by default, whereas each workspace remembers its own tabs and preferences (theme, fonts, reading/image options). Global preferences (language, auto-routing, tray behavior) are managed cleanly in **System & Data**.
- **Favorites**: Press `Ctrl+D` to organize frequently used files and folders independently from workspaces.
- **Command Palette (`Ctrl+K`)**: Search commands, themes, plugins, or quick drafts by keywords in Chinese or English.

<p align="center">
  <img src="docs/media/14-palette.png" alt="Commands and shortcuts in the Ctrl+K palette" width="92%" />
</p>

</details>

---

### 3. PDF Reading, Annotations, Native Editing & Multi-Format Export

Enjoy **10%–6400%** cursor-anchored smooth zooming and damped scrolling (with 1:1 Windows Precision Touchpad scrolling and pinch-to-zoom). AcroForm fields (invoices, forms, contracts) render faithfully out of the box.

<p align="center">
  <img src="docs/media/demo-pdf-zoom.gif" alt="Smooth PDF page scrolling and cursor-anchored zoom demonstration" width="90%" />
</p>

- **PDF clarity**: At 50–400% zoom, text and lines render at the display’s pixel density once zooming stops.
- **Native PDF Editing & Page Organization**: Click **Edit** in the PDF toolbar to enter the lightweight inline editing mode — edit or rebuild original text with automatic system font subsetting (or explicit cover-edit on scanned pages), add multi-line text boxes with full CJK IME support, insert blank/external PDF/image pages, duplicate, rotate, reorder, or delete pages, with full undo/redo and atomic save verification.
- **7-Format Export**: Save or split selected pages as **PDF**, render high-DPI **PNG / JPEG / WebP** (150/200/300 DPI), or export to **TXT**, structured **Markdown (`.md`)**, and **Word (`.docx`)**.
- **Complete annotation toolkit**: Select text to add **highlights, underline, strikethrough, and sticky notes**; press **`P`** for **freehand ink** (three stroke widths, including on scans). Click **Eraser** and drag across strokes to remove them. One `Ctrl+Z` restores the whole gesture. Edit presets and custom colors for annotations, image tools and PDF editing in **Settings → Reading → Pen colors (global)**.
- **Undo and redo**: On a PDF page, press `Ctrl+Z` to undo or `Ctrl+Y` / `Ctrl+Shift+Z` to redo. Each PDF keeps its own history while open, even after saving. Press `Ctrl+S` again to apply an undo to the file on disk.
- **Sidebar & dual navigation rail**: Browse table of contents, page thumbnails, and annotations on the left; switch the right rail between a slim scrollbar and a thumbnail minimap with orange search ticks and colored annotation markers.
- **Safe write-back & text extraction**: Annotations save continuously to a local notebook without modifying the source PDF; press `Ctrl+S` to write back atomically (with zero flicker) or `Ctrl+Shift+S` to save an annotated copy. Press `Ctrl+E` to inspect extracted page text and export `.txt` in the background.

<p align="center">
  <img src="docs/media/03-pdf-reading-annotate.png" alt="PDF annotation list with highlights, an underline, a strikethrough, and a note" width="96%" />
</p>

The top **Page layout** menu brings together **Single / Double-page spread** (with **Left-to-right / Right-to-left** order and **Separate cover page** toggle), **Continuous / Paged** scrolling, **Seamless join**, rotation, and fit presets. Switch **Paper color presets** (Original, Pure white, Night, Rice paper, Soft green `#D2E3C7`, and custom presets with automatic or manual text color) across both text and scanned documents independently of the UI theme, exports, and printing.

<p align="center">
  <img src="docs/media/04-pdf-double-night.png" alt="Obsidian dark theme with night paper invert, double-page spread, and page layout menu" width="96%" />
</p>

---

### 4. Folder Image Viewer, Animation Timeline & Batch Editing

Drop any image to browse the entire folder smoothly in a **single tab**: sort by modified time, name, size, or type (ascending/descending), switch to equal-height double-page spread, zoom around the cursor with a **corner minimap navigator**, and customize navigation keys and scroll wheel bindings. Massive images (including 500 MB+ PSD/PSB and multi-hundred-megapixel PNG/JPG) stream lossless tiles on demand, retain their pyramid across rotations, and render at true 100% (`Ctrl+0`) detail. Windows WIC decoding preserves EXIF orientation and embedded ICC color profiles.

- **Viewing controls**: Free panning even at fit zoom (toggle **Confine pan** or press `Ctrl+2` to re-center). Five canvas backgrounds (light/dark checkerboard, black, white, theme) backed by alpha-weighted, tile-clamped GPU sampling so transparent GIFs, PNGs, and SVGs stay crisp with zero dark or color fringing. **Image info** displays local timestamps, format, dimensions, and EXIF metadata.
- **Slideshow & color management**: Classic collapsible bottom bar (or lockable floating bar in settings), wrap-around navigation, customizable slideshow interval or target FPS (24/30/45/60 FPS synced to display refresh), plus display RGB ICC color management (Original, sRGB, Display P3, Adobe RGB, or custom monitor ICC).

<p align="center">
  <img src="docs/media/07-image-viewer.png" alt="Image viewer with multi-criteria sort bar, folder progress strip, and zoom minimap" width="96%" />
</p>

Multi-frame **GIF, animated WebP, and APNG** files automatically reveal an **animation timeline** beneath the toolbar (frame counter, time scrubber, `Space` play/pause) cleanly separated from the folder navigation strip. Pausing, hiding, or finishing full-frame caching releases the OS file handle immediately and pauses background work to save battery.

<p align="center">
  <img src="docs/media/08-image-animation.png" alt="Animated image playback with top frame timeline and bottom folder progress bar" width="96%" />
</p>

Right-click images in Windows File Explorer to choose **Edit with AsakoView** or **Batch edit with AsakoView** (configurable in **Settings → File types** as direct top-level items, a submenu, or disabled).

- **Single-image editor (`Ctrl+E` by default)**: Crop, rotate, flip, draw with a pen, arrows, lines, rectangles and ellipses, apply mosaic/Gaussian blur, place and reposition multi-line text (with automatic font fallback) and inner borders, pan with `Space + Left-drag` or middle-drag, and export copies as PNG, JPEG, WebP, TIFF, or BMP.
- **External editor**: Choose an app's `.exe` under **Settings → System → External image editor (global)**. Click its button in the single-image editor to open the original file, without any unexported edits. To go straight to that app, set **Ctrl+E for images** to **External editor**. In the viewer, `Ctrl+S` still opens the built-in editor.
- **Batch editor**: Opens in an independent window. Check files (`Shift+Click` range select), inspect per-image crops, preview encoded output and file size with real-time quality/lossless adjustment, configure folders, prefixes/suffixes, and sequential numbering, track per-file progress, and retry only failed or unfinished items in one click. Defaults to non-destructive copies; in-place overwrite requires explicit re-confirmation.

<p align="center">
  <img src="docs/media/26-image-batch.png" alt="Batch image editor with file selection, crop preview, naming, and output settings" width="96%" />
</p>

---

### 5. Markdown, Plain Text & Code: Live Preview, Syntax Highlighting & 9 Encodings

In Markdown **Live View**, click any heading, paragraph, table, or code block to **edit in place** with gentle syntax reveal — check off task list items directly, move across blocks with arrow keys, or press **`Ctrl+E`** to switch to full multi-line source mode.

<p align="center">
  <img src="docs/media/demo-markdown-live.gif" alt="Markdown live view in-place editing, task checkboxes, and Ctrl+E source toggle" width="90%" />
</p>

Renders H1–H6 headings, callouts, tables, syntax-highlighted code blocks with one-click copy, local images (with full URL percent-decoding), adjustable `0%–35%` reading margins (`Ctrl+Alt+[` / `]`), source word wrap (`Alt+Z`), and external-modification checks before saving.

<p align="center">
  <img src="docs/media/05-markdown-dual.png" alt="Markdown live view and source mode side by side" width="96%" />
</p>

#### From a rendered view to the source

Use **`Ctrl+E`** to switch views and **`Ctrl+S`** to save. Switching alone leaves the file untouched. Edit a price in a CSV grid, for example, then switch back to see the exact change in the text.

| File | Try this |
| :--- | :--- |
| HTML / HTM | Preview a local page with its styles, images, and fonts. Scripts and network access are off by default. Enable or revoke either separately. |
| SVG | Zoom, pan, rotate, or flip on a checkerboard. Details sharpen when you stop zooming. Switch to source to edit a path or color. |
| CSV / TSV | Adjust the delimiter and header, edit multiline cells, paste a rectangle, or add and remove rows and columns. Untouched fields retain their quoting. |
| CSS | Jump from a swatch to a declaration, change a color, trace a variable, or browse the selector outline. Choose an HTML file in the same folder for live feedback. |
| JSON / XML | Search expands matching branches. Follow breadcrumbs, copy a value, JSON Pointer, or XPath, and undo formatting or minification in one step. |

**Offline diagrams:** Open the [Markdown showcase](docs/MARKDOWN_SHOWCASE.md) and zoom in on a flowchart. The lightweight, bundled Mermaid.js engine uses the system WebView2 runtime locally, without downloading scripts. HTML previews also use WebView2. RaTeX still renders math in Rust.

- **Unknown & huge files**: Header sniffing automatically detects images, PDFs, and text even without extensions, with a **Compatibility trial** switcher. Binary files display hex + ASCII columns; massive files (>64 MiB) read cleanly in 64 KiB chunks with automatic UTF-8 / GB18030 detection and read-only overwrite protection.
- **Code, JSON & 9 encodings**: Multi-language syntax highlighting with 8 customizable per-theme color slots, zero-DOM-overhead JSON validation & pretty-printing, structure outline, and instant encoding/line-ending switching (**UTF-8, UTF-8 BOM, UTF-16 LE/BE, GB18030/GBK, Big5, Shift-JIS, EUC-KR, Windows-1252**, **LF / CRLF**) to fix garbled text or transcode safely.

<p align="center">
  <img src="docs/media/06-code-encoding.png" alt="JSON tree beside syntax-highlighted source" width="96%" />
</p>

---

### 6. Presentations (PPT / PPTX), E-books, Comics & Office Light Editing

- **Offline PPT / PPTX Presentation Reader**: Open `.pptx`, `.ppsx`, `.potx`, `.ppt`, `.pps`, `.pot`, and static read-only `.pptm`, `.ppsm`, `.potm` (macros are never executed) without installing Microsoft Office. The built-in Rust layout engine preserves slide aspect ratios, theme colors, master/layout inheritance, backgrounds, cropped images, merged tables, and searchable CJK/Latin text with smooth zoom, text selection, full-text search, chapter outline, thumbnails, split view, `F10` borderless view, extracted text, and a collapsible bottom **Speaker notes** panel. Legacy `.ppt` files open with an offline structured preview, and when PowerPoint or LibreOffice is installed locally, you can explicitly click to view native-app layout on demand. Original decks are strictly read-only, with `Ctrl+Shift+S` export to PDF copies.
- **E-books & Comics (Native + Optional Calibre)**: Open `.epub`, `.kepub`, `.fb2`, and non-DRM `.mobi`, `.azw`, `.azw3`, `.prc` directly out of the box with AsakoView's built-in Rust full-book reader—no Calibre download required—with real multi-level TOC, cover/inline images, full-text search, and smooth low-memory reading. Prefer advanced typography or legacy formats (`.djvu`, `.chm`, `.cbr`, `.cb7`, `.rtf`, `.odt`)? Install the optional local Calibre component anytime from **Settings → Add-ons**, and switch your **E-book engine** preference (`Auto` / `Built-in native` / `Calibre`) in Settings or directly in the toolbar. Standard JPEG **CBZ** comics paginate natively at original quality. Original e-books are strictly read-only.

<p align="center">
  <img src="docs/media/10-ebook-comic.png" alt="An EPUB on the left and a CBZ collection on the right" width="96%" />
</p>

- **XLSX, CSV and TSV**: Drag to select a range, click row numbers or column letters, or extend with Shift and the arrow keys. Use the bottom scrollbar or Shift + wheel to move sideways. Press `F2` to edit, `Delete` to clear, and `Ctrl+S` to save. **Σ Statistics** shows the count, sum and average of numeric values.
- **Word & Excel without Microsoft Office**: Open, lightly edit, and safely save `.docx` documents and multi-sheet `.xlsx` workbooks (sheet tabs, `Tab`/`Enter` grid navigation, multi-cell paste, formulas, and conflict checking while preserving untouched archive parts). Legacy `.doc` / `.xls` files can be imported when local Office converters are present.

<p align="center">
  <img src="docs/media/11-office-word-excel.png" alt="Side-by-side Word light editing and Excel multi-sheet grid with formulas" width="96%" />
</p>

---

### 7. Four Built-in Themes, Bilingual Font Search, Plugins & System Integration

Pick **Paper, Sepia, Obsidian, or Midnight**, then choose **System, Light, or Dark**. Each family has both variants. Want Sepia to darken when Windows does? Keep it set to follow Windows. Choosing another family keeps that setting intact. Reading paper color presets remain independent of the UI theme.

In **Settings → Appearance & fonts**, create a custom theme or duplicate one. Theme Studio lets you adjust nine colors for each variant with a picker or HEX values, preview the entire window, and check contrast as you go. Undo a change, reset a single color, rename or delete a theme, or exchange themes as JSON or TOML. Custom themes are part of your `.asakoviewbak` backup.

In Settings (`Ctrl+,`), customize four font roles with bilingual font search, adjust `85%–140%` global UI scaling, toggle **Reduce motion**, and switch between **简体中文, 繁體中文, English, and 日本語**.

<p align="center">
  <img src="docs/media/16-themes-4grid.png" alt="Light and dark variants of Paper, Sepia, Obsidian, and Midnight" width="96%" />
</p>

<p align="center">
  <img src="docs/media/17-theme-studio.png" alt="Theme Studio with light and dark palettes, color picker, and live contrast checks" width="68%" />
</p>

<details>
<summary><strong>More: Plugin Marketplace, Windows File Associations, Updates & Backups</strong></summary>

<br />

- **Extension bar and views**: Try the five offline examples in **Settings → Plugins → Marketplace**. Inspect layers and measure distances in supported 2D text DXF drawings with **Draft**, or rotate an OBJ model with **Orbit**. Set either as Home, press F10 to focus on the canvas and Esc to return. Interactive views load WebView2 on demand. Themes and Rhai scripts themselves do not require it.
- **Local plugins**: Import a plugin folder or ZIP and enable it when ready. Uninstall removes the installed copy, keeping the original and separately stored plugin data. Click the puzzle icon to fold the bar, right-click to manage it, or choose always visible, hidden, hover or hide when empty.
- **Plugin updates**: Check one plugin or click **Check all** from either Local plugins or Marketplace. Confirm a newer marketplace version, or choose **Import update** for a local folder or ZIP. Importing a newer package with the same ID replaces the installed copy and keeps separate data. Verify the source and re-enable the plugin.
- **[Plugin development and discovery](docs/PLUGINS.md)**: Paste a public GitHub repository or discover projects tagged `asakoview-plugin`. Marketplace installs and new API 2 plugins start disabled. Views can access the network. Rhai scripts run with your Windows account's permissions, including file and process access. Only enable trusted plugins; use `--safe-mode` to skip them at startup.
- **Windows File Associations**: Nine distinct file icons identify PDFs, images, spreadsheets and more. Register Open-with entries by Common (13), Category, or All (331 extensions), jump directly to Windows Default Apps to confirm defaults, and revoke cleanly in one click. Note: Windows 11 modern context menu items require the Explorer extension from the installer (otherwise Explorer falls back to the classic menu).
- **Signed Updates & `.asakoviewbak` Backups**: Automatic background update check on startup with clear Home & Titlebar **View update** buttons that jump straight to Settings → About (optional, never auto-downloads or installs without approval), selectable Mirror / GitHub download routes, signed BSDIFF delta updates with rollback support, and one-click backup/restore of your settings, annotations, and plugins.

</details>

---

## Supported Formats Overview

AsakoView recognizes **331 file extensions** (plus 37 common extensionless filenames like `README`, `Makefile`, and `Dockerfile`) across 9 categories:

| Category | Common Formats | Notes |
| :--- | :--- | :--- |
| **PDF** | `.pdf` | Built-in PDFium engine with zooming, spreads, AcroForm rendering, search, annotations, and atomic write-back |
| **Presentations (PPT)** | `.pptx` `.ppsx` `.potx` `.ppt` `.pps` `.pot` `.pptm` `.ppsm` `.potm` | Built-in offline vector layout & legacy preview with search and speaker notes; optional local PowerPoint / LibreOffice layout view; macros never run |
| **Built-in Images & Animations** | `.png` `.apng` `.jpg` `.jpeg` `.webp` `.gif` `.bmp` `.tif` `.tiff` `.ico` `.psd` `.psb` `.tga` `.qoi` `.pnm` `.dds` `.hdr` `.svgz` | Works out of the box; PSD/PSB read 8/16-bit RGB & grayscale composites; `.svg` switches between a vector preview and source in the same tab |
| **Windows System Codecs** | `.heic` `.heif` `.avif` `.jxl` `.jp2` `.jxr` and Camera RAW (`.dng` `.arw` `.cr2` `.cr3` `.nef` `.orf` `.raf` `.rw2`, etc.) | Uses installed Windows WIC codecs with EXIF orientation and ICC profile support |
| **E-books & Comics** | `.cbz` `.epub` `.kepub` `.mobi` `.azw` `.azw3` `.prc` `.fb2` `.cbr` `.cb7` `.djvu` `.chm` `.rtf` `.odt` | Built-in Calibre-free native reader for EPUB/KEPUB/FB2/non-DRM MOBI/AZW/AZW3/PRC & native CBZ; optional local Calibre with selectable preference |
| **Markdown** | `.md` `.mdx` `.markdown` | Live in-place view + full source editor |
| **Word / Excel** | `.docx` `.xlsx` (plus `.doc` `.xls` via local converter) | Office-free reading & light editing while preserving untouched package parts |
| **Plain Text** | `.txt` `.log` `.csv` `.tsv` `.srt` `.ass` `.lrc` `.tex` `.diff` | 9 encodings, line endings, and smooth chunked reading for huge files |
| **Code & Config** | `.rs` `.py` `.js` `.ts` `.c` `.cpp` `.go` `.java` `.html` `.css` `.json` `.toml` `.yaml` `.xml` `.sql` `.sh` `.ps1` | Syntax highlighting, JSON formatting, and document outline |

---

## Quick Start (Windows x64)

### Download & Run
Grab a release package from [Releases](https://github.com/AsaMisogi/Asako-View/releases):

- **Installer (Recommended)**: Run `AsakoView-vX.Y.Z-Setup-x64.exe` (installs to `C:\Program Files\AsakoView` by default). The installer requires administrator approval. Choose desktop shortcut, start on sign-in, and file formats to register. Upgrades require no PC reboot, and your reading progress, annotations, and settings remain in your user data directory. If the previous version is still running, save your work, press `Ctrl+Q` or quit from the system tray, then select **Retry**.
- **Portable ZIP**: Extract `AsakoView-vX.Y.Z-win64.zip` to any writable folder and run **`asako-view.exe`**. Both editions share the same per-user data directory (`%APPDATA%\AsakoView\`) with cross-process lock coordination.

> **Privacy & Optional Components**
> - Document reading, editing, and annotation run **locally**, with personal data stored in `%APPDATA%\AsakoView\` (third-party script plugins run with your Windows account permissions).
> - By default, the app performs one silent version check 2 seconds after launch using the default **Mirror first** route (tries public proxy `gh-proxy.org` and falls back to GitHub) and displays a **View update** button on the Home screen and Titlebar when a new version is available. You can switch to **GitHub only** or disable automatic checks in **Settings → About**; it never auto-downloads or auto-installs. Plugin discovery, component downloads, and Bing selection lookup only occur when explicitly triggered by you.

### Printing and shortcut settings

Press **Ctrl+P** to print the active pane. For PDFs, fixed-layout books and converted slides, select the current page or a page range. Save PDF edits and annotations first. Images print from the local original, web previews keep their web layout, and Markdown/Office content prints as paginated text. Use **Microsoft Print to PDF** to save a file without a physical printer.

In **Settings → Shortcuts**, click a binding and press the new keys. Backspace clears it and Esc cancels recording. Command bindings apply across windows; image navigation keys remain per workspace. Text fields keep their normal typing and deletion behavior.

### Essential Shortcuts

| Shortcut / Action | Description |
| :--- | :--- |
| `Delete` / `Esc` (images) | Confirm recycling the current local image / close its tab. Delete in batch editing only removes a queue item. |
| `Ctrl + P` | Open the system print dialog |
| `Ctrl + \` / Drag tab to edge | Split view / dock multiple panes |
| `F10` / `Esc` | Toggle borderless content window / close overlays, exit fullscreen, or exit borderless |
| `F11` / `Ctrl + Shift + B` | Clean reading mode / toggle toolbars |
| `Ctrl + Shift + F11` | Toggle immersive fullscreen (move to top edge or press `Esc` to exit) |
| `Ctrl + E` | Toggle View / Source (or Extracted Text); for raster images, open the built-in editor by default or your chosen external editor |
| `Ctrl + O` / `Ctrl + Shift + O` | Open file / open in a new window |
| `Ctrl + N` / `Ctrl + T` / `Alt + Home` | New Markdown draft / new Desk Home tab / jump to Desk Home |
| `Ctrl + Shift + E` / `Ctrl + D` | Toggle File Tree / open Favorites |
| `Ctrl + F` / `F3` / `Shift + F3` | Live find / next match / previous match |
| `Ctrl + G` | Jump to PDF / e-book page (or percentage) or image index |
| `Ctrl + S` / `Ctrl + Shift + S` | Save document or annotations / Save as |
| `Ctrl + Z` / `Ctrl + Y` | Undo / Redo (Text, PDF annotations, Image Editor) |
| `Wheel` / `Ctrl + Wheel` | Scroll / zoom documents (in Image Viewer: wheel zooms and `Ctrl+Wheel` switches images by default; customizable in Settings) |
| Wheel over the top / bottom page counter | In images, PDFs, e-books, and PPTs, scroll or click the arrows to turn pages/spreads, and click the number to jump. |
| `Ctrl + =` / `-` / `0` / `1` / `2` | Zoom in / out / 100% actual size / fit width / fit page |
| `Ctrl + Alt + =` / `-` / `0` | Increase / decrease / reset text reading font size |
| `Ctrl + Alt + [` / `]` / `Alt + Z` | Adjust text reading margins / toggle source word wrap |
| `V` / `H` / `P` | PDF select text / hand pan / freehand ink |
| `Ctrl + K` / `Ctrl + ,` / `Ctrl + Q` | Command palette / Settings / Quit app completely |

<details>
<summary><strong>For Developers: Build from Source</strong></summary>

<br />

Requires Windows x64 and the Rust toolchain specified in `rust-toolchain.toml`:

```powershell
# 1. Fetch prebuilt non-V8 pdfium.dll into runtime/pdfium.dll
.\scripts\fetch-pdfium.ps1

# Optional: Fetch portable Calibre (only needed for reflowable e-books)
.\scripts\fetch-calibre.ps1

# 2. Build Release binary
cargo build --locked --release -p asakoview-app --no-default-features

# 3. Launch (accepts one or more file paths, --minimized, --safe-mode)
.\target\release\asako-view.exe
```

You can also double-click [启动AsakoView.bat](启动AsakoView.bat) or drag files onto it after building.

</details>

---

## Documentation & License

- **User Guides (Chinese)**:
  [Image Engine & Formats](docs/IMAGE_ENGINE.md) ·
  [Image Editing & Batch Export](docs/IMAGE_EDIT.md) ·
  [E-books & Comics](docs/EBOOK.md) ·
  [In-Document Search](docs/SEARCH.md) ·
  [Updates, Backups & Migration](docs/UPDATE.md)
- **Extensions & Design**:
  [Plugins & Custom Themes](docs/PLUGINS.md) ·
  [Sample Plugins](plugins/README.md) ·
  [Design System](docs/DESIGN_SYSTEM.md)
- **Architecture, Releases & License**:
  [Architecture Overview](docs/ARCHITECTURE.md) ·
  [Changelog](CHANGELOG.md) ·
  [MIT License](LICENSE)

---

## Community & feedback

Join our **QQ Channel** to share tips, send feedback, and get release announcements. Follow the link or scan the code with QQ.

<p align="center">
  <a href="https://pd.qq.com/s/4ewp1j3x4u?b=5"><strong>朝禊的实验工坊</strong> · <code>AsaMisogi01</code></a><br />
  <a href="https://pd.qq.com/s/4ewp1j3x4u?b=5"><img src="docs/media/qq-channel.jpg" width="260" alt="QQ Channel QR code for 朝禊的实验工坊, ID AsaMisogi01" /></a>
</p>

---

## Support

AsakoView is free, MIT open-source, and ad-free forever. If it helps your daily workflow, feel free to buy the author a coffee via WeChat:

<p align="center">
  <img src="docs/media/wechat-sponsor.jpg" alt="WeChat Sponsor QR Code · 朝禊ASOGI" width="220" />
</p>
