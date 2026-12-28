//! ChatGPT sign-in (OpenAI Codex OAuth) and the account's model catalog.
//!
//! API for the LLM layer:
//! - [`credentials::refresh_credentials`]`(state, force)`: usable tokens
//!   (refreshed when expired, once across concurrent callers);
//! - [`credentials::ensure_current`]: 409 if the credentials changed since a
//!   snapshot (call after work done with that snapshot);
//! - [`models::fetch_catalog`], [`models::validate_model`],
//!   [`models::capability_overrides`]: plain data, no caching;
//! - [`discover_models`]: refresh + fetch + ensure_current (the admin route).

pub mod callback;
pub mod credentials;
pub mod models;
pub mod oauth;

use std::collections::HashMap;
use std::net::Ipv4Addr;
use std::sync::{Arc, LazyLock, Mutex};

use tokio::sync::watch;

use crate::error::{ApiError, ApiResult};
use crate::state::AppState;
use callback::CallbackServer;
use credentials::CredentialSnapshot;
use models::CodexModel;
use oauth::AccountProfile;

/// `discover_models`: the catalog for the signed-in account.
pub async fn discover_models(state: &AppState) -> ApiResult<Vec<CodexModel>> {
    let creds = credentials::refresh_credentials(state, false).await?;
    let models = models::fetch_catalog(&creds.access_token, creds.account_id.as_deref()).await?;
    credentials::ensure_current(state, &creds).await?;
    Ok(models)
}

/// How a session's code exchange ended.
#[derive(Debug, Clone)]
pub enum ExchangeOutcome {
    Stored(AccountProfile),
    /// The token endpoint refused or failed (`TokenFailure.reason`).
    TokenFailure(String),
    /// Storing failed (e.g. 409 credentials changed).
    Error { status: u16, detail: String },
}

/// One sign-in attempt (`_sessions[session_id]`).
pub struct Session {
    credentials: CredentialSnapshot,
    verifier: String,
    pub state: String,
    server: Option<CallbackServer>,
    exchange: Mutex<Option<watch::Receiver<Option<ExchangeOutcome>>>>,
}

static SESSIONS: LazyLock<Mutex<HashMap<String, Arc<Session>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

fn sessions() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Session>>> {
    SESSIONS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Containers need every address; on a desktop only its own browser calls back, and a firewall
/// would ask about more.
fn callback_address(state: &AppState) -> Ipv4Addr {
    if state.config.desktop { Ipv4Addr::LOCALHOST } else { Ipv4Addr::UNSPECIFIED }
}

/// A started flow: `(session_id, url, callback listener running)`.
pub async fn initiate(state: &AppState) -> ApiResult<(String, String, bool)> {
    let credentials = credentials::current_credentials(state).await?;
    let flow = oauth::create_authorization_flow("pi");
    let server = CallbackServer::start(callback_address(state), flow.state.clone()).await;
    let started = server.is_some();
    let id = uuid::Uuid::new_v4().hyphenated().to_string();
    let session =
        Arc::new(Session { credentials, verifier: flow.verifier, state: flow.state, server, exchange: Mutex::new(None) });
    sessions().insert(id.clone(), session);
    Ok((id, flow.url, started))
}

#[must_use]
pub fn session(id: &str) -> Option<Arc<Session>> {
    sessions().get(id).cloned()
}

impl Session {
    /// The running exchange, if one was started.
    #[must_use]
    pub fn exchange_started(&self) -> Option<watch::Receiver<Option<ExchangeOutcome>>> {
        self.exchange.lock().ok().and_then(|g| g.clone())
    }

    /// The code captured by the callback listener.
    #[must_use]
    pub fn captured_code(&self) -> Option<String> {
        self.server.as_ref().and_then(CallbackServer::code_nowait)
    }
}

/// Start (once) the exchange of `code` for `session`; it runs to completion
/// even if every HTTP caller goes away, then closes the listener and drops
/// the session.
pub fn start_exchange(state: &AppState, id: &str, session: &Arc<Session>, code: String) -> watch::Receiver<Option<ExchangeOutcome>> {
    let mut slot = session.exchange.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(rx) = slot.as_ref() {
        return rx.clone();
    }
    let (tx, rx) = watch::channel(None);
    *slot = Some(rx.clone());
    let (state, id, session) = (state.clone(), id.to_owned(), session.clone());
    tokio::spawn(async move {
        let outcome = match oauth::exchange_authorization_code(&state.http, &code, &session.verifier).await {
            Err(reason) => ExchangeOutcome::TokenFailure(reason),
            Ok(tokens) => match credentials::store_token(&state, &tokens, Some(&session.credentials)).await {
                Ok((_, profile)) => ExchangeOutcome::Stored(profile),
                Err(ApiError::Http { status, detail }) => {
                    ExchangeOutcome::Error { status: status.as_u16(), detail: detail.as_str().unwrap_or_default().to_owned() }
                }
                Err(e) => {
                    tracing::error!(error = %format!("{e:#}"), "storing ChatGPT credentials failed");
                    ExchangeOutcome::Error { status: 500, detail: String::new() }
                }
            },
        };
        if let Some(server) = &session.server {
            server.close();
        }
        {
            let mut map = sessions();
            if map.get(&id).is_some_and(|s| Arc::ptr_eq(s, &session)) {
                map.remove(&id);
            }
        }
        let _ = tx.send(Some(outcome));
    });
    rx
}

/// Wait for an exchange to finish.
pub async fn outcome(mut rx: watch::Receiver<Option<ExchangeOutcome>>) -> ApiResult<ExchangeOutcome> {
    let v = rx.wait_for(Option::is_some).await.map_err(|e| ApiError::Internal(e.into()))?;
    v.clone().ok_or_else(|| ApiError::Internal(anyhow::anyhow!("exchange ended without a result")))
}

impl ExchangeOutcome {
    /// Errors from storing become the route's error.
    pub fn into_result(self) -> ApiResult<Result<AccountProfile, String>> {
        match self {
            Self::Stored(p) => Ok(Ok(p)),
            Self::TokenFailure(r) => Ok(Err(r)),
            Self::Error { status, detail } => Err(ApiError::http(status, detail)),
        }
    }
}
