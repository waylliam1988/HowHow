//! Read the session's Git checkout and compare explicit Git revisions.
use crate::errors::ErrorCode;
use crate::{application::Application, errors, http::ApiResult};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    ffi::OsStr,
    io::ErrorKind,
    path::{Path as FsPath, PathBuf},
    process::Stdio,
    sync::Arc,
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    process::Command,
};

const MAX_DIFF: u64 = 12 * 1024 * 1024;
const MAX_UNTRACKED: usize = 200;
const MAX_FILE: u64 = 256 * 1024;

pub fn routes() -> Router<Arc<Application>> {
    Router::new()
        .route("/api/sessions/{id}/git", get(summary))
        .route("/api/sessions/{id}/git/diff", get(diff))
        .route("/api/sessions/{id}/git/commits", get(commits))
        .route("/api/sessions/{id}/git/context", get(context))
}

struct Output {
    code: Option<i32>,
    bytes: Vec<u8>,
    error: Vec<u8>,
}

impl Output {
    fn ok(&self) -> bool {
        self.code == Some(0)
    }
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes)
            .trim_end_matches(['\r', '\n'])
            .to_owned()
    }
    fn checked(self) -> anyhow::Result<Self> {
        if !self.ok() {
            return Err(errors::error(
                ErrorCode::GitReadFailed,
                String::from_utf8_lossy(&self.error).trim(),
            ));
        }
        Ok(self)
    }
}

async fn pipe(reader: impl AsyncRead + Unpin, limit: u64) -> anyhow::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes).await?;
    crate::errors::require(
        bytes.len() as u64 <= limit,
        ErrorCode::GitDiffTooLarge,
        "Git 输出超过显示上限",
    )?;
    Ok(bytes)
}

async fn git(root: &FsPath, args: &[&str]) -> anyhow::Result<Output> {
    let mut command = Command::new("git");
    command
        .current_dir(root)
        .args(["--no-pager", "--no-optional-locks"])
        .env("LC_ALL", "C")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env_remove("GIT_EXTERNAL_DIFF")
        .env_remove("GIT_CONFIG")
        .env_remove("GIT_DIFF_OPTS")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, _) in std::env::vars_os() {
        if [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        ]
        .iter()
        .any(|name| key.eq_ignore_ascii_case(OsStr::new(name)))
        {
            command.env_remove(key);
        }
    }
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let mut child = command.args(args).spawn().map_err(|error| {
        if error.kind() == ErrorKind::NotFound {
            errors::error(ErrorCode::GitUnavailable, "未找到 Git")
        } else {
            error.into()
        }
    })?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    let (bytes, error, status) = tokio::time::timeout(Duration::from_secs(12), async {
        tokio::try_join!(pipe(stdout, MAX_DIFF), pipe(stderr, 32 * 1024), async {
            Ok(child.wait().await?)
        })
    })
    .await
    .map_err(|_| errors::error(ErrorCode::GitReadFailed, "读取 Git 数据超时"))??;
    Ok(Output {
        code: status.code(),
        bytes,
        error,
    })
}

#[derive(Serialize)]
struct Branch {
    name: String,
    reference: String,
}

struct Checkout {
    root: PathBuf,
    project_prefix: String,
    head: Option<String>,
    branch: Option<String>,
    default_base: Option<String>,
}

