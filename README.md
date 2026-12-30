# Filbert

A fast, bespoke native Linux (**Fedora Wayland / GTK4 / Libadwaita**) automated file organizer inspired by Noodlesoft's [Hazel](https://www.noodlesoft.com/) for macOS, designed around calm, goal-first automations.

> **Note:** Filbert is an independent open-source Linux application and is not affiliated with, sponsored by, or endorsed by Noodlesoft, LLC.

## Screenshots

### Dark Mode — Goal-First Automations Canvas

![Filbert v2 Dark Mode](docs/screenshots/main.png)

### Light Mode — Calm Utility Aesthetic

![Filbert v2 Light Mode](docs/screenshots/light.png)

### Drop-an-Example Fingerprinting, Sentence Builder & Local AI

| Drop an Example File → Instant Draft | Natural-Language Sentence Builder & Live Preview | Appearance & Local-First AI Preferences |
| :---: | :---: | :---: |
| ![Drop-an-Example Inline Draft](docs/screenshots/draft-example.png) | ![Edit Automation Modal](docs/screenshots/editor.png) | ![Preferences and AI Setup](docs/screenshots/ai-preferences.png) |

## Architecture

Filbert keeps background file watching fast, minimal, and strictly offline by splitting responsibilities into focused Rust binaries:

- **`filbert`** — Bespoke native GTK4 desktop UI (single airy centered canvas with floating `Automations · Activity · Cleanup` switcher, Goal Composer, native drag-and-drop Example Dropzone, clickable natural-language Sentence Builder pills, and Light / Dark / System theme support). Also provides CLI helpers like `--example FILE`, `--status`, `--pause`, `--resume`, `--run-now`, and `--preview`.
- **`filbert-daemon`** — Headless background watcher (`systemd --user` service) using Linux `inotify` + debouncing + periodic sweeps. Zero GTK, HTTP, TLS, keyring, or async runtime dependencies.
- **`filbert-ai-worker`** — Isolated, short-lived helper binary spawned *only* on cache miss when an automation explicitly uses `AI Smart Match` or AI draft refinement. Defaults strictly to **local Ollama / localhost** (including page-1 PDF vision so shipping labels and receipts never leave your PC).
- **`filbert-mcp`** — Optional, 100% offline stdio MCP server for agentic IDEs (Antigravity, Claude Desktop, Cursor, VS Code, Zed).

## Features

- **Goal-First, Multi-Folder Automations** — Start with what you want tidy instead of duplicating rules per directory. Each top-level automation targets **All Watched Folders** or any subset of folders (`Downloads + Desktop`, etc.) with global drag-and-drop priority ordering. Existing v1 folder-scoped configs migrate losslessly to v2 on first load.
- **Drop-an-Example Local Fingerprinter** — Drag 1–3 sample files onto the Goal Composer (or launch `filbert --example ~/Downloads/label.pdf`) and Filbert inspects browser origin domain (`user.xdg.origin.url`), structured PDF metadata & page geometry (including **4×6 shipping label** detection via `pdfinfo` plus a built-in pure-Rust fallback), selectable PDF text / optional `tesseract` OCR, and filename patterns to synthesize a ready-to-review inline draft with live match counts.
- **Natural-Language Sentence Builder + Collapsible Power Mode** — Edit automations by clicking color-coded pills (`[Trash ▾] [PDFs ▾] that [PDF info: "eBay" ▾] [older than 24 hours ▾] in [Downloads + Desktop ▾] [+ Filter ▾]`), or expand **Advanced** for the full nested `All` / `Any` / `None` condition tree, Hazel-style capture tokens, and multi-step action stacks.
- **Optional Local-First `AI Smart Match`** — Classify messy real-world documents (e.g., rasterized eBay/UPS/USPS shipping labels or scanned receipts) with plain-English descriptions.
  - Runs **locally on Ollama by default** (supports page-1 PDF vision via `pdftoppm` when installed) and caches verdicts by **file SHA-256** so each file is classified at most once.
  - `filbert-daemon` and `filbert-mcp` have **zero** HTTP, TLS, keyring, or `tokio` dependencies — enforced automatically in CI.
  - Cloud APIs (Google Gemini / Anthropic Claude) require **explicit per-automation opt-in**, scrub PII (emails, tracking numbers, street addresses, amounts, `/home/<user>` paths), **never attach raw images**, and store keys in **FreeDesktop Secret Service** (GNOME Keyring / Fedora `oo7-daemon` / KeePassXC) rather than `config.json`.
  - AI-generated and dropped-example drafts always start disabled until you explicitly review and click **Enable Automation**.
