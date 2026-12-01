//! Retcon — a time-travelling canon tracker. See README.md.

mod clock;
mod db;
mod domain;
mod http;
mod routes;

use std::str::FromStr;

use axum::{
    http::{HeaderValue, header},
    middleware,
};
use sqlx::{
    SqlitePool,
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions},
};
use tower_http::{set_header::SetResponseHeaderLayer, trace::TraceLayer};

#[derive(Clone)]
pub struct AppState {
    pub db: SqlitePool,
}

pub const API_CSP: &str = "default-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";

pub fn app(state: AppState, cors_origins: &str) -> axum::Router {
    routes::router()
        .with_state(state)
        // Innermost first: conditional GET/HEAD, then problem rendering, then CORS,
        // then headers every response must carry (also CORS preflight responses).
        .layer(middleware::from_fn(http::conditional::conditional))
        .layer(middleware::from_fn(http::problem::render_problems))
        .layer(middleware::from_fn_with_state(http::cors::Cors::new(cors_origins), http::cors::cors))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(API_CSP),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ))
        .layer(SetResponseHeaderLayer::if_not_present(
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ))
        .layer(TraceLayer::new_for_http())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "retcon=info,tower_http=info".into()),
        )
        .init();

    let addr = std::env::var("RETCON_ADDR").unwrap_or_else(|_| "0.0.0.0:8080".into());
    let db_url = std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://retcon.db?mode=rwc".into());
    let origins = std::env::var("RETCON_CORS_ORIGINS").unwrap_or_else(|_| {
        "http://localhost:3000,http://localhost:5173,http://localhost:8080".into()
    });

    let options = SqliteConnectOptions::from_str(&db_url)?
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(SqliteJournalMode::Wal);
    let db = SqlitePoolOptions::new().max_connections(8).connect_with(options).await?;
    sqlx::migrate!("./migrations").run(&db).await?;
    db::seed_users(&db).await.map_err(|e| e.to_string())?;

    let listener = tokio::net::TcpListener::bind(&addr).await?;
    tracing::info!("Retcon listening on http://{addr}  (Swagger UI: /docs)");
    axum::serve(listener, app(AppState { db }, &origins))
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
