//! Shared lifecycle for the terminal and desktop entry points.
use crate::{application::Application, directories, experience, http};
use clap::Parser;
use std::{io::ErrorKind, net::Ipv4Addr, path::Path, sync::Arc};
use tokio::{net::TcpListener, task::JoinHandle};

pub use crate::application::Options;
pub use crate::ui_assets::EmbeddedAssets;

/// Serve the private picker command before acquiring a data directory or opening a window.
pub fn parse_launch() -> anyhow::Result<Option<Options>> {
    let mut options = Options::try_parse()?;
    if let Some(kind) = options.native_picker.take() {
        directories::native(kind, options.picker_initial)?;
        return Ok(None);
    }
    Ok(Some(options))
}

pub struct Server {
    control: ServerControl,
    task: JoinHandle<anyhow::Result<()>>,
}

impl Server {
    pub async fn start(
        mut options: Options,
        embedded: Option<EmbeddedAssets>,
    ) -> anyhow::Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))
            .await
            .map_err(|error| {
                let port = options.port;
                let message = if error.kind() == ErrorKind::AddrInUse {
                    format!("HowHow 可能已经打开，请先查看任务栏。如果没有打开，端口 {port} 正被其他程序使用。")
                } else {
                    format!("无法监听本机端口 {port}。请关闭占用端口的程序，或用 --port 选择固定端口。")
                };
                anyhow::Error::new(error).context(message)
            })?;
        options.port = listener.local_addr()?.port();
        let app = Application::open(options, embedded).await?;
        let control = ServerControl(app.clone());
        let worker = tokio::spawn(experience::queue_worker(app.clone()));
        let task = tokio::spawn(async move {
            let (served, ()) = tokio::join!(
                async {
                    let result = http::serve(listener, app.clone()).await;
                    app.shutdown.cancel();
                    result
                },
                async {
                    app.shutdown.cancelled().await;
                    app.terminals.stop().await;
                    while !app.projects.lock().await.is_empty() {
                        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                    }
                }
            );
            worker.await?;
            served
        });
        Ok(Self { control, task })
    }

    pub fn control(&self) -> ServerControl {
        self.control.clone()
    }

    /// Can be waited on in a select without consuming the shutdown handle.
    pub async fn wait(&mut self) -> anyhow::Result<()> {
        (&mut self.task).await?
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.control.shutdown();
    }
}

#[derive(Clone)]
pub struct ServerControl(Arc<Application>);

impl ServerControl {
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}", self.0.port)
    }

    pub fn data_dir(&self) -> &Path {
        &self.0.data_dir
    }

    pub fn ui_source(&self) -> String {
        self.0.ui_assets.description()
    }

    pub async fn is_busy(&self) -> bool {
        !self.0.projects.lock().await.is_empty() || self.0.terminals.is_active()
    }

    pub fn shutdown(&self) {
        self.0.shutdown.cancel();
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn shared_lifecycle_excludes_second_writer_and_releases_the_port() -> anyhow::Result<()> {
        let data = tempfile::tempdir()?;
        let options = |port| Options {
            native_picker: None,
            picker_initial: String::new(),
            port,
            ui_dir: Some(Path::new(env!("CARGO_MANIFEST_DIR")).join("ui")),
            data_dir: Some(data.path().to_owned()),
            powershell: None,
        };
        let mut server = Server::start(options(0), None).await?;
        let control = server.control();
        let port = control.0.port;
        let client = reqwest::Client::builder().no_proxy().build()?;
        assert!(
            client
                .get(control.url())
                .send()
                .await?
                .status()
                .is_success()
        );
        assert_eq!(
            client
                .get(control.url())
                .header("Origin", "http://127.0.0.1:0")
                .send()
                .await?
                .status(),
            reqwest::StatusCode::FORBIDDEN
        );
        let unopened = data.path().join("unopened");
        let mut collision = options(port);
        collision.data_dir = Some(unopened.clone());
        let Err(occupied) = Server::start(collision, None).await else {
            panic!("a second server bound to the same port");
        };
        assert!(occupied.to_string().contains("HowHow 可能已经打开"));
        assert!(!unopened.exists());
        let Err(locked) = Server::start(options(0), None).await else {
            panic!("a second server opened the same data directory");
        };
        assert!(locked.to_string().contains("已经在使用此数据目录"));
        control.shutdown();
        tokio::time::timeout(std::time::Duration::from_secs(5), server.wait()).await??;
        drop(control);
        drop(server);
        let mut restarted = Server::start(options(port), None).await?;
        restarted.control().shutdown();
        restarted.wait().await
    }
}
