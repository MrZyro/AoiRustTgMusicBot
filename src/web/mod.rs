//! Lightweight Axum HTTP keep-alive, health check, and runtime metrics server.
//! Replaces `app.py` (Flask/Gunicorn).

use crate::core::voice::VoiceEngine;
use crate::utils::sysinfo::{collect_snapshot, format_uptime};
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Instant;
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
use tracing::info;

#[derive(Clone)]
pub struct WebState {
    pub started_at: Instant,
    pub voice: VoiceEngine,
}

pub fn build_router(state: Arc<WebState>) -> Router {
    Router::new()
        .route("/", get(|| async { "Hello from AoiMusic (Rust Edition)" }))
        .route("/health", get(health_handler))
        .route("/metrics", get(metrics_handler))
        .with_state(state)
}

async fn health_handler(State(state): State<Arc<WebState>>) -> Json<Value> {
    Json(json!({
        "ok": true,
        "runtime": "rust",
        "uptime": format_uptime(state.started_at.elapsed().as_secs()),
        "active_voice_chats": state.voice.active_voice_chats().len(),
        "voice_native": cfg!(feature = "voice-native"),
    }))
}

async fn metrics_handler(
    State(state): State<Arc<WebState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    // Metrics leak host stats: require METRICS_TOKEN (header x-metrics-token).
    // Without the env var set, the endpoint is disabled.
    let expected = std::env::var("METRICS_TOKEN").unwrap_or_default();
    let provided = headers
        .get("x-metrics-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if expected.is_empty() || provided != expected {
        return (StatusCode::FORBIDDEN, Json(json!({ "ok": false, "error": "metrics disabled or bad token" }))).into_response();
    }
    let snap = collect_snapshot(state.started_at);
    Json(json!({
        "uptime_secs": snap.uptime_secs,
        "cpu_percent": snap.cpu_percent,
        "ram_used_mb": snap.ram_used_mb,
        "ram_total_mb": snap.ram_total_mb,
        "disk_used_gb": snap.disk_used_gb,
        "disk_total_gb": snap.disk_total_gb,
        "active_voice_chats": state.voice.active_voice_chats().len(),
        "active_video_chats": state.voice.active_video_chats().len(),
    }))
    .into_response()
}

pub async fn serve(port: u16, state: Arc<WebState>, shutdown: CancellationToken) -> anyhow::Result<()> {
    let addr = format!("0.0.0.0:{port}");
    let listener = TcpListener::bind(&addr).await?;
    info!("Axum health server listening on http://{addr}");
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(async move { shutdown.cancelled().await })
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    #[tokio::test]
    async fn health_endpoint_returns_ok() {
        let state = Arc::new(WebState {
            started_at: Instant::now(),
            voice: VoiceEngine::new(),
        });
        let app = build_router(state);
        let resp = app
            .oneshot(Request::builder().uri("/health").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let val: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(val["ok"], true);
        assert_eq!(val["runtime"], "rust");
    }
}
