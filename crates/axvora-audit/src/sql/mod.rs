//! Optional SQLx-backed tenant audit stores.
//!
//! Pools remain owned by the application composition root. Calling a
//! provider's `Store::install` method is explicit; the host never creates audit
//! tables as an implicit side effect of ordinary startup.

use crate::{AuditError, AuditEvent, AuditRecord, GENESIS_HASH, MAX_AUDIT_EVENT_BYTES};
use axvora_tenancy::TenantId;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SqlDialect {
    #[cfg(feature = "sqlite")]
    Sqlite,
    #[cfg(feature = "postgres")]
    Postgres,
    #[cfg(feature = "mysql")]
    MySql,
}

impl SqlDialect {
    fn placeholder(self, index: usize) -> String {
        let _ = index;
        match self {
            #[cfg(feature = "postgres")]
            Self::Postgres => format!("${index}"),
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "?".to_owned(),
            #[cfg(feature = "mysql")]
            Self::MySql => "?".to_owned(),
        }
    }

    fn ensure_head_sql(self) -> String {
        let values = format!("{}, -1, {}", self.placeholder(1), self.placeholder(2));
        match self {
            #[cfg(feature = "mysql")]
            // A duplicate must acquire an exclusive row lock. INSERT IGNORE
            // takes a shared lock that can deadlock when SELECT FOR UPDATE
            // upgrades it under concurrent appends.
            Self::MySql => format!(
                "INSERT INTO axvora_audit_tenant_heads (tenant, sequence, hash) VALUES ({values}) ON DUPLICATE KEY UPDATE tenant = tenant"
            ),
            #[cfg(feature = "sqlite")]
            Self::Sqlite => format!(
                "INSERT INTO axvora_audit_tenant_heads (tenant, sequence, hash) VALUES ({values}) ON CONFLICT (tenant) DO NOTHING"
            ),
            #[cfg(feature = "postgres")]
            Self::Postgres => format!(
                "INSERT INTO axvora_audit_tenant_heads (tenant, sequence, hash) VALUES ({values}) ON CONFLICT (tenant) DO NOTHING"
            ),
        }
    }

