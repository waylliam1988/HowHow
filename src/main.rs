mod agent;
mod anthropic;
mod application;
mod approval;
mod associations;
mod attachments;
mod context;
mod directories;
mod edit;
mod errors;
mod experience;
mod files;
mod git_changes;
mod http;
mod interaction;
mod managed_process;
mod models;
mod navigation;
mod provider;
mod questions;
mod references;
mod run_backup;
mod session;
mod shell;
mod store;
mod terminal;
mod trajectory;

use clap::Parser;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let options = application::Options::parse();
    if let Some(kind) = options.native_picker.clone() {
        return directories::native(kind, options.picker_initial.clone());
    }
    let app = application::Application::open(options).await?;
    tokio::spawn(experience::queue_worker(app.clone()));
    http::serve(app).await
}
