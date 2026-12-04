//! Startup, shared resources, and the project exclusivity gate.
use crate::errors::ErrorCode;

use crate::{provider, session, shell, store};
use anyhow::Context;
use clap::Parser;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, RwLock};

#[derive(Parser)]
#[command(version, about)]
pub struct Options {
    #[arg(long, hide = true, value_parser = parse_picker)]
    pub native_picker: Option<crate::directories::Kind>,
    #[arg(long, hide = true, default_value = "")]
    pub picker_initial: String,
    #[arg(long, default_value_t = 47831)]
    pub port: u16,
    #[arg(long)]
    pub ui_dir: Option<PathBuf>,
    #[arg(
        long,
        help = "用户数据目录，Cargo 构建默认使用源码目录的 data，便携版默认使用程序同级的 data"
    )]
    pub data_dir: Option<PathBuf>,
    #[arg(long)]
    pub powershell: Option<PathBuf>,
}

pub struct Application {
    pub port: u16,
    pub ui_dir: PathBuf,
    pub data_dir: PathBuf,
    pub backup_dir: PathBuf,
    pub output_dir: PathBuf,
    pub shell: shell::ShellSpec,
    pub shutdown: tokio_util::sync::CancellationToken,
    pub token: String,
    pub client: reqwest::Client,
    pub store: store::Store,
    pub sessions: RwLock<HashMap<session::SessionId, Arc<session::SessionHandle>>>,
    pub session_updates: tokio::sync::broadcast::Sender<()>,
    pub navigation: Mutex<crate::navigation::Navigation>,
    pub projects: Mutex<HashMap<PathBuf, session::RunId>>,
    pub connection: RwLock<Option<provider::Connection>>,
    pub picker: Mutex<crate::directories::Picker>,
    pub html_previews: Mutex<crate::attachments::HtmlPreviews>,
    pub terminals: crate::terminal::Registry,
    run_owners: RwLock<HashMap<String, session::SessionId>>,
    command_owners: RwLock<HashMap<String, session::SessionId>>,
    _data_lock: std::fs::File,
}

fn default_data_dir(install_dir: &Path, source_dir: &Path) -> anyhow::Result<PathBuf> {
    let portable = install_dir.join("data");
    // Cargo creates this marker in the profile directory, including custom target directories.
    if !install_dir.join(".cargo-lock").try_exists()? {
        return Ok(portable);
    }
    let development = source_dir.join("data");
    anyhow::ensure!(
        !portable.join("howhow.sqlite3").try_exists()?,
        "构建目录中已有 HowHow 数据：{}。请先将整个数据目录移到构建目录之外，再用 --data-dir 指定新位置。默认数据目录为 {}",
        portable.display(),
        development.display()
    );
    Ok(development)
}

#[cfg(test)]
#[test]
fn default_data_dir_keeps_cargo_data_outside_the_build_directory() -> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let source = temp.path().join("source");
    let profile = temp.path().join("custom-target").join("release");
    std::fs::create_dir_all(&profile)?;
    assert_eq!(default_data_dir(&profile, &source)?, profile.join("data"));

    std::fs::write(profile.join(".cargo-lock"), [])?;
    assert_eq!(default_data_dir(&profile, &source)?, source.join("data"));

    std::fs::create_dir(profile.join("data"))?;
    std::fs::write(profile.join("data/howhow.sqlite3"), [])?;
    assert!(default_data_dir(&profile, &source).is_err());
    Ok(())
}