    fn ddl(self) -> &'static [&'static str] {
        #[cfg(feature = "sqlite")]
        const SQLITE: &[&str] = &[
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_heads (
                tenant VARCHAR(64) PRIMARY KEY,
                sequence BIGINT NOT NULL CHECK (sequence >= -1),
                hash VARCHAR(64) NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_events (
                tenant VARCHAR(64) NOT NULL,
                sequence BIGINT NOT NULL CHECK (sequence >= 0),
                event TEXT NOT NULL,
                PRIMARY KEY (tenant, sequence),
                CHECK (length(CAST(event AS BLOB)) <= 61440)
            )",
        ];
        #[cfg(feature = "postgres")]
        const POSTGRES: &[&str] = &[
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_heads (
                tenant VARCHAR(64) PRIMARY KEY,
                sequence BIGINT NOT NULL CHECK (sequence >= -1),
                hash VARCHAR(64) NOT NULL
            )",
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_events (
                tenant VARCHAR(64) NOT NULL,
                sequence BIGINT NOT NULL CHECK (sequence >= 0),
                event TEXT NOT NULL,
                PRIMARY KEY (tenant, sequence),
                CHECK (OCTET_LENGTH(event) <= 61440)
            )",
        ];
        #[cfg(feature = "mysql")]
        const MYSQL: &[&str] = &[
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_heads (
                tenant VARCHAR(64) PRIMARY KEY,
                sequence BIGINT NOT NULL CHECK (sequence >= -1),
                hash VARCHAR(64) NOT NULL
            ) ENGINE=InnoDB",
            "CREATE TABLE IF NOT EXISTS axvora_audit_tenant_events (
                tenant VARCHAR(64) NOT NULL,
                sequence BIGINT NOT NULL CHECK (sequence >= 0),
                event TEXT NOT NULL,
                PRIMARY KEY (tenant, sequence),
                CHECK (OCTET_LENGTH(event) <= 61440)
            ) ENGINE=InnoDB",
        ];
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => SQLITE,
            #[cfg(feature = "postgres")]
            Self::Postgres => POSTGRES,
            #[cfg(feature = "mysql")]
            Self::MySql => MYSQL,
        }
    }

    fn event_byte_length(self) -> &'static str {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "length(CAST(event AS BLOB))",
            #[cfg(feature = "postgres")]
            Self::Postgres => "OCTET_LENGTH(event)",
            #[cfg(feature = "mysql")]
            Self::MySql => "OCTET_LENGTH(event)",
        }
    }

    fn event_byte_count_cast(self) -> &'static str {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => "BIGINT",
            #[cfg(feature = "postgres")]
            Self::Postgres => "BIGINT",
            #[cfg(feature = "mysql")]
            Self::MySql => "SIGNED",
        }
    }

    fn schema_ddl(self) -> &'static str {
        "CREATE TABLE IF NOT EXISTS axvora_audit_schema (version BIGINT PRIMARY KEY CHECK (version = 1))"
    }

    fn record_version_sql(self) -> &'static str {
        match self {
            #[cfg(feature = "mysql")]
            Self::MySql => "INSERT IGNORE INTO axvora_audit_schema (version) VALUES (1)",
            #[cfg(feature = "sqlite")]
            Self::Sqlite => {
                "INSERT INTO axvora_audit_schema (version) VALUES (1) ON CONFLICT DO NOTHING"
            }
            #[cfg(feature = "postgres")]
            Self::Postgres => {
                "INSERT INTO axvora_audit_schema (version) VALUES (1) ON CONFLICT DO NOTHING"
            }
        }
    }

    const SCHEMA_VERSION: i64 = 1;

    fn engine_check_sql(self) -> Option<&'static str> {
        match self {
            #[cfg(feature = "mysql")]
            Self::MySql => Some(
                "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = DATABASE() AND table_name IN ('axvora_audit_tenant_heads', 'axvora_audit_tenant_events') AND engine = 'InnoDB'",
            ),
            #[cfg(feature = "sqlite")]
            Self::Sqlite => None,
            #[cfg(feature = "postgres")]
            Self::Postgres => None,
        }
    }

    fn supports_row_lock(self) -> bool {
        match self {
            #[cfg(feature = "sqlite")]
            Self::Sqlite => false,
            #[cfg(feature = "postgres")]
            Self::Postgres => true,
            #[cfg(feature = "mysql")]
            Self::MySql => true,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Head {
    sequence: i64,
    hash: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct EventPosition {
    sequence: u64,
}

fn broken_chain(sequence: u64) -> AuditError {
    AuditError::BrokenChain { sequence }
}

fn validate_stored_event_size(event_bytes: i64) -> Result<(), AuditError> {
    let size = usize::try_from(event_bytes).map_err(|_| AuditError::EventTooLarge)?;
    if size > MAX_AUDIT_EVENT_BYTES {
        return Err(AuditError::EventTooLarge);
    }
    Ok(())
}

fn parse_event(
    tenant: &TenantId,
    stored_sequence: i64,
    payload: &str,
) -> Result<AuditEvent, AuditError> {
    let event: AuditEvent = serde_json::from_str(payload)
        .map_err(|source| AuditError::storage(source, "decode audit event"))?;
    let sequence = u64::try_from(stored_sequence).map_err(|_| broken_chain(0))?;
    if event.sequence != sequence {
        return Err(broken_chain(sequence));
    }
    if event.tenant.as_deref() != Some(tenant.as_str()) {
        return Err(AuditError::TenantMismatch);
    }
    Ok(event)
}

fn validate_head(
    head: Option<&Head>,
    tail: Option<EventPosition>,
    tail_hash: Option<&str>,
) -> Result<(), AuditError> {
    match (head, tail) {
        (None, None) => Ok(()),
        (None, Some(_)) => Err(broken_chain(0)),
        (Some(head), None) => {
            if head.sequence == -1 && head.hash == GENESIS_HASH {
                Ok(())
            } else {
                Err(broken_chain(0))
            }
        }
        (Some(head), Some(tail)) => {
            let head_sequence = u64::try_from(head.sequence).map_err(|_| broken_chain(0))?;
            if head_sequence == tail.sequence && tail_hash == Some(head.hash.as_str()) {
                Ok(())
            } else {
                Err(broken_chain(tail.sequence))
            }
        }
    }
}

mod backend;

use backend::sql_tenant_audit_store;
sql_tenant_audit_store!(
    feature = "sqlite",
    module = sqlite,
    dialect = SqlDialect::Sqlite,
    pool = sqlx::SqlitePool,
    row = sqlx::sqlite::SqliteRow
);

sql_tenant_audit_store!(
    feature = "postgres",
    module = postgres,
    dialect = SqlDialect::Postgres,
    pool = sqlx::PgPool,
    row = sqlx::postgres::PgRow
);

sql_tenant_audit_store!(
    feature = "mysql",
    module = mysql,
    dialect = SqlDialect::MySql,
    pool = sqlx::MySqlPool,
    row = sqlx::mysql::MySqlRow
);

#[cfg(test)]
#[path = "../sql_tests.rs"]
mod tests;