- **Rich Conditions, Pattern Tokens & Actions** — Match on Name, Extension, Full Name, Kind, Size, Dates, XDG Tags, Comment, Source URL, PDF Info (`Title`, `Creator`, `Producer`, `4×6` label size), Text/PDF Contents, `AI Smart Match`, Hidden/Locked/Folder state, Subfile Count, or Shell Script exit code. Actions include Move, Copy, Rename, Sort into Subfolder, Move to Trash (Freedesktop XDG Trash spec), Tags, Comment, Archive/Unarchive (`.zip` / `.tar.gz`), Lock/Unlock, Shell Script, Open With, Notify, Pause, Descend, Continue Matching, and Ignore — with SHA-256 identical-duplicate detection.
- **Live Multi-Folder Preview & Full Undo** — Test any automation live across all scoped folders with per-condition `✓`/`✗` traces and live `✦ Test AI`, and revert any move, rename, copy, archive, extraction, trash, tag, comment, or permission change with one-click **Undo** in Activity.
- **XDG Trash Auto-Cleanup & Linux App Sweep** — Enforce Trash max age / max size with dry-run preview, and scan uninstalled Flatpaks, RPMs, and AppImages for orphaned config/cache folders (reviewable, never auto-deleted).

## Quick Install on Fedora (Wayland)

### 1. Install dependencies

```bash
sudo dnf install gtk4-devel libadwaita-devel dbus-devel cmake cargo rust gcc pkg-config libnotify poppler-utils
```

*(Note: `dbus-devel` enables FreeDesktop Secret Service key storage for optional cloud AI, `libnotify` enables desktop notifications, `poppler-utils` enables full PDF text/page-1 rendering, and optional `tesseract` enables local OCR fallback for image-only PDFs.)*

### 2. Clone, build & install

```bash
git clone https://github.com/mikegofficial/filbert.git
cd filbert
./install.sh
```

This builds the optimized release workspace and installs:
- `~/.local/bin/filbert` (desktop GUI & CLI)
- `~/.local/bin/filbert-daemon` (headless offline watcher daemon)
- `~/.local/bin/filbert-ai-worker` (isolated AI helper binary)
- `~/.local/bin/filbert-mcp` (offline stdio MCP server)
- Desktop launcher (**Filbert**), scalable SVG icon & AppStream metainfo
- `systemd --user` service (`filbert.service`) enabled and started automatically

### 3. Check the background watcher

```bash
systemctl --user status filbert.service
filbert --status
```

You can also run the UI directly without installing:

```bash
cargo run -p filbert-gui
```

## CLI Shortcuts

| Command | Action |
|---|---|
| `filbert` | Launch the GTK4 desktop UI |
| `filbert --example FILE` | Launch Filbert with an example file fingerprinted into an inline draft |
| `filbert --status` | Show live daemon status |
| `filbert --pause` / `--resume` | Pause or resume background watching |
| `filbert --run-now` | Trigger an immediate sweep of all watched folders |
| `filbert --preview ~/Downloads` | Dry-run automations against a watched folder |
| `filbert --stop` | Stop the background daemon |

## Keyboard Shortcuts (GUI)

| Shortcut | Action |
|---|---|
| `Ctrl+N` | New automation |
| `Ctrl+O` | Watch another folder |
| `Ctrl+R` | Run active automations now |
| `Ctrl+,` | Open Preferences & AI Setup |

## Pattern Token Quick Reference

- **Match patterns (Conditions):** `{any}`, `{word}`, `{letters}`, `{digits}`, `{number}`, `{date}`, `{date:%Y-%m-%d}`, or custom capture `{?vendor:word}`, `{?id:digits}`, `{?inv_date:date}`.
- **Action templates (Rename / Sort / Notify):** `{name}`, `{ext}`, `{fullname}`, `{parent}`, `{kind}`, `{size}`, `{counter}`, `{counter:3}`, `{date_now:%Y-%m-%d}`, `{date_modified:%Y}`, `{date_modified:%m}`, `{date_added:%Y-%m}`, `{rule}`, `{folder}`, plus any custom capture (`{vendor}`).
- **Modifiers:** `|lower`, `|upper`, `|title`, `|trim`, `|slug`, `|max:N`, `|replace:old:new`.

## Optional MCP Server (`filbert-mcp`)

Prefer using your own agentic IDE or MCP client (Antigravity, Claude Desktop, Cursor, VS Code, Zed)? Filbert ships an optional, offline stdio MCP server binary (`~/.local/bin/filbert-mcp`) with zero network, TLS, keyring, or async runtime dependencies:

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