impl Application {
    pub async fn open(options: Options) -> anyhow::Result<Arc<Self>> {
        let executable = std::env::current_exe()?;
        let install_dir = executable.parent().context("无法确定 HowHow 程序目录")?;
        let source_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let beside_executable = install_dir.join("ui");
        let ui = options
            .ui_dir
            .or_else(|| beside_executable.is_dir().then_some(beside_executable))
            .unwrap_or_else(|| source_dir.join("ui"));
        let ui_dir = ui.canonicalize()?;
        anyhow::ensure!(ui_dir.join("index.html").is_file(), "ui/index.html 缺失");
        let data = match options.data_dir {
            Some(path) => path,
            None => default_data_dir(install_dir, source_dir)?,
        };
        let data_error = || {
            format!(
                "无法打开 HowHow 数据目录 {}。请选择可写目录，或使用 --data-dir 指定位置",
                data.display()
            )
        };
        tokio::fs::create_dir_all(&data)
            .await
            .with_context(data_error)?;
        let data_dir = data.canonicalize().with_context(data_error)?;
        let data_lock = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(data_dir.join("howhow.lock"))
            .with_context(data_error)?;
        match data_lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                anyhow::bail!("HowHow 已经在使用此数据目录：{}", data_dir.display());
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(error).with_context(data_error),
        }
        let backup_dir = data_dir.join("backups");
        let output_dir = data_dir.join("outputs");
        let shell = shell::resolve_powershell(options.powershell.as_deref()).await?;
        let database = data_dir.join("howhow.sqlite3");
        let store = store::Store::open(&database)
            .await
            .with_context(data_error)?;
        let mut sessions = HashMap::new();
        let saved_sessions = store.load().await?;
        let sources: HashMap<_, _> = saved_sessions
            .iter()
            .map(|session| (&session.id, session))
            .collect();
        let legacy_boundaries: HashMap<_, _> = saved_sessions
            .iter()
            .filter_map(|child| {
                let origin = child.experience.origin.as_ref()?;
                if origin.inherited_through.is_some() {
                    return None;
                }
                let source = sources.get(&origin.session_id)?;
                let index = source
                    .messages
                    .iter()
                    .position(|message| message.id == origin.message_id)?;
                let inherited = child.messages.get(index)?;
                (inherited.role == session::Role::Assistant
                    && inherited.finish_reason.as_deref() == Some("stop"))
                .then(|| (child.id.clone(), inherited.id.clone()))
            })
            .collect();
        for mut session in saved_sessions {
            if let Some(id) = legacy_boundaries.get(&session.id)
                && let Some(origin) = &mut session.experience.origin
            {
                origin.inherited_through = Some(id.clone());
            }
            let had_pending = session.experience.queue.iter().any(|item| {
                matches!(
                    item.state,
                    crate::experience::QueueState::Pending | crate::experience::QueueState::Sending
                )
            });
            crate::experience::hold_queue(&mut session, "服务已重启；原文保留，需手动继续");
            if let Some(run_id) = session.active_run().map(|run| run.id.clone()) {
                session.finish(
                    &run_id,
                    session::RunOutcome::Interrupted,
                    Some(anyhow::anyhow!("服务已重启；未继续或重放操作。")),
                );
                store.save(&session).await?;
            }
            if had_pending {
                store.save(&session).await?;
            }
            sessions.insert(
                session.id.clone(),
                Arc::new(session::SessionHandle::new(session)),
            );
        }
        let connection = store
            .preference("connection")
            .await?
            .map(|value| serde_json::from_str(&value))
            .transpose()?;
        let mut navigation: crate::navigation::Navigation = store
            .preference("navigation")
            .await?
            .map(|value| serde_json::from_str(&value))
            .transpose()?
            .unwrap_or_default();
        if navigation.version == 0 {
            for handle in sessions.values() {
                navigation.register(handle.owner.lock().await.project.clone());
            }
            navigation.version = 1;
            store
                .save_preference("navigation", &serde_json::to_string(&navigation)?)
                .await?;
        }
        let mut run_owners = HashMap::new();
        let mut command_owners = HashMap::new();
        for handle in sessions.values() {
            let owner = handle.owner.lock().await;
            for run in &owner.runs {
                run_owners.insert(run.id.0.clone(), owner.id.clone());
            }
            for command in &owner.commands {
                command_owners.insert(command.id.0.clone(), owner.id.clone());
            }
        }
        Ok(Arc::new(Self {
            port: options.port,
            ui_dir,
            data_dir,
            backup_dir,
            output_dir,
            shell,
            shutdown: tokio_util::sync::CancellationToken::new(),
            token: uuid::Uuid::new_v4().to_string(),
            client: reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            store,
            sessions: RwLock::new(sessions),
            session_updates: tokio::sync::broadcast::channel(16).0,
            navigation: Mutex::new(navigation),
            projects: Mutex::new(HashMap::new()),
            connection: RwLock::new(connection),
            picker: Mutex::new(crate::directories::Picker::default()),
            html_previews: Mutex::new(crate::attachments::HtmlPreviews::default()),
            terminals: crate::terminal::Registry::default(),
            run_owners: RwLock::new(run_owners),
            command_owners: RwLock::new(command_owners),
            _data_lock: data_lock,
        }))
    }

    pub async fn session(&self, id: &str) -> anyhow::Result<Arc<session::SessionHandle>> {
        self.sessions
            .read()
            .await
            .get(&session::SessionId(id.to_owned()))
            .cloned()
            .ok_or_else(|| crate::errors::error(ErrorCode::NotFound, "对话不存在"))
    }

    pub async fn index_session(&self, session: &session::Session) {
        let mut owners = self.run_owners.write().await;
        for run in &session.runs {
            owners.insert(run.id.0.clone(), session.id.clone());
        }
        drop(owners);
        let mut owners = self.command_owners.write().await;
        for command in &session.commands {
            owners.insert(command.id.0.clone(), session.id.clone());
        }
    }

    pub async fn run_session(&self, id: &str) -> anyhow::Result<Arc<session::SessionHandle>> {
        let owner = self
            .run_owners
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| crate::errors::error(ErrorCode::RunNotFound, "运行不存在"))?;
        self.session(&owner.0).await
    }
    pub async fn command_session(&self, id: &str) -> anyhow::Result<Arc<session::SessionHandle>> {
        let owner = self
            .command_owners
            .read()
            .await
            .get(id)
            .cloned()
            .ok_or_else(|| crate::errors::error(ErrorCode::CommandNotFound, "命令不存在"))?;
        self.session(&owner.0).await
    }

    pub async fn publish(
        &self,
        handle: &session::SessionHandle,
        session: &session::Session,
    ) -> anyhow::Result<()> {
        self.store.save(session).await?;
        self.index_session(session).await;
        let _ = handle.updates.send(());
        let _ = self.session_updates.send(());
        Ok(())
    }
}

fn parse_picker(value: &str) -> Result<crate::directories::Kind, String> {
    match value {
        "directory" => Ok(crate::directories::Kind::Directory),
        "file" => Ok(crate::directories::Kind::File),
        _ => Err("invalid picker kind".into()),
    }
}
