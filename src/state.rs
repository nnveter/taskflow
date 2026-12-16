//! Общее состояние приложения, разделяемое всеми обработчиками.

use std::sync::Arc;

use sqlx::PgPool;

use crate::{cache::TtlCache, config::Config, github::GitHubClient, metrics::Metrics, models::ProjectStats};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub stats_cache: Arc<TtlCache<uuid::Uuid, ProjectStats>>,
    pub metrics: Arc<Metrics>,
    pub github: Arc<GitHubClient>,
}

impl AppState {
    pub fn new(pool: PgPool, config: Config) -> Self {
        let ttl = std::time::Duration::from_secs(config.stats_cache_ttl_secs);
        let github = GitHubClient::new(&config.github_api_url, config.github_token.clone());
        Self {
            pool,
            github: Arc::new(github),
            config: Arc::new(config),
            stats_cache: Arc::new(TtlCache::new(ttl)),
            metrics: Arc::new(Metrics::default()),
        }
    }
}
