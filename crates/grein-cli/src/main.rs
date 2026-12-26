use clap::Parser;
use grein_cli::args::Cli;

fn main() -> Result<(), Box<dyn std::error::Error + Send + Sync>> {
    grein_cli::daemon::capture_spawn_lock_ppid_before_runtime();
    let cli = Cli::parse();
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    rt.block_on(grein_cli::bootstrap::run_cli(cli))
}
