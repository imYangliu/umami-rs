use std::sync::Arc;

use anyhow::Context;
use tokio::net::TcpListener;
use tracing::info;
use tracing_subscriber::EnvFilter;
use umami_core::AppConfig;
use umami_db::DbPools;
use umami_server::{AppState, build_router};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| EnvFilter::new("info,umami_server=debug,umami_db=info")),
        )
        .init();

    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("import-prisma") {
        let mut from_url: Option<String> = None;
        let mut to_url: Option<String> = std::env::var("DATABASE_URL").ok();
        let mut force = false;
        let mut i = 2;
        while i < args.len() {
            match args[i].as_str() {
                "--from" => {
                    i += 1;
                    from_url = args.get(i).cloned();
                }
                "--to" => {
                    i += 1;
                    to_url = args.get(i).cloned();
                }
                "--force" => {
                    force = true;
                }
                other => {
                    anyhow::bail!(
                        "Unknown import-prisma argument: {other}\nUsage: umami-server import-prisma --from <PG_URL> [--to <TARGET_URL>] [--force]"
                    );
                }
            }
            i += 1;
        }
        let from_url = from_url.context("--from <SOURCE_POSTGRES_URL> is required")?;
        let to_url = to_url.context("--to <TARGET_URL> or DATABASE_URL env var is required")?;
        let summary = umami_db::prisma_import::import_from_prisma(&from_url, &to_url, force)
            .await
            .context("Prisma import failed")?;
        println!("Import complete (source -> target row counts verified):");
        for (table, src_cnt, dst_cnt) in summary {
            println!("  {table:<24} {src_cnt:>8} -> {dst_cnt:>8}  [OK]");
        }
        return Ok(());
    }

    let config = AppConfig::from_env().map_err(anyhow::Error::msg)?;
    let db = DbPools::connect_and_migrate(&config.database_url)
        .await
        .context("failed to initialize database pools and migrations")?;

    let addresses = tokio::net::lookup_host((config.host.as_str(), config.port))
        .await
        .context("cannot resolve bind host")?
        .collect::<Vec<_>>();
    let listener = TcpListener::bind(addresses.as_slice()).await?;
    let bind_addr = listener.local_addr()?;

    let ingest = umami_ingest::IngestHandle::start(db.clone(), &config);
    let state = AppState {
        config: Arc::new(config),
        db,
        ingest: ingest.clone(),
    };
    let app = build_router(state);

    info!(%bind_addr, "umami-rs server listening");

    let result = axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await;
    ingest.shutdown().await.map_err(anyhow::Error::msg)?;
    result?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };

    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {},
        () = terminate => {},
    }
    info!("Shutdown signal received, draining server...");
}
