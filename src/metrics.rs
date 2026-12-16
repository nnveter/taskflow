//! Метрики в формате Prometheus без внешних зависимостей: HTTP-запросы по классам
//! статусов, гистограмма времени ответа, пул БД, обращения к GitHub API.

use std::{
    fmt::Write,
    sync::atomic::{AtomicI64, AtomicU64, Ordering},
    time::Instant,
};

use axum::{
    extract::{Request, State},
    middleware::Next,
    response::Response,
};

use crate::state::AppState;

/// Границы гистограммы времени ответа (секунды).
const BUCKETS: [f64; 8] = [0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0];

/// Исходы запросов к GitHub API (КР4).
const GITHUB_RESULTS: [&str; 5] = ["ok", "not_modified", "retry", "rate_limited", "error"];

/// Метрики в формате Prometheus без внешних зависимостей.
pub struct Metrics {
    requests_2xx: AtomicU64,
    requests_4xx: AtomicU64,
    requests_5xx: AtomicU64,
    duration_buckets: [AtomicU64; BUCKETS.len()],
    duration_sum_micros: AtomicU64,
    duration_count: AtomicU64,
    github_requests: [AtomicU64; GITHUB_RESULTS.len()],
    /// Остаток лимита GitHub API из заголовка x-ratelimit-remaining (-1 — неизвестно).
    github_rate_remaining: AtomicI64,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            requests_2xx: AtomicU64::default(),
            requests_4xx: AtomicU64::default(),
            requests_5xx: AtomicU64::default(),
            duration_buckets: Default::default(),
            duration_sum_micros: AtomicU64::default(),
            duration_count: AtomicU64::default(),
            github_requests: Default::default(),
            github_rate_remaining: AtomicI64::new(-1),
        }
    }
}

impl Metrics {
    pub fn observe(&self, status: u16, seconds: f64) {
        let counter = match status {
            500.. => &self.requests_5xx,
            400.. => &self.requests_4xx,
            _ => &self.requests_2xx,
        };
        counter.fetch_add(1, Ordering::Relaxed);
        BUCKETS
            .iter()
            .zip(&self.duration_buckets)
            .filter(|(bound, _)| seconds <= **bound)
            .for_each(|(_, bucket)| {
                bucket.fetch_add(1, Ordering::Relaxed);
            });
        self.duration_sum_micros
            .fetch_add((seconds * 1e6) as u64, Ordering::Relaxed);
        self.duration_count.fetch_add(1, Ordering::Relaxed);
    }

    pub fn github_request(&self, result: &str) {
        if let Some(i) = GITHUB_RESULTS.iter().position(|r| *r == result) {
            self.github_requests[i].fetch_add(1, Ordering::Relaxed);
        }
    }

    pub fn set_github_rate_remaining(&self, value: i64) {
        self.github_rate_remaining.store(value, Ordering::Relaxed);
    }

    pub fn render(&self, db_pool_size: u32, db_pool_idle: usize) -> String {
        let load = |a: &AtomicU64| a.load(Ordering::Relaxed);
        let mut out = String::new();
        let _ = writeln!(
            out,
            "# HELP taskflow_http_requests_total HTTP requests by status class"
        );
        let _ = writeln!(out, "# TYPE taskflow_http_requests_total counter");
        for (class, counter) in [
            ("2xx", &self.requests_2xx),
            ("4xx", &self.requests_4xx),
            ("5xx", &self.requests_5xx),
        ] {
            let _ = writeln!(
                out,
                "taskflow_http_requests_total{{class=\"{class}\"}} {}",
                load(counter)
            );
        }
        let _ = writeln!(
            out,
            "# HELP taskflow_http_request_duration_seconds Request latency"
        );
        let _ = writeln!(out, "# TYPE taskflow_http_request_duration_seconds histogram");
        for (bound, bucket) in BUCKETS.iter().zip(&self.duration_buckets) {
            let _ = writeln!(
                out,
                "taskflow_http_request_duration_seconds_bucket{{le=\"{bound}\"}} {}",
                load(bucket)
            );
        }
        let count = load(&self.duration_count);
        let _ = writeln!(
            out,
            "taskflow_http_request_duration_seconds_bucket{{le=\"+Inf\"}} {count}"
        );
        let sum = load(&self.duration_sum_micros) as f64 / 1e6;
        let _ = writeln!(out, "taskflow_http_request_duration_seconds_sum {sum}");
        let _ = writeln!(out, "taskflow_http_request_duration_seconds_count {count}");
        let _ = writeln!(out, "# TYPE taskflow_db_pool_connections gauge");
        let _ = writeln!(
            out,
            "taskflow_db_pool_connections{{state=\"total\"}} {db_pool_size}"
        );
        let _ = writeln!(
            out,
            "taskflow_db_pool_connections{{state=\"idle\"}} {db_pool_idle}"
        );
        let _ = writeln!(
            out,
            "# HELP taskflow_github_requests_total GitHub API requests by result"
        );
        let _ = writeln!(out, "# TYPE taskflow_github_requests_total counter");
        for (result, counter) in GITHUB_RESULTS.iter().zip(&self.github_requests) {
            let _ = writeln!(
                out,
                "taskflow_github_requests_total{{result=\"{result}\"}} {}",
                load(counter)
            );
        }
        let _ = writeln!(out, "# TYPE taskflow_github_rate_limit_remaining gauge");
        let _ = writeln!(
            out,
            "taskflow_github_rate_limit_remaining {}",
            self.github_rate_remaining.load(Ordering::Relaxed)
        );
        out
    }
}

pub async fn track(State(state): State<AppState>, req: Request, next: Next) -> Response {
    let started = Instant::now();
    let response = next.run(req).await;
    state
        .metrics
        .observe(response.status().as_u16(), started.elapsed().as_secs_f64());
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_by_status_class_and_bucket() {
        let m = Metrics::default();
        m.observe(200, 0.003);
        m.observe(404, 0.2);
        m.observe(500, 2.0);
        let text = m.render(5, 3);
        assert!(text.contains("class=\"2xx\"} 1"));
        assert!(text.contains("class=\"4xx\"} 1"));
        assert!(text.contains("class=\"5xx\"} 1"));
        assert!(text.contains("le=\"0.005\"} 1"));
        assert!(text.contains("le=\"0.25\"} 2"));
        assert!(text.contains("le=\"+Inf\"} 3"));
        assert!(text.contains("state=\"idle\"} 3"));
        assert!(text.contains("taskflow_github_rate_limit_remaining -1"));
    }

    #[test]
    fn counts_github_requests() {
        let m = Metrics::default();
        m.github_request("ok");
        m.github_request("ok");
        m.github_request("rate_limited");
        m.github_request("unknown");
        m.set_github_rate_remaining(57);
        let text = m.render(1, 1);
        assert!(text.contains("result=\"ok\"} 2"));
        assert!(text.contains("result=\"rate_limited\"} 1"));
        assert!(text.contains("taskflow_github_rate_limit_remaining 57"));
    }
}
