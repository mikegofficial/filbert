# Filbert

A fast, bespoke native Linux (**Fedora Wayland / X11 · Rust + egui**) automated file organizer inspired by Noodlesoft's [Hazel](https://www.noodlesoft.com/) for macOS, designed around calm, goal-first automations.

> **Note:** Filbert is an independent open-source Linux application and is not affiliated with, sponsored by, or endorsed by Noodlesoft, LLC.

## Screenshots

### Dark Mode — Material 3 Iris Violet (Default)

![Filbert Dark Mode](docs/screenshots/main.png)

### Light Mode — Iris Violet Daylight

![Filbert Light Mode](docs/screenshots/light.png)

### Streamlined First-Run Onboarding & 1-Screen Confirmation

| First-Run Starter Canvas | Drop an Example → 1-Screen Confirm | Material You Accent Palettes & AI |
| :---: | :---: | :---: |
| ![First-Run Starter Canvas](docs/screenshots/first-run.png) | ![1-Screen Confirmation Card](docs/screenshots/draft-example.png) | ![Preferences and Material You Palettes](docs/screenshots/ai-preferences.png) |

| Live Multi-Folder Preview | Advanced Condition Tree & Action Stack | Audited AI Privacy Explainer |
| :---: | :---: | :---: |
| ![Live Multi-Folder Preview](docs/screenshots/preview.png) | ![Advanced Inspector](docs/screenshots/advanced.png) | ![AI Privacy Explainer](docs/screenshots/ai-explainer.png) |

## Architecture

Filbert keeps background file watching fast, minimal, and strictly offline by splitting responsibilities into focused Rust binaries:

- **`filbert`** — Bespoke native Rust + `egui` desktop UI (GPU-accelerated via `eframe` with bundled Inter 4.0 typography, thin-stroke Lucide vector icons, Material 3 Iris Violet Dark/Light themes, slim left rail, quiet typographic automation list, always-in-context `When → Scope → Then` Inspector with Live File Match, and full-window frosted drag-and-drop overlay). Also provides CLI subcommands (`list`, `check`, `run`, `status`) and flags (`--view`, `--example`, `--pause`, `--resume`, `--stop`).
- **`filbert-daemon`** — Lightweight background watcher (`systemd --user` service) using Linux `inotify` + debouncing + periodic sweeps, plus an optional FreeDesktop `StatusNotifierItem` **top menu-bar / system tray icon** with live Watching/Paused status dot and quick controls even when the window is closed. Zero GUI toolkit, HTTP, TLS, keyring, or `tokio` dependencies.
- **`filbert-ai-worker`** — Isolated, short-lived helper binary spawned *only* on cache miss when an automation explicitly uses `AI Smart Match` or AI draft refinement. Defaults strictly to **local Ollama / localhost** (including page-1 PDF vision so shipping labels and receipts never leave your PC).
- **`filbert-mcp`** — Optional, 100% offline stdio MCP server for agentic IDEs (Antigravity, Claude Desktop, Cursor, VS Code, Zed).

## Features

- **Persistent Top Menu-Bar Icon (Hazel-Style)** — `filbert-daemon` registers a FreeDesktop `StatusNotifierItem` indicator in your top menu bar / system tray while watching in the background, displaying a live Emerald (**Watching**) or Amber (**Paused**) badge dot, active rule & organized file counts, **Run Rules Now**, **Pause Watching**, **Recent Activity**, and one-click shortcuts into Filbert (toggleable anytime in **Preferences**).
- **Goal-First Compound Natural-Language Composer** — Describe rules naturally (`"Move receipts from last month to Documents by year unless tagged tax"`, `"Delete screenshots older than a week except final"`, `"Move PDFs downloaded from amazon.com tagged work to Finance"`). Parses `unless`/`except` exclusions into `None` groups, chains subfolder grouping (`by year`, `by month`, `by kind`, `by extension`), never guesses destructive `Move to Trash` unless explicitly asked, and automatically hands off ambiguous phrasing to local Ollama when enabled.
- **Drop-an-Example Local Fingerprinter** — Drag 1–3 sample files anywhere onto the Filbert window (or launch `filbert --example ~/Downloads/label.pdf`) and Filbert inspects browser origin domain (`user.xdg.origin.url`), structured PDF metadata & page geometry (including **4×6 shipping label** detection via `pdfinfo` plus a built-in pure-Rust fallback), selectable PDF text / optional `tesseract` OCR, and filename patterns to synthesize a ready-to-review Draft with live match verification in the right Inspector.
- **Always-in-Context Inspector (`Inspector` · `Preview` · `Advanced`)** — Edit any automation directly without modal popups via the connected vertical `When → Scope → Then` timeline and live `Live File Match` trace, switch to **Preview** for multi-folder dry runs, or open **Advanced** for the full nested `All` / `Any` / `None` condition tree, Hazel-style capture tokens, and multi-step action stacks.
- **Optional Local-First `AI Smart Match`** — Classify messy real-world documents (e.g., rasterized eBay/UPS/USPS shipping labels or scanned receipts) with plain-English descriptions.
  - Runs **locally on Ollama by default** (supports page-1 PDF vision via `pdftoppm` when installed) and caches verdicts by **file SHA-256** so each file is classified at most once.
  - `filbert-daemon` and `filbert-mcp` have **zero** GUI, HTTP, TLS, keyring, or `tokio` dependencies — enforced automatically in CI.
  - Cloud APIs (Google Gemini / Anthropic Claude) require **explicit per-automation opt-in**, scrub PII (emails, tracking numbers, street addresses, amounts, `/home/<user>` paths), **never attach raw images**, show a mandatory literal JSON Payload Preview before sending, and store keys in **FreeDesktop Secret Service** (GNOME Keyring / Fedora `oo7-daemon` / KeePassXC) rather than `config.json`.
  - AI-generated and dropped-example drafts always start disabled until you explicitly review and click **Enable Automation**.
