# HowHow 开发与维护备忘

这份文档面向开发和长期维护，只记录**目录地图、核心设计底线、以及测试运行方式**，避免重复搬运容易过时的细节清单。

---

## 1. 目录地图

### Rust 后端 (`src/`)

| 路径 | 职责 |
|---|---|
| `src/main.rs` / `src/application.rs` | 命令行参数、启动初始化、共享状态与项目独占锁 |
| `src/http/` | 路由装配、同源/Token/CSP 安全边界、会话 CRUD、SSE 增量补丁与 ZIP 导出 |
| `src/agent/` | 模型请求循环、流式接收、工具批执行、重复操作熔断与上下文维护 |
| `src/context/` | 模型上下文投影、token 预算/真实计数、长重复文本编码与 Checkpoint 压缩 |
| `src/files/` | 路径沙箱与 Windows 重解析点检查、原子写、工具实现（`glob`/`read_file`/`grep`/`edit` 等）与变更事务 |
| `src/edit.rs` / `src/run_backup.rs` | 三级确定性文本匹配（保真 BOM/CRLF）与无 Git 单轮文件备份/Undo |
| `src/shell.rs` / `src/approval.rs` / `src/managed_process.rs` | 非交互 PowerShell 执行、审批状态机、Windows Job 进程树清理与日志排空 |
| `src/terminal.rs` | 操作者交互式 ConPTY 终端（独立于模型命令审批） |
| `src/provider.rs` / `src/anthropic.rs` / `src/models.rs` | Chat Completions / Messages 协议适配、自动发现、思考档位能力探测与重试策略 |
| `src/experience/` | 多配置与权限预设、会话分叉及队列 |
| `src/git_changes.rs` / `src/attachments.rs` / `src/trajectory.rs` | 本地 Git 差异审阅、附件上传与 HTML 沙箱预览、请求轨迹与耗时/缓存统计 |
| `src/store.rs` / `src/session.rs` / `src/navigation.rs` | 常驻 SQLite 连接与按消息增量写库、会话状态机、侧栏工作区组织 |

### 原生前端 (`ui/`、`types/`、`tools/`)

- `ui/`：纯浏览器原生 ES Modules 与模块化 CSS，**零运行时打包**，改完直接刷新页面生效。
- `ui/assets/`：本地静态依赖（Marked、Shiki、xterm、数学渲染器、字体与对应许可证），运行时不访问外网 CDN。
- `ui/contracts.js` / `types/`：前后端接口契约与 JSDoc 类型声明。
- `tsconfig.json` / `tools/type-policy.mjs`：开发期强类型门禁（`checkJs` + `strict` + AST 级禁止显式/传递 `any` 与不安全断言）。

### 自动化测试 (`tests/`)

- `tests/frontend/*.test.mjs`：Node 原生前端单测与类型契约检查。
- `tests/*.py` & `tests/experience_cases/`：独立进程 HTTP 验收与 Playwright (Edge) 端到端回归测试。

---

## 2. 核心设计底线（改动时不要破坏）

1. **持久化先于副作用**：文件工具写项目前，必须先原子落盘 `.before` 备份并将 `Confirmation::Unknown` 写入 SQLite；崩溃重启绝不猜测或重放未确认操作。
2. 模型修改文件前须掌握本轮的当前版本。`read_file` 和上一批已确认的文件工具写入可以提供编辑范围。删除须实际读取当前版本。文件预览和历史 `read_output` 只供查看。
3. **命令精确许可仅存内存**：本会话允许的精确命令绑定项目、会话、脚本原文、规范 `cwd` 与解释器版本，不写入数据库，服务重启即失效。
4. **严格本地边界**：HTTP 中间件校验 `127.0.0.1` / `localhost` 的 `Host`、`Origin`、`Sec-Fetch-Site` 与随机 `X-HowHow-Token`；默认 CSP 限制 `img-src 'self' data: blob:`；HTML 预览走独立 `sandbox allow-scripts` 响应头；模型连接默认仅允许本机或局域网私有 IP。
5. **外部修改绝不硬覆盖**：单轮 Undo 前必须预检全部受影响路径；检测到外部改动即标记 `externally_modified` 并拒绝自动覆盖。
6. **长会话低放大**：已定稿消息体用 `Arc<Vec<Block>>` 共享，SQLite 按消息增量落盘，SSE 仅下发变动的消息与命令补丁；流式生成期间不写数据库。
7. **前端零构建 + 零 `any`**：保持 `ui/` 可被浏览器直接加载，同时所有自有 JS 必须通过 `npm run typecheck`（含 `tools/type-policy.mjs`）。
8. **上下文溢出恢复**。请求超过输入硬上限时才批量缩减旧工具回执。被后续文件操作覆盖的旧读取只要缩减后更短就可纳入。已成功写入的旧 `write_file` 和 `edit` 参数达到 4 KiB 时，模型请求用合法 JSON 占位，保留操作结果。若仍放不下，再生成检查点摘要。原始消息、参数及已留存的工具结果继续可读。
9. **项目指令可重放**：根目录 `AGENTS.md` 在会话首次运行时保存，分支继承快照。子目录规则的变动在成功检查相关目录后保存，投影在整批工具回执之后。重启和摘要后使用已保存的规则。