async fn checkout(project: &FsPath) -> anyhow::Result<Option<Checkout>> {
    let root = git(project, &["rev-parse", "--show-toplevel"]).await?;
    if !root.ok() {
        if String::from_utf8_lossy(&root.error).contains("not a git repository") {
            return Ok(None);
        }
        root.checked()?;
        unreachable!();
    }
    let project_prefix = git(project, &["rev-parse", "--show-prefix"])
        .await?
        .checked()?
        .text();
    let root = tokio::fs::canonicalize(PathBuf::from(root.text())).await?;
    let head = git(&root, &["rev-parse", "--verify", "HEAD"]).await?;
    let branch = git(&root, &["symbolic-ref", "--quiet", "--short", "HEAD"]).await?;
    let remotes = git(&root, &["remote"]).await?.checked()?.text();
    let mut default_base = None;
    for remote in remotes.lines() {
        let reference = format!("refs/remotes/{remote}/HEAD");
        let target = git(&root, &["symbolic-ref", "--quiet", &reference]).await?;
        if target.ok()
            && git(&root, &["merge-base", "HEAD", &target.text()])
                .await?
                .ok()
        {
            default_base = Some(target.text());
            break;
        }
    }
    Ok(Some(Checkout {
        root,
        project_prefix,
        head: head.ok().then(|| head.text()),
        branch: branch.ok().then(|| branch.text()),
        default_base,
    }))
}

#[derive(Clone, Copy, Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Scope {
    #[default]
    Branch,
    Uncommitted,
    Unstaged,
    Staged,
}

#[derive(Default, Deserialize)]
struct Comparison {
    #[serde(default)]
    scope: Scope,
    base: Option<String>,
    first: Option<String>,
    last: Option<String>,
}

async fn comparison(checkout: &Checkout, query: &Comparison) -> anyhow::Result<Vec<String>> {
    let root = &checkout.root;
    let base = match query.scope {
        Scope::Unstaged => return Ok(Vec::new()),
        Scope::Uncommitted | Scope::Staged => match &checkout.head {
            Some(head) => head.clone(),
            None => git(root, &["hash-object", "-t", "tree", "--stdin"])
                .await?
                .checked()?
                .text(),
        },
        Scope::Branch => {
            let reference = query
                .base
                .as_ref()
                .or(checkout.default_base.as_ref())
                .ok_or_else(|| errors::error(ErrorCode::GitBaseMissing, "请选择基准分支"))?;
            crate::errors::require(
                reference.starts_with("refs/heads/") || reference.starts_with("refs/remotes/"),
                ErrorCode::InvalidGitBase,
                "基准必须是本地分支或远程跟踪分支",
            )?;
            crate::errors::require(
                git(root, &["check-ref-format", reference]).await?.ok(),
                ErrorCode::InvalidGitBase,
                "基准分支名称无效",
            )?;
            let object = git(root, &["show-ref", "--verify", "--hash", "--", reference]).await?;
            crate::errors::require(
                object.ok(),
                ErrorCode::GitBaseMissing,
                "所选基准分支已不存在",
            )?;
            let ancestor = git(root, &["merge-base", "HEAD", &object.text()]).await?;
            crate::errors::require(
                ancestor.ok(),
                ErrorCode::GitBaseMissing,
                "当前分支与基准分支没有共同历史",
            )?;
            ancestor.text()
        }
    };
    let mut revisions = Vec::new();
    if query.scope == Scope::Staged {
        revisions.push("--cached".into());
    }
    revisions.push(base);
    if query.scope == Scope::Branch && (query.first.is_some() || query.last.is_some()) {
        let history = branch_history(&checkout.root, &revisions[0]).await?;
        let offset = |id: Option<&str>| {
            history
                .iter()
                .position(|commit| Some(commit.id.as_str()) == id)
        };
        let (Some(first), Some(last)) = (
            offset(query.first.as_deref()),
            offset(query.last.as_deref()),
        ) else {
            return Err(errors::error(
                ErrorCode::GitCommitsMissing,
                "提交不在此分支的比较范围内",
            ));
        };
        crate::errors::require(
            first <= last,
            ErrorCode::InvalidGitCommits,
            "提交范围顺序无效",
        )?;
        let parent = git(
            root,
            &["rev-parse", "--verify", &format!("{}^", history[first].id)],
        )
        .await?
        .checked()?
        .text();
        revisions = vec![parent, history[last].id.clone()];
    }
    Ok(revisions)
}

#[derive(Serialize)]
struct Commit {
    id: String,
    subject: String,
}

