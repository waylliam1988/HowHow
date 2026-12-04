English | [简体中文](README.zh-CN.md)

<p>
  <img src="howhow-logo.png" alt="HowHow" width="120">
</p>

# HowHow

HowHow is a personal, local-first coding assistant for Windows. Open it in a standalone desktop window or use the CLI with your browser. Both use the same Rust server and require no frontend build step at runtime.

It is built for working calmly with local models (including smaller ones like 12B). HowHow checks files before editing, asks before running unfamiliar commands by default, and supports Undo for each turn's file edits.

## Why I built this

- I wanted to use local models (`KoboldCpp`, `LM Studio`, `Ollama`, `llama-server`, etc.) on real code without sending projects to the cloud.
- Smaller local models sometimes lose track of context, pass slightly messy arguments, or try risky edits. Putting clear guardrails in the tool itself — read before edit, explicit command approval, automatic backups, and non-destructive context compaction — makes them much easier to work with day to day.
- I prefer simple setups: one Rust binary serving plain HTML, CSS, and browser ES modules directly from `ui/`. Edit a frontend file, refresh the page, and it's live.

## What it does

- **Works with local models**: Auto-detects common local model ports, reads reported context sizes, and exposes reasoning controls when the server advertises them. Supports OpenAI Chat Completions and Anthropic Messages endpoints, plus per-session model selection and multi-profile settings.
- **Safe file editing and per-run Undo**: The model can edit ranges it read or successfully wrote in the same turn. Deletion requires a read of the current version. Before touching a file, HowHow checks its version and saves a backup so you can undo an entire turn's file edits in one click — no Git required. Detected external changes require a fresh read and block automatic Undo for the affected turn.
- **Search project files**: `grep` uses regular expressions by default. Set `regex=false` to search for literal source text.
- **Command permissions and logs**: With the default permissions, you can deny a PowerShell command, allow it once, or remember that exact command for the session. You can also require approval every time or allow commands to run automatically. Long command previews show up to 2 KiB from the start and 6 KiB from the end. The retained log remains available through `read_output`. Stopping a run cleans up the process tree before releasing the project.
- **Flexible conversation flow**: Steer a running task mid-flight, queue follow-up messages, withdraw or restore drafts, attach files/images, reference project files with `@`, or fork a conversation from any finished reply. When a request exceeds the input budget, HowHow trims older tool results first and summarizes history if more space is needed. The original history remains available.
- **Built-in browser workbench**: Use the docked or floating right pane to browse project files, inspect diffs, review local Git changes, open interactive Windows ConPTY terminals, preview images/PDFs/spreadsheets/HTML, and inspect request timing and token stats.
- **Local data, easy export**: Everything lives in a local `data/` folder (`howhow.sqlite3`, backups, command logs, and attachments). A session ZIP contains that session's messages and the attachments referenced by those messages.

## Quick start

**Desktop**. Double-click `HowHow.exe` on Windows with Microsoft Edge WebView2 Runtime installed. Closing the window exits HowHow. See [desktop build instructions](DEVELOPMENT.md#windows-桌面版) to build the single executable from source.

**CLI**. On Windows with an installed Rust toolchain, run:

```powershell
cargo run
```

Open <http://127.0.0.1:47831> in your browser, pick a project folder, and connect a local model service.

### Portable folder

Copy `howhow.exe` and the `ui/` folder into any standalone directory (for example `D:\HowHow\`). Running `howhow.exe` from there automatically stores data in `D:\HowHow\data\`. When running via `cargo run`, data is stored in the repository's `data/` folder so `cargo clean` won't wipe it.

### Common options

| Option | Default | Description |
|---|---|---|
| `--port` | `47831` | Local HTTP port (`127.0.0.1`) |
| `--data-dir` | `data/` | Custom directory for SQLite history, backups, attachments, and logs |
| `--ui-dir` | `ui/` beside executable | Custom frontend asset directory |
| `--powershell` | PowerShell 7, fallback 5.1 | Pin a specific PowerShell executable path |

## Good to know

- **Windows only** for now (built around PowerShell, ConPTY, and Windows Job Objects).
- **Local network endpoints only by default**: Model connections are restricted to `localhost` or private LAN IPs. If you want to use a remote/cloud model, point it at a local or LAN proxy.
- **Undo covers file tools only**: Per-run Undo restores changes made by file tools (`write_file`, `edit`, `delete_file`). It does not undo arbitrary side effects from approved shell commands or interactive terminals.
- **Project instructions**: The root `AGENTS.md` is fixed for the conversation. HowHow saves scoped copies of nested rules as it checks directories and appends updates or removals after the tool results.
- **Personal project**: Built mainly for my own daily workflow and maintained at a relaxed pace.

## Development

For the repository layout, core architectural invariants, and the full test & type-check suite, see [DEVELOPMENT.md](DEVELOPMENT.md) (in Chinese).

License: [MIT](Cargo.toml). Bundled third-party static libraries and fonts keep their respective licenses under `ui/assets/`.
