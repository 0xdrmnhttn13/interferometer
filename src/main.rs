// src/main.rs
mod bench;
mod db;
mod parse;
mod report;
mod scan;

use anyhow::Result;
use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "interferometer", about = "baca tape token usage Claude Code")]
struct Cli {
    #[arg(long, default_value = "~/.interferometer.db")]
    db: String,
    #[arg(long, default_value = "~/.claude/projects")]
    root: String,
    /// Window hari buat semua laporan
    #[arg(long, default_value_t = 30)]
    days: u32,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan transcript, parse yang baru/berubah
    Collect,
    /// Ringkasan harian: token, cache hit rate, estimasi biaya
    Report,
    /// Frekuensi pemakaian tool (MCP ditandai ⚡)
    Tools,
    /// Sesi ber-MCP vs tanpa MCP
    Sessions,
    /// Breakdown per project
    Projects,
    /// v0.2 — bench A/B: MCP vs no-MCP (klaim kausal)
    Bench {
        #[command(subcommand)]
        cmd: BenchCmd,
    },
}

#[derive(Subcommand)]
enum BenchCmd {
    /// Dry-run: hitung jumlah run + biaya. NOL token.
    Plan {
        #[arg(long, default_value = "bench/tasks.json")]
        tasks: String,
        #[arg(long, default_value = "claude-haiku-4-5")]
        model: String,
        #[arg(long, default_value_t = 1)]
        reps: u32,
    },
    /// Eksekusi bench beneran (makan quota Anthropic).
    Run {
        #[arg(long, default_value = "bench/tasks.json")]
        tasks: String,
        #[arg(long, default_value = "claude-haiku-4-5")]
        model: String,
        #[arg(long, default_value_t = 1)]
        reps: u32,
        /// Path --mcp-config (MCP server definition). NULL = pakai user-scope.
        #[arg(long)]
        mcp_config: Option<String>,
        /// Glob tool yang diblokir di arm 'nomcp'.
        #[arg(long, default_value = "mcp__*")]
        block: String,
        /// Wall-clock timeout per run, detik.
        #[arg(long, default_value_t = 180)]
        timeout: u64,
        /// Skip konfirmasi y/N.
        #[arg(long)]
        yes: bool,
    },
    /// Hasil A/B: Δ token mcp vs nomcp per task.
    Report,
    /// Verdict keberhasilan task (manual).
    Judge {
        job_id: i64,
        /// success | partial | fail
        verdict: String,
        note: Option<String>,
    },
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    let conn = db::open(&shellexpand::tilde(&cli.db))?;
    match cli.cmd {
        Cmd::Collect => scan::collect(&conn, &cli.root)?,
        Cmd::Report => report::daily(&conn, cli.days)?,
        Cmd::Tools => report::tools(&conn, cli.days)?,
        Cmd::Sessions => report::sessions(&conn, cli.days)?,
        Cmd::Projects => report::projects(&conn, cli.days)?,
        Cmd::Bench { cmd } => match cmd {
            BenchCmd::Plan { tasks, model, reps } => {
                let t = bench::load_tasks(&tasks)?;
                bench::plan(&conn, &t, &model, reps)?;
            }
            BenchCmd::Run {
                tasks,
                model,
                reps,
                mcp_config,
                block,
                timeout,
                yes,
            } => {
                let t = bench::load_tasks(&tasks)?;
                bench::run(
                    &conn,
                    &t,
                    &model,
                    reps,
                    mcp_config.as_deref(),
                    &block,
                    timeout,
                    yes,
                )?;
            }
            BenchCmd::Report => bench::report(&conn)?,
            BenchCmd::Judge {
                job_id,
                verdict,
                note,
            } => bench::judge(&conn, job_id, &verdict, note.as_deref())?,
        },
    }
    Ok(())
}
