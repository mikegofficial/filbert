# Filbert

A fast, native Linux (**Fedora Wayland / GTK4 / Libadwaita**) automated file organizer inspired by Noodlesoft's [Hazel](https://www.noodlesoft.com/) for macOS.

> **Note:** Filbert is an independent open-source Linux application and is not affiliated with, sponsored by, or endorsed by Noodlesoft, LLC.

## Screenshots

### Dark Mode (Fedora / Libadwaita)

![Filbert Dark Mode](docs/screenshots/main.png)

### Light Mode (Fedora / Libadwaita)

![Filbert Light Mode](docs/screenshots/light.png)

### Optional Privacy-First AI Rule Assistant

| Safety & Privacy Explainer | Mandatory Cloud Payload Preview | AI Assistant Preferences |
| :---: | :---: | :---: |
| ![Safety & Privacy Explainer](docs/screenshots/ai-explainer.png) | ![Cloud Payload Preview Gate](docs/screenshots/ai-preview.png) | ![AI Assistant Preferences](docs/screenshots/ai-preferences.png) |

## Why Filbert?

Filbert splits automation into two lightweight Rust binaries:
- **`filbert-daemon`** — Headless background watcher (`systemd --user` service) using Linux `inotify` + debouncing + periodic sweeps. Zero GTK/GUI dependencies, minimal memory footprint, and instant Unix-socket IPC (`$XDG_RUNTIME_DIR/filbert.sock`).
- **`filbert`** — Native GTK4 / Libadwaita desktop UI for managing watched folders, building rules, previewing matches, inspecting activity, configuring XDG Trash cleanup, and sweeping uninstalled app leftovers. (Also includes quick CLI flags like `--status`, `--pause`, `--resume`, `--run-now`, and `--preview`.)

## Features

- **Nested Rule Engine (`All` / `Any` / `None`)** — Match files on Name, Extension, Full Name, Kind, Size, Date Added/Modified/Accessed, Date Last Matched, XDG Tags, Comment, Source URL (`user.xdg.origin.url`), Text/PDF Contents (via `pdftotext` when installed), Hidden/Locked/Folder state, Subfile Count, or Shell Script exit code.
- **Hazel-Style Pattern Tokens & Custom Captures** — Clickable token chips right inside the Rule Editor (`{word}`, `{digits}`, `{number}`, `{date}`, `{any}`, `{?vendor:word}`, `{?id:digits}`, `{?inv_date:date}`). Reuse captured tokens in Rename, Sort into Subfolder, Tags, Comment, and Notification actions with modifiers like `|lower`, `|upper`, `|title`, `|slug`, `|max:N`, and `|replace:a:b`.
- **Rich Actions & Safe Collisions** — Move, Copy, Rename, Sort into Subfolder, Move to Trash (Freedesktop XDG Trash spec), Add/Remove XDG Tags, Set Comment, Archive/Unarchive (`.zip` / `.tar.gz`), Lock/Unlock, Run Shell Script (with `$FILBERT_FILE`, `$FILBERT_NAME`, `$FILBERT_DIR`, `$FILBERT_RULE`), Open With, Send Notification, Pause, Descend into Subfolders, Continue Matching, and Ignore. Includes SHA-256 identical-duplicate detection (`Move to Trash if identical duplicate`).
- **Live Dry-Run Preview & Validation** — Test any rule live inside the Rule Editor with per-condition `✓`/`✗` traces, extracted tokens, and rendered filename previews, or run a folder-wide dry-run before touching a single file. Invalid conditions and conflicting actions are flagged before saving.
- **Full Undo / Revert History** — Every move, rename, copy, archive, extraction, trash, tag, comment, and permission change is recorded in the Activity Log with one-click **Undo**.
- **Automatic XDG Trash Management** — Enforce max age (days) and/or max total size (oldest-first eviction) on `~/.local/share/Trash`, with dry-run preview and one-click empty.
- **Linux App Sweep** — Monitors installed Flatpaks, RPMs, and AppImages against a baseline snapshot, flags orphaned `~/.var/app/<id>` data and broken `.desktop` launchers, and lets you safely review and move selected leftovers to Trash (never auto-deletes).
- **Templates & Portability** — Includes 7 ready-made starter rules (Ignore Incomplete Downloads, Sort Images by Year/Month, Trash Old Installers, File Invoices & Receipts, Sort Videos, Auto-Extract Archives, Archive Stale Screenshots), plus JSON Import/Export and drag-and-drop folders onto the sidebar.
- **Optional Privacy-First AI Rule Assistant** — Describe rules in plain English or get folder organization suggestions using **local Ollama** (`gemma4:12b`, `qwen3.5:2b`), **local OpenAI-compatible servers** (`llama.cpp`, LM Studio, Jan — restricted to loopback), **Google Gemini API**, or **Anthropic Claude API**.
  - `filbert-daemon` has **zero** HTTP, TLS, or keyring dependencies and stays 100% offline.
  - Folder suggestions send **structural metadata only** (redacted filename shapes, counts, and size/age buckets — never file contents, real filenames, xattrs, or existing rules).
  - Every cloud call requires approving the **exact literal JSON payload** first; API keys are stored in **FreeDesktop Secret Service** (GNOME Keyring / Fedora 45+ `oo7-daemon` / KeePassXC) with an explicit session-only in-memory fallback and never written to `config.json`. *(Note: any app in the same unlocked desktop session can read Secret Service items — use a scoped API key or workspace spend limit.)*
  - Generated rules always start **disabled** with local dry-run match counts, forbid shell scripts / app launches / overwrites, enforce symlink-safe destination allowlists, and require explicit review & confirmation for any **Move to Trash** rule.

