use anyhow::Result;
use clap::{Parser, Subcommand};
use directories::ProjectDirs;
use gravix_core_engine::{
    run_benchmark_suite, AddDownloadRequest, BenchmarkOptions, DownloadEngine, DownloadId,
    EngineEvent, HybridKeyPair, MultiChunkConfig, PQ_SUITE_LABEL,
};
use gravix_net_bind::{list_adapters, probe_adapter_health, BoundConnector, ProbeConfig};
use gravix_storage::Database;
use std::path::PathBuf;
use tracing_subscriber::EnvFilter;

#[derive(Parser)]
#[command(
    name = "gravix",
    version,
    about = "Gravix Downloader — multi-network accelerated download manager (CLI)"
)]
struct Cli {
    /// Override path to the SQLite state database
    #[arg(long, global = true)]
    db: Option<PathBuf>,

    /// Global speed limit in KiB/s
    #[arg(long, global = true)]
    limit_kbps: Option<u64>,

    /// Enable slow mode (256 KiB/s cap for calls & streaming)
    #[arg(long, global = true)]
    slow_mode: bool,

    /// Enforce strict HTTPS-only downloads (block plain HTTP)
    #[arg(long, global = true)]
    https_only: bool,

    /// Encrypt completed downloads at rest with Post-Quantum Hybrid vault (.gxenc)
    #[arg(long, global = true)]
    encrypt_at_rest: bool,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Add a download URL
    Add {
        url: String,
        /// Target directory (defaults to current directory)
        #[arg(short, long)]
        dir: Option<PathBuf>,
        /// Optional output filename override
        #[arg(short, long)]
        output: Option<String>,
        /// Optional expected SHA-256 hex checksum
        #[arg(long)]
        sha256: Option<String>,
        /// Fixed stream count (defaults to Auto adaptive multi-chunk)
        #[arg(long)]
        streams: Option<usize>,
        /// Queue the download without starting immediately
        #[arg(long)]
        no_start: bool,
    },
    /// List all downloads
    List,
    /// Pause a download (marks paused in database)
    Pause { id: DownloadId },
    /// Resume a paused, failed, or queued download
    Resume { id: DownloadId },
    /// Remove a download from the list
    Remove {
        id: DownloadId,
        /// Also delete downloaded file and sidecar from disk
        #[arg(long)]
        delete_files: bool,
    },
    /// Replace an expired download's URL while preserving existing progress
    ReplaceUrl {
        id: DownloadId,
        new_url: String,
        /// Immediately resume after replacing the URL
        #[arg(long)]
        resume: bool,
    },
    /// List OS network adapters and run live egress health checks
    Adapters {
        /// Include loopback adapters in the listing
        #[arg(long)]
        include_loopback: bool,
    },
    /// Run the 3-mode benchmark (single conn, multi-conn 1 net, multi-conn multi-net)
    Bench {
        url: String,
        /// Comma-separated adapter names or IDs to include (defaults to all healthy adapters)
        #[arg(long)]
        adapters: Option<String>,
        /// Number of iterations per mode
        #[arg(long, default_value_t = 1)]
        iterations: usize,
        /// Optional path to save raw JSON benchmark results
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Show Post-Quantum Hybrid vault status or decrypt a .gxenc file
    Decrypt { input: PathBuf, output: PathBuf },
    /// Show Post-Quantum Hybrid cryptographic suite & vault key fingerprint
    SecurityInfo,
}

fn default_db_path() -> PathBuf {
    if let Some(dirs) = ProjectDirs::from("io", "gravix", "GravixDownloader") {
        dirs.data_local_dir().join("gravix.db")
    } else {
        PathBuf::from("gravix.db")
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .init();

    let cli = Cli::parse();
    let db_path = cli.db.unwrap_or_else(default_db_path);
    let vault_path = db_path
        .parent()
        .unwrap_or_else(|| std::path::Path::new("."))
        .join("vault.gxkey");
    let db = Database::open(&db_path)?;
    let vault_key = HybridKeyPair::load_or_generate(&vault_path)?;
    let engine = DownloadEngine::with_config_and_vault(db, MultiChunkConfig::default(), vault_key);
    if let Some(kbps) = cli.limit_kbps {
        engine.set_global_cap_bps(Some(kbps * 1024));
    }
    if cli.slow_mode {
        engine.set_slow_mode(true, None);
    }
    if cli.https_only || cli.encrypt_at_rest {
        let mut pol = engine.security_policy();
        if cli.https_only {
            pol.https_only = true;
        }
        if cli.encrypt_at_rest {
            pol.encrypt_completed_files = true;
        }
        engine.set_security_policy(pol);
    }

    match cli.command {
        Commands::Add {
            url,
            dir,
            output,
            sha256,
            streams,
            no_start,
        } => {
            let save_dir = match dir {
                Some(d) => d,
                None => std::env::current_dir()?,
            };
            let mut rx = engine.subscribe();
            let rec = engine
                .add_download(AddDownloadRequest {
                    url,
                    save_dir,
                    filename: output,
                    expected_sha256: sha256,
                    auto_start: !no_start,
                    streams,
                    adapters: None,
                })
                .await?;

            println!("Added download {} ({})", rec.id, rec.filename);
            if !no_start {
                run_with_progress(&engine, rec.id, &mut rx).await?;
            }
        }
        Commands::List => {
            let items = engine.list_downloads()?;
            if items.is_empty() {
                println!("No downloads found.");
                return Ok(());
            }
            println!(
                "{:<36}  {:<12}  {:>18}  FILENAME",
                "ID", "STATUS", "PROGRESS"
            );
            for d in items {
                let progress = match d.total_size {
                    Some(t) if t > 0 => {
                        let pct = (d.downloaded_bytes as f64 / t as f64) * 100.0;
                        format!("{}/{} ({:.1}%)", d.downloaded_bytes, t, pct)
                    }
                    _ => format!("{} B", d.downloaded_bytes),
                };
                println!(
                    "{:<36}  {:<12}  {:>18}  {}",
                    d.id,
                    d.status.as_str(),
                    progress,
                    d.filename
                );
            }
        }
        Commands::Pause { id } => {
            engine.pause(id).await?;
            println!("Paused download {id}");
        }
        Commands::Resume { id } => {
            let mut rx = engine.subscribe();
            engine.start_or_resume(id)?;
            run_with_progress(&engine, id, &mut rx).await?;
        }
        Commands::Remove { id, delete_files } => {
            engine.remove(id, delete_files).await?;
            println!("Removed download {id}");
        }
        Commands::ReplaceUrl {
            id,
            new_url,
            resume,
        } => {
            let rec = engine.replace_url(id, new_url)?;
            println!("Updated URL for {} ({})", rec.id, rec.filename);
            if resume {
                let mut rx = engine.subscribe();
                engine.start_or_resume(id)?;
                run_with_progress(&engine, id, &mut rx).await?;
            }
        }
        Commands::Adapters { include_loopback } => {
            let mut adapters = list_adapters()?;
            if !include_loopback {
                adapters.retain(|a| !a.is_loopback);
            }
            let probe_cfg = ProbeConfig::default();
            println!(
                "{:<24}  {:<10}  {:<16}  {:<20}  DETAIL",
                "NAME", "KIND", "IPV4", "HEALTH"
            );
            for mut a in adapters {
                let res = probe_adapter_health(&a, &probe_cfg).await;
                a.health = res.health;
                let ip = a
                    .preferred_ipv4()
                    .map_or_else(|| "-".into(), |ip| ip.to_string());
                println!(
                    "{:<24}  {:<10}  {:<16}  {:<20}  {}",
                    truncate(&a.display_name, 24),
                    format!("{:?}", a.kind),
                    ip,
                    a.health.label(),
                    res.detail
                );
            }
        }
        Commands::Bench {
            url,
            adapters: filter,
            iterations,
            out,
        } => {
            let mut detected = list_adapters()?;
            detected.retain(|a| !a.is_loopback && a.is_up && a.has_usable_ip());

            let probe_cfg = ProbeConfig::default();
            let mut healthy = Vec::new();
            for mut a in detected {
                if let Some(ref f) = filter {
                    let wanted: Vec<&str> = f.split(',').map(|s| s.trim()).collect();
                    if !wanted.iter().any(|w| {
                        a.id.eq_ignore_ascii_case(w) || a.display_name.eq_ignore_ascii_case(w)
                    }) {
                        continue;
                    }
                }
                let res = probe_adapter_health(&a, &probe_cfg).await;
                a.health = res.health;
                if a.health.is_schedulable() {
                    healthy.push(a);
                }
            }

            let connectors: Vec<BoundConnector> = if healthy.is_empty() {
                vec![BoundConnector::default_system()]
            } else {
                healthy.iter().map(BoundConnector::for_adapter).collect()
            };

            println!(
                "Running 3-mode benchmark against {} using {} adapter(s): {:?}",
                url,
                connectors.len(),
                connectors
                    .iter()
                    .map(|c| c.adapter_id.as_str())
                    .collect::<Vec<_>>()
            );

            let tmp = tempfile::tempdir()?;
            let report = run_benchmark_suite(BenchmarkOptions {
                url,
                connectors,
                iterations,
                chunk_size_override: None,
                work_dir: tmp.path().to_path_buf(),
            })
            .await;

            println!();
            println!(
                "{:<24}  {:>10}  {:>10}  {:>8}  {:>8}  LIMITS / NOTES",
                "MODE", "MIB/S", "MBPS", "FAILS", "ERRORS"
            );
            for s in &report.summaries {
                let mut notes = Vec::new();
                if !s.observed_server_caps.is_empty() {
                    notes.push(format!("server_caps={:?}", s.observed_server_caps));
                }
                if !s.host_rejected_adapters.is_empty() {
                    notes.push(format!("rejected={:?}", s.host_rejected_adapters));
                }
                let note_str = if notes.is_empty() {
                    "-".to_string()
                } else {
                    notes.join("; ")
                };
                println!(
                    "{:<24}  {:>10.2}  {:>10.2}  {:>8}  {:>8}  {}",
                    s.mode.label(),
                    s.avg_speed_mib_s,
                    s.avg_speed_mbps,
                    s.failures,
                    s.total_errors,
                    note_str
                );
            }

            if let Some(out_path) = out {
                let json = serde_json::to_string_pretty(&report)?;
                std::fs::write(&out_path, json)?;
                println!("\nSaved raw benchmark JSON to {}", out_path.display());
            }
        }
        Commands::Decrypt { input, output } => {
            engine.decrypt_download_file(&input, &output)?;
            println!(
                "Decrypted {} -> {} using Post-Quantum Hybrid key ({})",
                input.display(),
                output.display(),
                engine.vault_fingerprint()
            );
        }
        Commands::SecurityInfo => {
            let pol = engine.security_policy();
            println!("Post-Quantum Hybrid Suite : {PQ_SUITE_LABEL}");
            println!("TLS 1.3 Hybrid KX Group   : X25519MLKEM768 (IANA 0x11ec)");
            println!("Vault Key Fingerprint     : {}", engine.vault_fingerprint());
            println!("PQ-Hybrid TLS Enabled     : {}", pol.enable_pq_hybrid_tls);
            println!("Block HTTPS Downgrades    : {}", pol.block_https_downgrade);
            println!("Strict HTTPS-Only Mode    : {}", pol.https_only);
            println!(
                "Encrypt Files at Rest     : {}",
                pol.encrypt_completed_files
            );
        }
    }

    Ok(())
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}

async fn run_with_progress(
    engine: &DownloadEngine,
    id: DownloadId,
    rx: &mut tokio::sync::broadcast::Receiver<EngineEvent>,
) -> Result<()> {
    let waiter = engine.clone();
    let finish_fut = waiter.wait_for_finish(id);
    tokio::pin!(finish_fut);

    loop {
        tokio::select! {
            res = &mut finish_fut => {
                let rec = res?;
                println!(
                    "\nFinished {}: status={}, bytes={}/{}, path={}",
                    rec.id,
                    rec.status,
                    rec.downloaded_bytes,
                    rec.total_size.map_or_else(|| "?".into(), |t| t.to_string()),
                    rec.target_path().display()
                );
                if let Some(err) = rec.error_message {
                    eprintln!("Error: {err}");
                }
                return Ok(());
            }
            ev = rx.recv() => {
                if let Ok(EngineEvent::Progress { id: ev_id, downloaded_bytes, total_size, speed_bps, .. }) = ev {
                    if ev_id == id {
                        let speed_kib = speed_bps as f64 / 1024.0;
                        match total_size {
                            Some(t) if t > 0 => {
                                let pct = (downloaded_bytes as f64 / t as f64) * 100.0;
                                print!("\r{downloaded_bytes}/{t} bytes ({pct:.1}%) @ {speed_kib:.1} KiB/s   ");
                            }
                            _ => {
                                print!("\r{downloaded_bytes} bytes @ {speed_kib:.1} KiB/s   ");
                            }
                        }
                        use std::io::Write;
                        let _ = std::io::stdout().flush();
                    }
                }
            }
        }
    }
}