async fn branch_history(root: &FsPath, base: &str) -> anyhow::Result<Vec<Commit>> {
    let range = format!("{base}..HEAD");
    let history = git(
        root,
        &[
            "log",
            "--first-parent",
            "--reverse",
            "--max-count=150",
            "--format=%H%x00%s",
            &range,
            "--",
        ],
    )
    .await?
    .checked()?
    .text();
    Ok(history
        .lines()
        .filter_map(|line| {
            let (id, subject) = line.split_once('\0')?;
            Some(Commit {
                id: id.to_owned(),
                subject: subject.to_owned(),
            })
        })
        .collect())
}

async fn commits(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Query(query): Query<Comparison>,
) -> ApiResult {
    let project = app.session(&id).await?.owner.lock().await.project.clone();
    let checkout = checkout(&project)
        .await?
        .ok_or_else(|| errors::error(ErrorCode::GitNotCheckout, "当前工作目录不在 Git 仓库中"))?;
    let revisions = comparison(
        &checkout,
        &Comparison {
            scope: Scope::Branch,
            base: query.base,
            ..Default::default()
        },
    )
    .await?;
    Ok(Json(
        json!({"commits":branch_history(&checkout.root, &revisions[0]).await?}),
    ))
}

async fn diff_args(
    root: &FsPath,
    revisions: &[String],
    with_patch: bool,
) -> anyhow::Result<Vec<String>> {
    let config = git(
        root,
        &[
            "config",
            "--name-only",
            "--get-regexp",
            r"^filter\..*\.(clean|process|required)$",
        ],
    )
    .await?;
    if !config.ok() && config.code != Some(1) {
        config.checked()?;
        return Ok(Vec::new());
    }
    let mut args = Vec::new();
    for key in config.text().lines() {
        let replacement = if key.ends_with(".required") {
            "false"
        } else {
            ""
        };
        args.extend(["-c".to_owned(), format!("{key}={replacement}")]);
    }
    args.extend(
        [
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--ignore-submodules=dirty",
            "--submodule=short",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            "--find-renames",
            "--full-index",
            "--numstat",
            "-z",
        ]
        .map(String::from),
    );
    if with_patch {
        args.push("--patch".into());
    }
    args.extend_from_slice(revisions);
    args.push("--".into());
    Ok(args)
}

#[derive(Serialize)]
struct Change {
    path: String,
    old_path: Option<String>,
    added: u64,
    removed: u64,
    kind: &'static str,
    patch: String,
    layer: &'static str,
}

fn parse_stats(bytes: &[u8]) -> anyhow::Result<Vec<Change>> {
    let mut records = bytes.split(|byte| *byte == 0);
    let mut changes = Vec::new();
    while let Some(record) = records.next().filter(|entry| !entry.is_empty()) {
        let record = std::str::from_utf8(record)?;
        let mut fields = record.splitn(3, '\t');
        let added = fields.next().unwrap_or_default();
        let removed = fields.next().unwrap_or_default();
        let path = fields
            .next()
            .ok_or_else(|| errors::error(ErrorCode::GitReadFailed, "无法读取 Git 文件统计"))?;
        let rename = path.is_empty();
        let (path, old_path) = if rename {
            let old = std::str::from_utf8(records.next().unwrap_or_default())?;
            let new = std::str::from_utf8(records.next().unwrap_or_default())?;
            (new, Some(old.to_owned()))
        } else {
            (path, None)
        };
        changes.push(Change {
            path: path.to_owned(),
            old_path,
            added: added.parse().unwrap_or(0),
            removed: removed.parse().unwrap_or(0),
            kind: if added == "-" {
                "binary"
            } else if rename {
                "renamed"
            } else {
                "modified"
            },
            patch: String::new(),
            layer: layer(path),
        });
    }
    Ok(changes)
}