- **Rich Conditions, Bounded Recursive Subfolders & Full Undo** — Match on Name, Extension, Full Name, Kind, Size, Dates, XDG Tags, Comment, Source URL, PDF Info (`Title`, `Creator`, `Producer`, `4×6` label size), Text/PDF Contents, `AI Smart Match`, Hidden/Locked/Folder state, Subfile Count, or Shell Script exit code. Bounded recursive `inotify` watches and preview parity activate automatically when `Descend into Subfolders` is used, and every move, rename, copy, archive, extraction, trash, tag, comment, or permission change can be reverted with one-click **Undo**.
- **XDG Trash Auto-Cleanup & Linux App Sweep** — Enforce Trash max age / max size with dry-run preview, and scan uninstalled Flatpaks, RPMs, and AppImages for orphaned config/cache folders (reviewable, never auto-deleted).
- **Per-Folder `.filbertignore` Support** — Drop a `.filbertignore` file inside any watched folder (or right-click any watched folder in the left rail → **Open / Create `.filbertignore`**) to exclude glob patterns, subfolders (`keep-dir/`), or relative paths (`receipts/tax-*.pdf`).
- **Material 3 Tonal Themes & Native Wayland Polish** — Defaults to **Iris Violet** (Dark & Light) with switchable **Studio Blue**, **Emerald**, and **Hazelnut Amber** palettes, right-click context menus on automations and watched folders, and an optional **Use system window titlebar (Wayland / GTK)** toggle in Preferences.

## Quick Install on Fedora / Linux (Wayland & X11)

### Option A — Zero-Compile Prebuilt Release (SHA-256 Verified, ~3 Seconds)

