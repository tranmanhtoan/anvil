//! API tokens. Only the SHA-256 of a token is stored; the secret is shown once at creation.
use anvil_protocol::{TokenInfo, TokenScope};
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

/// `last_used_at` is written at most this often per token.
const TOUCH_EVERY_S: i64 = 60;

fn scope_of(raw: &str) -> StoreResult<TokenScope> {
    TokenScope::parse(raw).ok_or_else(|| StoreError::InvalidEnum(raw.to_string()))
}

impl Store {
    /// Stores `token_sha256` (hex) and returns the new token id.
    pub fn create_token(
        &self,
        label: &str,
        scope: TokenScope,
        token_sha256: &str,
        now: i64,
    ) -> StoreResult<String> {
        let label = label.trim();
        if label.is_empty() || label.chars().count() > 64 {
            return Err(StoreError::Invalid("label must be 1-64 characters".into()));
        }
        let id = Uuid::now_v7().to_string();
        self.with_conn(|c| {
            c.execute(
                "INSERT INTO api_tokens (id, label, token_sha256, scope, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, label, token_sha256, scope.as_str(), now],
            )?;
            Ok(())
        })?;
        Ok(id)
    }

    /// The scope of the live (not revoked) token with this hash. Updates `last_used_at` at
    /// most once a minute.
    pub fn resolve_token(&self, token_sha256: &str, now: i64) -> StoreResult<Option<TokenScope>> {
        self.with_conn(|c| {
            let row: Option<(String, String)> = c
                .query_row(
                    "SELECT id, scope FROM api_tokens WHERE token_sha256 = ?1 AND revoked_at IS NULL",
                    [token_sha256],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()?;
            let Some((id, scope)) = row else {
                return Ok(None);
            };
            c.execute(
                "UPDATE api_tokens SET last_used_at = ?2
                 WHERE id = ?1 AND (last_used_at IS NULL OR last_used_at <= ?2 - ?3)",
                params![id, now, TOUCH_EVERY_S],
            )?;
            Ok(Some(scope_of(&scope)?))
        })
    }

    /// Every token (revoked ones included), newest first. Never returns a secret.
    pub fn list_tokens(&self) -> StoreResult<Vec<TokenInfo>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(
                "SELECT id, label, scope, created_at, last_used_at, revoked_at
                 FROM api_tokens ORDER BY created_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Option<i64>>(4)?,
                    r.get::<_, Option<i64>>(5)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (id, label, scope, created_at, last_used_at, revoked_at) = row?;
                out.push(TokenInfo {
                    id,
                    label,
                    scope: scope_of(&scope)?,
                    created_at,
                    last_used_at,
                    revoked_at,
                });
            }
            Ok(out)
        })
    }

    /// Idempotent: revoking a revoked or unknown token succeeds.
    pub fn revoke_token(&self, id: &str, now: i64) -> StoreResult<()> {
        self.with_conn(|c| {
            c.execute(
                "UPDATE api_tokens SET revoked_at = ?2 WHERE id = ?1 AND revoked_at IS NULL",
                params![id, now],
            )?;
            Ok(())
        })
    }
}