fn attach_patches(changes: &mut [Change], patch: &str) -> anyhow::Result<()> {
    crate::errors::require(
        patch.starts_with("diff --git "),
        ErrorCode::GitReadFailed,
        "缺少 Git 补丁文件头",
    )?;
    // Git prefixes hunk lines. An unprefixed "diff --git" starts a file section.
    let mut boundaries = patch
        .match_indices("\ndiff --git ")
        .map(|(index, _)| index + 1)
        .chain(std::iter::once(patch.len()))
        .peekable();
    let mut start = 0;
    let mut end = boundaries.next().unwrap_or(patch.len());
    for change in changes {
        let (header, body) = patch[start..end].split_once('\n').unwrap_or_default();
        let mut mode = body.lines().next().unwrap_or_default();
        if mode.starts_with("deleted file mode ")
            && let Some(&next_end) = boundaries.peek()
        {
            let (next_header, next_body) =
                patch[end..next_end].split_once('\n').unwrap_or_default();
            if next_header == header && next_body.starts_with("new file mode ") {
                // A file type change is one numstat record but two patch sections.
                end = next_end;
                mode = "";
                boundaries.next();
            }
        }
        crate::errors::require(
            !header.is_empty(),
            ErrorCode::GitReadFailed,
            "无法匹配 Git 文件统计与补丁",
        )?;
        if change.kind == "modified" {
            if mode.starts_with("new file mode ") {
                change.kind = "added";
            } else if mode.starts_with("deleted file mode ") {
                change.kind = "deleted";
            }
        }
        let section_end = if end < patch.len() { end - 1 } else { end };
        change.patch = patch[start..section_end].to_owned();
        start = end;
        end = boundaries.next().unwrap_or(patch.len());
    }
    crate::errors::require(
        start == patch.len(),
        ErrorCode::GitReadFailed,
        "无法匹配 Git 文件统计与补丁",
    )
}

async fn untracked(checkout: &Checkout, with_patch: bool) -> anyhow::Result<(Vec<Change>, usize)> {
    let listed = git(
        &checkout.root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )
    .await?
    .checked()?;
    let paths = listed
        .bytes
        .split(|byte| *byte == 0)
        // Git lists an untracked nested repository as a directory ending in '/'.
        .filter(|path| !path.is_empty() && !path.ends_with(b"/"));
    let mut omitted = 0;
    let mut changes = Vec::new();
    let mut remaining = MAX_DIFF as usize;
    for (index, raw) in paths.enumerate() {
        if index >= MAX_UNTRACKED || remaining == 0 {
            omitted += 1;
            continue;
        }
        let path = std::str::from_utf8(raw)?;
        let content = match crate::files::resolve_path(&checkout.root, path) {
            Ok(file) => tokio::fs::File::open(file).await.ok(),
            Err(_) => None,
        };
        let mut change = Change {
            path: path.to_owned(),
            old_path: None,
            added: 0,
            removed: 0,
            kind: "binary",
            patch: String::new(),
            layer: layer(path),
        };
        if let Some(file) = content {
            let bytes = pipe(file, MAX_FILE).await.ok();
            if let Some(text) = bytes
                .as_deref()
                .and_then(|bytes| std::str::from_utf8(bytes).ok())
                .filter(|text| !text.contains('\0'))
            {
                let diff = similar::TextDiff::from_lines("", text);
                change.kind = "untracked";
                change.added = text.lines().count() as u64;
                if with_patch {
                    change.patch = diff
                        .unified_diff()
                        .header("/dev/null", &format!("b/{path}"))
                        .to_string();
                    remaining = remaining.saturating_sub(change.patch.len());
                }
            }
        }
        changes.push(change);
    }
    Ok((changes, omitted))
}

