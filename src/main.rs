use clap::{Parser, Subcommand};
use renderpathbench::Config;

mod analysis;
mod matrix;
mod suite;
#[cfg(windows)]
mod windows_bench;

#[derive(Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Run the native Windows presentation benchmark.
    Run(Config),
    /// Execute a balanced matched matrix and generate JSON/CSV/HTML reports.
    Matrix(matrix::Matrix),
    /// Run a curated queue/workload/presentation suite and retain partial results.
    Suite(suite::Suite),
    #[command(hide = true)]
    RunConfig {
        #[arg(long)]
        config: std::path::PathBuf,
    },
    #[command(hide=true)]
    DesktopCaptureWorker {
        #[arg(long)]
        config: std::path::PathBuf,
    },
    /// List adapters and their LUID/output information (Windows only).
    Adapters,
    /// Inspect a standalone PresentMon v1-metrics QPC CSV (no renderer association).
    InspectPresentmon {
        #[arg(long)]
        csv: std::path::PathBuf,
        #[arg(long)]
        pid: u32,
    },
    /// Summarize a completed run, optionally with a PresentMon v1-metrics QPC CSV.
    Analyze {
        #[arg(long)]
        run: std::path::PathBuf,
        #[arg(long)]
        presentmon: Option<std::path::PathBuf>,
    },
}
fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Run(c) => run(c),
        Command::RunConfig { config } => {
            run(serde_json::from_reader(std::fs::File::open(config)?)?)
        }
        Command::Matrix(c) => matrix::run(c),
        Command::Suite(c) => suite::run(c),
        Command::DesktopCaptureWorker { config } => {
            #[cfg(windows)] { windows_bench::desktop_worker(&config) }
            #[cfg(not(windows))] { let _ = config; anyhow::bail!("desktop capture requires Windows") }
        }
        Command::Adapters => {
            #[cfg(windows)]
            {
                windows_bench::adapters()
            }
            #[cfg(not(windows))]
            {
                anyhow::bail!("Adapter enumeration requires Windows")
            }
        }
        Command::InspectPresentmon { csv, pid } => analysis::inspect_presentmon(&csv, pid),
        Command::Analyze { run, presentmon } => analysis::analyze(&run, presentmon.as_deref()),
    }
}

fn run(c: Config) -> anyhow::Result<()> {
    c.validate()?;
    #[cfg(windows)]
    {
        windows_bench::run(c)
    }
    #[cfg(not(windows))]
    {
        let _ = c;
        anyhow::bail!("Native graphics execution requires Windows; analyze is portable")
    }
}
