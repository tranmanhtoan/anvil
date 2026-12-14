//! Registered remote `anvild` instances. Their tokens are not stored here (see the daemon).
use anvil_protocol::FleetInstance;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use crate::{Store, StoreError, StoreResult};

/// A fleet row plus the optional pinned CA certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FleetRow {
    pub instance: FleetInstance,
    pub ca_pem: Option<String>,
}

fn row_of(r: &rusqlite::Row<'_>) -> rusqlite::Result<FleetRow> {
    Ok(FleetRow {
        instance: FleetInstance {
            id: r.get(0)?,
            name: r.get(1)?,
            base_url: r.get(2)?,
            allow_plain_http: r.get::<_, i64>(4)? != 0,
            created_at: r.get(5)?,
        },
        ca_pem: r.get(3)?,
    })
}

const COLS: &str = "id, name, base_url, ca_pem, allow_plain_http, created_at";

impl Store {
    /// A duplicate name is `StoreError::Conflict`.
    pub fn create_fleet_instance(
        &self,
        name: &str,
        base_url: &str,
        ca_pem: Option<&str>,
        allow_plain_http: bool,
        now: i64,
    ) -> StoreResult<FleetInstance> {
        let id = Uuid::now_v7().to_string();
        self.with_conn(|c| {
            let exists: Option<i64> = c
                .query_row(
                    "SELECT 1 FROM fleet_instances WHERE name = ?1",
                    [name],
                    |r| r.get(0),
                )
                .optional()?;
            if exists.is_some() {
                return Err(StoreError::Conflict(format!(
                    "a fleet instance named '{name}' already exists"
                )));
            }
            c.execute(
                "INSERT INTO fleet_instances (id, name, base_url, ca_pem, allow_plain_http, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![id, name, base_url, ca_pem, allow_plain_http as i64, now],
            )?;
            Ok(())
        })?;
        Ok(FleetInstance {
            id,
            name: name.into(),
            base_url: base_url.into(),
            allow_plain_http,
            created_at: now,
        })
    }

    pub fn list_fleet_instances(&self) -> StoreResult<Vec<FleetInstance>> {
        self.with_conn(|c| {
            let mut stmt = c.prepare(&format!(
                "SELECT {COLS} FROM fleet_instances ORDER BY created_at, id"
            ))?;
            let rows = stmt.query_map([], row_of)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?.instance);
            }
            Ok(out)
        })
    }

    pub fn get_fleet_instance(&self, id: &str) -> StoreResult<FleetRow> {
        self.with_conn(|c| {
            c.query_row(
                &format!("SELECT {COLS} FROM fleet_instances WHERE id = ?1"),
                [id],
                row_of,
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("fleet instance {id}")))
        })
    }

    /// Returns whether a row was removed.
    pub fn delete_fleet_instance(&self, id: &str) -> StoreResult<bool> {
        self.with_conn(|c| Ok(c.execute("DELETE FROM fleet_instances WHERE id = ?1", [id])? > 0))
    }
}