---

## 3. 本地运行与环境备忘

- **数据目录规则**：
  - 从 Cargo 构建目录（存在 `.cargo-lock`）运行 `cargo run` 时，默认使用仓库根目录下的 `data/`，避免被 `cargo clean` 清理；
  - 独立便携目录运行 `howhow.exe` 时，默认使用可执行文件同级的 `data/`；
  - 随时可用 `--data-dir <路径>` 显式覆盖。
- **Windows 重编译前**：先停止正在运行的 `howhow.exe`，否则可执行文件会被占用。
- **GNU 工具链备忘**：若本机使用 GNU 工具链（而非 MSVC），构建前可设置：

```powershell
$env:PATH = "$env:USERPROFILE\.cargo\bin;$env:USERPROFILE\.local\share\w64devkit\bin;$env:PATH"
$env:RUSTFLAGS = '-C link-self-contained=yes'
```

### Windows 桌面版

桌面入口位于 `desktop/`，与 CLI 共用服务和前端。用以下脚本生成 Windows x64 桌面版。Rust 工具链使用 `stable-x86_64-pc-windows-msvc`。

```powershell
.\tools\build-desktop.ps1
```

脚本依次查找 `-ToolsDir`、`$env:HOWHOW_TOOLS_DIR` 和仓库根目录下的 `desktop-build/`。便携目录需要包含一份 `llvm-mingw-*` 和 `sdk\xwin` 下的 `crt` 与 `sdk`。`desktop-build/` 已加入 Git 忽略列表。找不到便携目录时，脚本使用系统已安装的 Visual Studio C++ Build Tools 和 Windows SDK。Cargo 依赖已缓存时可以加 `-Offline`。

```powershell
.\tools\build-desktop.ps1 -Offline
```

默认输出为 `release/HowHow.exe`。用 `-OutputDir` 可直接更新日常使用的 EXE。更新前请关闭桌面版。

```powershell
.\tools\build-desktop.ps1 -Offline -OutputDir D:\HowHowApp
```

桌面 EXE 内嵌 `ui/` 并使用系统的 Microsoft Edge WebView2 Runtime。默认监听 `127.0.0.1:47831`，首次启动时在 EXE 同级创建 `data/`，其中保存会话、附件、命令输出和 WebView2 数据。目录不可写时会显示错误，可用 `--data-dir` 指定可写的位置。从 Cargo 构建目录运行时，默认使用源码根目录的 `data/`。`--ui-dir ui` 可在开发时直接加载磁盘前端。

如果旧版桌面数据在 `%LOCALAPPDATA%\HowHow`，退出旧版后可以将整个目录复制为新 EXE 同级的 `data/`，或用 `--data-dir` 显式指定原目录。若目标处已有数据，请先核对要接续哪一份历史，再复制。

Cargo 的中间文件放在 `target/`，也可以用 `CARGO_TARGET_DIR` 指定空目录做全量构建。

真实桌面验收需要交互式 Windows 桌面、WebView2、Python Playwright、`pywinauto` 和 `psutil`。在源码树之外只放一份 EXE 进行发布验收。

```powershell
python -X utf8 tests/desktop_acceptance.py path/to/HowHow.exe
```

---

## 4. 检查与测试命令

### 快速日常检查（改完代码建议跑）

```powershell
npm run typecheck
npm test
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

首次安装前端检查依赖：

```powershell
npm ci
```

### Python HTTP 与 Edge 浏览器回归

Python 仅用于验收测试，不是运行依赖；浏览器测试依赖已安装的 Python Playwright 与 Microsoft Edge，`native_picker.py` 还会用到 `pywin32` / `psutil` 并打开可见系统选择窗口。

> 测试脚本会各自启动独立 Rust 实例和临时项目目录，**不要同时运行占用同一测试端口的脚本**。

```powershell
python -X utf8 tests/acceptance.py
python -X utf8 tests/browser_acceptance.py
python -X utf8 tests/glob_acceptance.py --browser
python -X utf8 tests/mutation_acceptance.py
python -X utf8 tests/mutation_browser.py
python -X utf8 tests/shell_acceptance.py
python -X utf8 tests/shell_browser.py
python -X utf8 tests/sidebar_browser.py
python -X utf8 tests/experience_browser.py
python -X utf8 tests/native_picker.py
python -X utf8 tests/reliability_acceptance.py
python -X utf8 tests/read_progress_acceptance.py
python -X utf8 tests/full_experience_acceptance.py
python -X utf8 tests/navigation_browser.py
python -X utf8 tests/dock_browser.py
python -X utf8 tests/ui_regression_browser.py
```

CI 流程定义见 [.github/workflows/ci.yml](.github/workflows/ci.yml)。
