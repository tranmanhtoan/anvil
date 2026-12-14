//! API token routes: create (secret shown once), list, revoke, and `whoami`.
use anvil_protocol::{CreateTokenRequest, CreateTokenResponse, TokenScope, TokensResponse, WhoAmI};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::{Extension, Json};

use crate::auth::{Principal, sha256_hex};
use crate::turn::unix_now;
use crate::{ApiError, AppState};

/// Same generator as the root token: two v4 UUIDs, 244 random bits.
fn new_secret() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

pub(crate) async fn create(
    State(state): State<AppState>,
    Json(req): Json<CreateTokenRequest>,
) -> Result<(StatusCode, Json<CreateTokenResponse>), ApiError> {
    let secret = new_secret();
    let id = state
        .store
        .create_token(&req.label, req.scope, &sha256_hex(&secret), unix_now())?;
    Ok((
        StatusCode::CREATED,
        Json(CreateTokenResponse {
            id,
            token: secret,
            scope: req.scope,
        }),
    ))
}

pub(crate) async fn list(State(state): State<AppState>) -> Result<Json<TokensResponse>, ApiError> {
    Ok(Json(TokensResponse {
        tokens: state.store.list_tokens()?,
    }))
}

pub(crate) async fn revoke(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<StatusCode, ApiError> {
    state.store.revoke_token(&id, unix_now())?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) async fn whoami(Extension(principal): Extension<Principal>) -> Json<WhoAmI> {
    Json(WhoAmI {
        scope: match principal {
            Principal::Admin => TokenScope::Admin,
            Principal::Viewer => TokenScope::Viewer,
        },
    })
}