## Quick Install on Fedora (Wayland)

### 1. Install dependencies

```bash
sudo dnf install gtk4-devel libadwaita-devel dbus-devel cmake cargo rust gcc pkg-config libnotify poppler-utils
```

*(Note: `dbus-devel` enables FreeDesktop Secret Service key storage for the optional AI Assistant, `libnotify` enables desktop notifications, `poppler-utils` enables PDF text/metadata matching, and optional `tesseract` enables local OCR fallback for image-only/scanned PDFs such as rasterized shipping labels.)*

### 2. Clone, build & install

```bash
git clone https://github.com/mikegofficial/filbert.git
cd filbert
./install.sh
```

This builds both optimized release binaries and installs:
- `~/.local/bin/filbert` (desktop GUI & CLI)
- `~/.local/bin/filbert-daemon` (headless watcher daemon)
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
| `filbert --status` | Show live daemon status |
| `filbert --pause` / `--resume` | Pause or resume background watching |
| `filbert --run-now` | Trigger an immediate sweep of all watched folders |
| `filbert --preview ~/Downloads` | Dry-run rules against a watched folder |
| `filbert --stop` | Stop the background daemon |

## Keyboard Shortcuts (GUI)

| Shortcut | Action |
|---|---|
| `Ctrl+O` | Add watched folder |
| `Ctrl+N` | New rule in active folder |
| `Ctrl+R` | Run rules now |
| `Ctrl+,` | Open Preferences |

## Pattern Token Quick Reference

- **Match patterns (Conditions):** `{any}`, `{word}`, `{letters}`, `{digits}`, `{number}`, `{date}`, `{date:%Y-%m-%d}`, or custom capture `{?vendor:word}`, `{?id:digits}`, `{?inv_date:date}`.
- **Action templates (Rename / Sort / Notify):** `{name}`, `{ext}`, `{fullname}`, `{parent}`, `{kind}`, `{size}`, `{counter}`, `{counter:3}`, `{date_now:%Y-%m-%d}`, `{date_modified:%Y}`, `{date_modified:%m}`, `{date_added:%Y-%m}`, `{rule}`, `{folder}`, plus any custom capture (`{vendor}`).
- **Modifiers:** `|lower`, `|upper`, `|title`, `|trim`, `|slug`, `|max:N`, `|replace:old:new`.

## Optional MCP Server (`filbert-mcp`)

Prefer using your own agentic IDE or MCP client (Claude Desktop, Cursor, VS Code, Zed, Antigravity)? Filbert ships an optional, offline stdio MCP server binary (`~/.local/bin/filbert-mcp`) with zero network, TLS, keyring, or async runtime dependencies:

```json
{
  "mcpServers": {
    "filbert": {
      "command": "filbert-mcp"
    }
  }
}
```

It exposes 7 allowlisted tools (`get_status`, `list_folders`, `get_folder_summary`, `get_rule_schema`, `validate_proposals`, `stage_rule`, and `get_activity`). All folder metadata and activity logs are redacted via `filbert-core::ai_privacy` (never exposing real filenames, contents, xattrs, or `/home/<user>` paths), no destructive/execution tools are exposed, and every staged rule is saved **disabled** for human review in Filbert.

## Fedora RPM Packaging

An RPM spec file is included at [`packaging/filbert.spec`](packaging/filbert.spec).

## License

**Filbert** is licensed under the **MIT License** — see [`LICENSE`](LICENSE).

---

<p align="center">Made with ❤️ using Gemini Helium Extra High in Antigravity CLI</p>
