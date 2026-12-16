//! Конфигурация из переменных окружения (12-factor) с проверкой обязательных значений.

use std::env;

const MIN_SECRET_LEN: usize = 32;

#[derive(Clone, Debug)]
pub struct Config {
    pub database_url: String,
    pub jwt_secret: String,
    pub jwt_ttl_hours: i64,
    pub bind_addr: String,
    pub db_max_connections: u32,
    pub stats_cache_ttl_secs: u64,
    /// Базовый адрес GitHub REST API (в тестах — адрес мок-сервера).
    pub github_api_url: String,
    /// Необязательный токен: лимит 5000 запросов/ч вместо 60 и доступ к приватным репозиториям.
    pub github_token: Option<String>,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("переменная окружения {0} не задана")]
    Missing(&'static str),
    #[error("переменная окружения {0} имеет неверное значение")]
    Invalid(&'static str),
    #[error("JWT_SECRET должен быть не короче {MIN_SECRET_LEN} символов")]
    WeakSecret,
}

fn required(name: &'static str) -> Result<String, ConfigError> {
    env::var(name).map_err(|_| ConfigError::Missing(name))
}

fn parsed<T: std::str::FromStr>(name: &'static str, default: T) -> Result<T, ConfigError> {
    match env::var(name) {
        Ok(v) => v.parse().map_err(|_| ConfigError::Invalid(name)),
        Err(_) => Ok(default),
    }
}

impl Config {
    pub fn from_env() -> Result<Self, ConfigError> {
        let jwt_secret = required("JWT_SECRET")?;
        if jwt_secret.len() < MIN_SECRET_LEN {
            return Err(ConfigError::WeakSecret);
        }
        Ok(Self {
            database_url: required("DATABASE_URL")?,
            jwt_secret,
            jwt_ttl_hours: parsed("JWT_TTL_HOURS", 12)?,
            bind_addr: env::var("BIND_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into()),
            db_max_connections: parsed("DB_MAX_CONNECTIONS", 10)?,
            stats_cache_ttl_secs: parsed("STATS_CACHE_TTL_SECS", 30)?,
            github_api_url: env::var("GITHUB_API_URL").unwrap_or_else(|_| "https://api.github.com".into()),
            github_token: env::var("GITHUB_TOKEN").ok().filter(|t| !t.trim().is_empty()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Все проверки окружения — в одном тесте: переменные окружения общие для процесса
    #[test]
    fn loads_and_validates_environment() {
        // SAFETY: тест единственный, кто меняет эти переменные окружения
        unsafe {
            env::remove_var("DATABASE_URL");
            env::set_var("JWT_SECRET", "short");
        }
        assert!(matches!(Config::from_env(), Err(ConfigError::WeakSecret)));

        unsafe { env::set_var("JWT_SECRET", "x".repeat(MIN_SECRET_LEN)) };
        assert!(matches!(
            Config::from_env(),
            Err(ConfigError::Missing("DATABASE_URL"))
        ));

        unsafe {
            env::set_var("DATABASE_URL", "postgres://localhost/db");
            env::set_var("JWT_TTL_HOURS", "abc");
        }
        assert!(matches!(
            Config::from_env(),
            Err(ConfigError::Invalid("JWT_TTL_HOURS"))
        ));

        unsafe { env::set_var("JWT_TTL_HOURS", "6") };
        let config = Config::from_env().unwrap();
        assert_eq!(config.jwt_ttl_hours, 6);
        assert_eq!(config.db_max_connections, 10);
        assert_eq!(config.bind_addr, "0.0.0.0:8080");
    }
}
