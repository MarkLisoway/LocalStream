use anyhow::Result;
use clap::{Parser, Subcommand};

#[cfg(target_os = "linux")]
mod server;

mod client;

#[derive(Parser)]
#[command(
    name = "localshare",
    about = "Stream your screen over a local network",
    version
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Start sharing a monitor or window (Linux + Wayland portal).
    #[cfg(target_os = "linux")]
    Serve {
        /// TCP port to listen on.
        #[arg(short, long, default_value_t = 5000)]
        port: u16,

        /// Target bitrate in Kbps (CBR).
        #[arg(short, long, default_value_t = 30_000)]
        bitrate: u32,

        /// Encoder to use: auto, va, nvenc, x264.
        #[arg(short, long, default_value = "auto")]
        encoder: String,

        /// Capture the mouse cursor.
        #[arg(long, default_value_t = true)]
        cursor: bool,
    },
    /// Connect to a running server and display its screen.
    View {
        /// Hostname or IP of the server.
        host: String,

        /// TCP port the server is listening on.
        #[arg(short, long, default_value_t = 5000)]
        port: u16,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    gstreamer::init()?;

    match cli.command {
        #[cfg(target_os = "linux")]
        Command::Serve {
            port,
            bitrate,
            encoder,
            cursor,
        } => server::run(port, bitrate, &encoder, cursor),
        Command::View { host, port } => client::run(&host, port),
    }
}
