//! Точка входа: журналирование в JSON, конфигурация из окружения, пул БД, миграции,
//! HTTP-сервер с корректным завершением по SIGTERM/Ctrl+C (важно для blue-green деплоя).

use std::time::Duration;

use sqlx::postgres::PgPoolOptions;
use taskflow::{AppState, build_app, config::Config};
use tracing_subscriber::{EnvFilter, layer::SubscriberExt, util::SubscriberInitExt};

#[tokio::main]
async fn main() {
    tracing_subscriber::registry()
        .with(EnvFilter::try_from_default_env().unwrap_or_else(|_| "taskflow=info,tower_http=info".into()))
        .with(tracing_subscriber::fmt::layer().json())
        .init();

    if let Err(err) = run().await {
        tracing::error!(error = %err, "fatal error");
        std::process::exit(1);
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    let config = Config::from_env()?;
    let pool = PgPoolOptions::new()
        .max_connections(config.db_max_connections)
        .acquire_timeout(Duration::from_secs(5))
        .connect(&config.database_url)
        .await?;
    // Blue-green: во время переключения и при откате предыдущая версия работает со схемой,
    // которую уже расширила новая. По умолчанию sqlx не запускает приложение, если в БД есть
    // неизвестная ему миграция («migration N was previously applied but is missing»).
    // Миграции TaskFlow только добавляют объекты (expand/contract), поэтому неизвестные
    // более новые миграции безопасно пропускаются.
    let mut migrator = sqlx::migrate!("./migrations");
    migrator.set_ignore_missing(true);
    migrator.run(&pool).await?;
    tracing::info!("migrations applied");

    let listener = tokio::net::TcpListener::bind(&config.bind_addr).await?;
    tracing::info!(addr = %config.bind_addr, "TaskFlow started");
    axum::serve(listener, build_app(AppState::new(pool, config)))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    tracing::info!("TaskFlow stopped");
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { () = ctrl_c => {}, () = terminate => {} }
}