async fn read(
    checkout: &Checkout,
    query: &Comparison,
    with_patch: bool,
) -> anyhow::Result<(Vec<Change>, usize)> {
    let revisions = comparison(checkout, query).await?;
    let args = diff_args(&checkout.root, &revisions, with_patch).await?;
    let args: Vec<_> = args.iter().map(String::as_str).collect();
    let output = git(&checkout.root, &args).await?.checked()?;
    let (stats, patch) = if with_patch {
        match output.bytes.windows(2).position(|bytes| bytes == b"\0\0") {
            Some(split) => (&output.bytes[..split], &output.bytes[split + 2..]),
            None => (output.bytes.as_slice(), &[][..]),
        }
    } else {
        (output.bytes.as_slice(), &[][..])
    };
    let mut changes = parse_stats(stats)?;
    if with_patch && !changes.is_empty() {
        attach_patches(&mut changes, &String::from_utf8_lossy(patch))?;
    }
    let mut omitted = 0;
    if query.scope != Scope::Staged && query.first.is_none() {
        let (files, count) = untracked(checkout, with_patch).await?;
        changes.extend(files);
        omitted = count;
    }
    if with_patch && !changes.is_empty() {
        let end = revisions.last().filter(|_| query.first.is_some());
        let mut args = vec!["check-attr", "-z"];
        let source = end.map(|id| format!("--source={id}"));
        if let Some(source) = &source {
            args.push(source);
        } else if query.scope == Scope::Staged {
            args.push("--cached");
        }
        args.extend(["dsh-review-layer", "linguist-generated", "--"]);
        for chunk in changes.chunks_mut(24) {
            let mut query = args.clone();
            query.extend(chunk.iter().map(|file| file.path.as_str()));
            let attributes = git(&checkout.root, &query).await?;
            if !attributes.ok() {
                continue;
            }
            let fields: Vec<_> = attributes.bytes.split(|value| *value == 0).collect();
            let (pairs, _) = fields.as_chunks::<6>();
            for (file, pair) in chunk.iter_mut().zip(pairs) {
                file.layer = match (pair[2], pair[5]) {
                    (b"test", _) => "test",
                    (b"interface", _) => "interface",
                    (b"implementation", _) => "implementation",
                    (_, b"set" | b"true") => "test",
                    _ => file.layer,
                };
            }
        }
    }
    Ok((changes, omitted))
}

fn layer(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    if lower.split('/').any(|part| {
        matches!(
            part,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "locale" | "locales" | "snapshots"
        )
    }) || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("_test.go")
        || name.starts_with("test_")
        || name.ends_with("_test.py")
        || name.ends_with(".snap")
        || matches!(
            name,
            "cargo.lock" | "package-lock.json" | "pnpm-lock.yaml" | "yarn.lock"
        )
    {
        "test"
    } else if name.ends_with(".d.ts")
        || [".h", ".hpp", ".pyi", ".proto", ".graphql"]
            .iter()
            .any(|suffix| name.ends_with(suffix))
        || matches!(
            name,
            "package.json"
                | "cargo.toml"
                | "pyproject.toml"
                | "go.mod"
                | "openapi.yaml"
                | "openapi.json"
        )
    {
        "interface"
    } else {
        "implementation"
    }
}

#[derive(Deserialize)]
struct Context {
    #[serde(flatten)]
    comparison: Comparison,
    path: String,
    version: String,
    line: usize,
    limit: usize,
}

fn patch_version(patch: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(patch.as_bytes()))
}

