use howhow::server::{Server, parse_launch};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let launch = match parse_launch() {
        Err(error) if error.is::<clap::Error>() => error.downcast::<clap::Error>()?.exit(),
        result => result?,
    };
    let Some(options) = launch else {
        return Ok(());
    };
    let mut server = Server::start(options, None).await?;
    let control = server.control();
    println!(
        "HowHow: {}\nUI: {}\nData: {}",
        control.url(),
        control.ui_source(),
        control.data_dir().display()
    );
    tokio::select! {
        result = server.wait() => result,
        signal = tokio::signal::ctrl_c() => {
            control.shutdown();
            server.wait().await?;
            Ok(signal?)
        }
    }
}
