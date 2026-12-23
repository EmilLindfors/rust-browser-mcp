//! MCP over HTTP, for an agent that has a connection per person.
//!
//! One server is one profile. So two people are two servers, each with a
//! token of its own, and neither can be handed the other's browser.

use std::{net::SocketAddr, sync::Arc};

use anyhow::{Context, bail};
use axum::{
    Router,
    extract::{Request, State},
    http::{StatusCode, header::AUTHORIZATION},
    middleware::{self, Next},
    response::Response,
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::never::NeverSessionManager,
};
use subtle::ConstantTimeEq;

use crate::server::BrowserServer;

const TOKEN: &str = "BROWSER_MCP_TOKEN";
const SHORTEST_TOKEN: usize = 24;

pub struct Door {
    address: SocketAddr,
    token: Arc<str>,
}

impl Door {
    pub fn new(address: SocketAddr) -> anyhow::Result<Self> {
        if !address.ip().is_loopback() {
            bail!("--http takes a loopback address, such as 127.0.0.1:8099, and not {address}");
        }
        let token = std::env::var(TOKEN).unwrap_or_default();
        if token.len() < SHORTEST_TOKEN {
            bail!(
                "--http needs a token of {SHORTEST_TOKEN} characters or more in {TOKEN}. Anyone \
                 who can connect could use this browser and its sign-ins without one"
            );
        }
        Ok(Self {
            address,
            token: token.into(),
        })
    }

    pub async fn serve(self, server: BrowserServer) -> anyhow::Result<()> {
        // A web page that finds this port sends an Origin, and is refused by
        // it. No MCP agent sends one.
        let config = StreamableHttpServerConfig::default()
            .with_legacy_session_mode(false)
            .enforce_origin_validation();
        let service = StreamableHttpService::new(
            move || Ok(server.clone()),
            Arc::new(NeverSessionManager::default()),
            config,
        );
        let app = Router::new()
            .route_service("/mcp", service)
            .layer(middleware::from_fn_with_state(self.token, check));
        let listener = tokio::net::TcpListener::bind(self.address)
            .await
            .with_context(|| format!("could not listen on {}", self.address))?;
        tracing::info!("serving MCP at http://{}/mcp", listener.local_addr()?);
        axum::serve(listener, app).await?;
        Ok(())
    }
}

async fn check(
    State(token): State<Arc<str>>,
    request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let sent = request
        .headers()
        .get(AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    if bool::from(sent.as_bytes().ct_eq(token.as_bytes())) {
        Ok(next.run(request).await)
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}