async fn context(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Query(query): Query<Context>,
) -> ApiResult {
    crate::errors::require(
        query.line > 0 && query.limit > 0 && query.limit <= 20,
        ErrorCode::InvalidGitContext,
        "行范围无效",
    )?;
    let project = app.session(&id).await?.owner.lock().await.project.clone();
    let checkout = checkout(&project)
        .await?
        .ok_or_else(|| errors::error(ErrorCode::GitNotCheckout, "当前工作目录不在 Git 仓库中"))?;
    let revisions = comparison(&checkout, &query.comparison).await?;
    let (files, _) = read(&checkout, &query.comparison, true).await?;
    let Some(file) = files
        .iter()
        .find(|file| file.path == query.path && patch_version(&file.patch) == query.version)
    else {
        return Err(errors::error(ErrorCode::GitChanged, "文件已变更，请刷新后再展开").into());
    };
    crate::errors::require(
        !matches!(file.kind, "binary" | "deleted"),
        ErrorCode::InvalidGitContext,
        "此文件没有可读的新版本",
    )?;
    let bytes = if query.comparison.scope == Scope::Staged || query.comparison.first.is_some() {
        let reference = if query.comparison.scope == Scope::Staged {
            ""
        } else {
            revisions.last().map(String::as_str).unwrap_or_default()
        };
        git(
            &checkout.root,
            &["cat-file", "blob", &format!("{reference}:{}", query.path)],
        )
        .await?
        .checked()?
        .bytes
    } else {
        let path = crate::files::resolve_path(&checkout.root, &query.path)?;
        let data = pipe(tokio::fs::File::open(path).await?, MAX_DIFF).await?;
        let (latest, _) = read(&checkout, &query.comparison, true).await?;
        crate::errors::require(
            latest
                .iter()
                .any(|file| file.path == query.path && patch_version(&file.patch) == query.version),
            ErrorCode::GitChanged,
            "文件已变更，请刷新后再展开",
        )?;
        data
    };
    let text = std::str::from_utf8(&bytes)?;
    let lines = text
        .lines()
        .skip(query.line - 1)
        .take(query.limit)
        .collect::<Vec<_>>();
    Ok(Json(json!({"lines":lines})))
}

async fn summary(State(app): State<Arc<Application>>, Path(id): Path<String>) -> ApiResult {
    let handle = app.session(&id).await?;
    let project = handle.owner.lock().await.project.clone();
    let checkout = match checkout(&project).await {
        Ok(Some(checkout)) => checkout,
        Ok(None) => return Ok(Json(json!({"kind":"none"}))),
        Err(error) => {
            return Ok(Json(
                json!({"kind":"unavailable","message":error.to_string()}),
            ));
        }
    };
    let refs = git(
        &checkout.root,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname)",
            "refs/remotes/",
            "refs/heads/",
        ],
    )
    .await?
    .checked()?;
    let mut branches: Vec<_> = refs
        .text()
        .lines()
        .filter(|name| !name.ends_with("/HEAD") && Some(*name) != checkout.default_base.as_deref())
        .filter_map(|reference| {
            let name = reference
                .strip_prefix("refs/heads/")
                .or_else(|| reference.strip_prefix("refs/remotes/"))?;
            (Some(name) != checkout.branch.as_deref()).then(|| Branch {
                name: name.to_owned(),
                reference: reference.to_owned(),
            })
        })
        .collect();
    branches.sort_by_key(|branch| !branch.reference.starts_with("refs/remotes/"));
    let scope = if checkout.default_base.is_some() {
        Scope::Branch
    } else {
        Scope::Uncommitted
    };
    let changes = read(
        &checkout,
        &Comparison {
            scope,
            ..Default::default()
        },
        false,
    )
    .await
    .ok();
    let counts = changes.map(|(files, omitted)| {
        json!({
            "files":files.len()+omitted,
            "added":files.iter().map(|file| file.added).sum::<u64>(),
            "removed":files.iter().map(|file| file.removed).sum::<u64>(),
        })
    });
    Ok(Json(
        json!({"kind":"ready","branch":checkout.branch,"head":checkout.head,"default_base":checkout.default_base,
        "project_prefix":checkout.project_prefix,"branches":branches,"counts":counts}),
    ))
}

async fn diff(
    State(app): State<Arc<Application>>,
    Path(id): Path<String>,
    Query(query): Query<Comparison>,
) -> ApiResult {
    let handle = app.session(&id).await?;
    let project = handle.owner.lock().await.project.clone();
    let checkout = checkout(&project)
        .await?
        .ok_or_else(|| errors::error(ErrorCode::GitNotCheckout, "当前工作目录不在 Git 仓库中"))?;
    let (files, omitted) = read(&checkout, &query, true).await?;
    let files: Vec<_> = files
        .iter()
        .map(|file| {
            let mut output = json!(file);
            output["version"] = json!(patch_version(&file.patch));
            output
        })
        .collect();
    Ok(Json(json!({"files":files,"omitted":omitted})))
}