Install prebuilt user-local binaries (`~/.local/bin`, no `sudo` required) or the native Fedora `.rpm` directly from [GitHub Releases](https://github.com/mikegofficial/filbert/releases):

```bash
# User-local install (~/.local/bin + desktop entry + systemd --user service):
curl -fsSL https://raw.githubusercontent.com/mikegofficial/filbert/main/scripts/install-release.sh | bash

# Or install the native Fedora .rpm via dnf (verifies SHA256SUMS.txt first):
curl -fsSL https://raw.githubusercontent.com/mikegofficial/filbert/main/scripts/install-release.sh | bash -s -- --rpm
```

### Option B — Build & Install from Source

#### 1. Install build dependencies (Fedora)

```bash
sudo dnf install dbus-devel libxkbcommon-devel wayland-devel mesa-libGL-devel cmake cargo rust gcc pkg-config libnotify poppler-utils gnome-shell-extension-appindicator
```

*(Note: No GTK4 or Libadwaita development headers are required. `gnome-shell-extension-appindicator` enables top-right menu bar tray icons on Fedora GNOME — KDE Plasma and Sway/Waybar support `StatusNotifierItem` out of the box. `dbus-devel` enables FreeDesktop Secret Service key storage for optional cloud AI, `libnotify` enables desktop notifications, `poppler-utils` enables full PDF text/page-1 rendering, and optional `tesseract` enables local OCR fallback for image-only PDFs.)*

#### 2. Clone, build & install

```bash
git clone https://github.com/mikegofficial/filbert.git
cd filbert
./install.sh
```

This builds the optimized release workspace and installs:
- `~/.local/bin/filbert` (native desktop GUI & CLI)
- `~/.local/bin/filbert-daemon` (background watcher daemon + menu-bar indicator)
- `~/.local/bin/filbert-ai-worker` (isolated AI helper binary)
- `~/.local/bin/filbert-mcp` (offline stdio MCP server)
- Desktop launcher (**Filbert**), scalable SVG icon & AppStream metainfo
- `systemd --user` service (`filbert.service`) enabled and started automatically

#### 3. Check the background watcher

```bash
systemctl --user status filbert.service
filbert status
```

You can also run the UI directly without installing:

```bash
cargo run -p filbert-gui
```

## CLI Shortcuts

| Command | Action |
|---|---|
| `filbert` | Launch the native desktop UI |
| `filbert --view <PAGE>` | Open directly to `automations`, `activity`, `cleanup`, or `preferences` |
| `filbert list` | List watched folders (with `[.filbertignore]` markers) and automations |
| `filbert check` | Validate config, watched folder paths, and `.filbertignore` files |
| `filbert run` / `filbert run --dry-run` | Dry-run rules across watched folders without modifying files |
| `filbert run --apply` | Execute enabled rules once across watched folders |
| `filbert run --folder Downloads` | Scope a dry-run or `--apply` pass to a single watched folder |
| `filbert status` | Show live daemon status |
| `filbert --example FILE` | Launch Filbert with an example file fingerprinted into a reviewable Draft |
| `filbert --pause` / `--resume` | Pause or resume background watching |
| `filbert --stop` | Stop the background daemon |

## Keyboard & Mouse Shortcuts (GUI)

| Shortcut | Action |
|---|---|
| `/` | Focus the top command bar (describe a new automation) |
| `↑` / `↓` | Step through automations in the center list |
| `Ctrl+N` | New blank automation |
| `Ctrl+D` | Duplicate selected automation (staged paused) |
| `Ctrl+O` | Watch another folder |
| `Ctrl+R` | Run active automations now |
| `Ctrl+,` | Open Preferences & AI Setup |
| `Ctrl+W` | Close window (watcher stays active in top menu bar) |
| `Esc` | Close modal or return to Automations |
| Right-click row / folder | Quick context menu (Run Now, Duplicate, Copy JSON, `.filbertignore`, etc.) |

## Pattern Token Quick Reference

- **Match patterns (Conditions):** `{any}`, `{word}`, `{letters}`, `{digits}`, `{number}`, `{date}`, `{date:%Y-%m-%d}`, or custom capture `{?vendor:word}`, `{?id:digits}`, `{?inv_date:date}`.
- **Action templates (Rename / Sort / Notify):** `{name}`, `{ext}`, `{fullname}`, `{parent}`, `{kind}`, `{size}`, `{counter}`, `{counter:3}`, `{date_now:%Y-%m-%d}`, `{date_modified:%Y}`, `{date_modified:%m}`, `{date_added:%Y-%m}`, `{rule}`, `{folder}`, plus any custom capture (`{vendor}`).
- **Modifiers:** `|lower`, `|upper`, `|title`, `|trim`, `|slug`, `|max:N`, `|replace:old:new`.

## Optional MCP Server (`filbert-mcp`)

Prefer using your own agentic IDE or MCP client (Antigravity, Claude Desktop, Cursor, VS Code, Zed)? Filbert ships an optional, offline stdio MCP server binary (`~/.local/bin/filbert-mcp`) with zero GUI, network, TLS, keyring, or async runtime dependencies:

```json
{
  "mcpServers": {
    "filbert": {
      "command": "filbert-mcp"
    }
  }
}
```

It exposes 8 allowlisted tools (`get_status`, `list_folders`, `list_automations`, `get_folder_summary`, `get_rule_schema`, `validate_proposals`, `stage_rule`, and `get_activity`). All folder metadata and activity logs are redacted via `filbert-core::ai_privacy` (never exposing real filenames, contents, xattrs, or `/home/<user>` paths), no destructive/execution tools are exposed, and every staged automation is saved **disabled** for human review in Filbert.

## Fedora RPM Packaging

An RPM spec file is included at [`packaging/filbert.spec`](packaging/filbert.spec).

## License

**Filbert** is licensed under the **MIT License** — see [`LICENSE`](LICENSE).

---

<p align="center">Made with ❤️ using Gemini Helium Extra High in Antigravity CLI</p>
