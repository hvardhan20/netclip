use axum::{
    Json,
    extract::{FromRequestParts, State},
    http::{HeaderMap, StatusCode, request::Parts},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{ApiError, OWNER_HEADER, Store, valid_owner_id};

pub(crate) const SESSION_HEADER: &str = "x-netclip-session";
const ALPHABET: &[u8; 32] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
const CODE_SECONDS: i64 = 15 * 60;
const FAILED_JOINS_PER_MINUTE: i64 = 12;

pub(crate) fn device_id(owner: &str) -> String {
    hex::encode(Sha256::digest(owner))
}

pub(crate) fn valid_session_id(value: &str) -> bool {
    value.len() == 32
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn device_key(headers: &HeaderMap) -> Result<&str, ApiError> {
    headers
        .get(OWNER_HEADER)
        .and_then(|value| value.to_str().ok())
        .filter(|value| valid_owner_id(value))
        .ok_or(ApiError(
            StatusCode::UNAUTHORIZED,
            "A valid X-Netclip-Owner device key is required.",
        ))
}

pub(crate) struct Access {
    pub session_id: String,
    pub device_id: String,
}

impl FromRequestParts<Store> for Access {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, store: &Store) -> Result<Self, Self::Rejection> {
        let device_id = device_id(device_key(&parts.headers)?);
        let session_id = parts
            .headers
            .get(SESSION_HEADER)
            .and_then(|value| value.to_str().ok())
            .filter(|value| valid_session_id(value))
            .ok_or_else(join_required)?
            .to_owned();

        store
            .query(move |connection| {
                let joined = connection.query_row(
                    "SELECT EXISTS (
                         SELECT 1 FROM session_members WHERE session_id = ?1 AND device_id = ?2
                     )",
                    params![session_id, device_id],
                    |row| row.get::<_, bool>(0),
                )?;
                Ok(joined.then_some(Self {
                    session_id,
                    device_id,
                }))
            })
            .await?
            .ok_or_else(join_required)
    }
}

fn join_required() -> ApiError {
    ApiError(
        StatusCode::UNAUTHORIZED,
        "Create or join a Netclip session first.",
    )
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SessionInfo {
    pub session_id: String,
    pub device_id: String,
    pub is_owner: bool,
    pub code: Option<String>,
    pub code_expires_at: Option<i64>,
}

#[derive(Deserialize, Serialize)]
pub(crate) struct JoinCode {
    pub code: String,
}

fn info(connection: &Connection, access: Access) -> rusqlite::Result<SessionInfo> {
    connection.query_row(
        "SELECT creator = ?2,
                CASE WHEN creator = ?2 AND code_expires_at > unixepoch() THEN code END,
                CASE WHEN creator = ?2 AND code_expires_at > unixepoch() THEN code_expires_at END
         FROM sessions WHERE id = ?1",
        params![access.session_id, access.device_id],
        |row| {
            Ok(SessionInfo {
                session_id: access.session_id.clone(),
                device_id: access.device_id.clone(),
                is_owner: row.get(0)?,
                code: row.get(1)?,
                code_expires_at: row.get(2)?,
            })
        },
    )
}

pub(crate) async fn create(
    State(store): State<Store>,
    headers: HeaderMap,
) -> Result<Json<SessionInfo>, ApiError> {
    let key = device_key(&headers)?.to_owned();
    let device_id = device_id(&key);
    let entropy = {
        let mut bytes = [0; 48];
        getrandom::fill(&mut bytes).map_err(ApiError::internal)?;
        bytes
    };
    let session = store
        .query(move |connection| {
            let transaction = connection.transaction()?;
            transaction.execute(
                "INSERT INTO sessions (id, creator) VALUES (?1, ?2)
                 ON CONFLICT(creator) DO NOTHING",
                params![hex::encode(&entropy[..16]), device_id],
            )?;
            let (session_id, active) = transaction.query_row(
                "SELECT id, coalesce(code_expires_at > unixepoch(), 0)
                 FROM sessions WHERE creator = ?1",
                [&device_id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, bool>(1)?)),
            )?;

            if !active {
                let mut issued = false;
                for bytes in entropy[16..].chunks_exact(4) {
                    let code: String = bytes
                        .iter()
                        .map(|byte| char::from(ALPHABET[usize::from(*byte & 31)]))
                        .collect();
                    issued = transaction.execute(
                        "INSERT OR IGNORE INTO issued_codes (code) VALUES (?1)",
                        [&code],
                    )? == 1;
                    if issued {
                        transaction.execute(
                            "UPDATE sessions SET code = ?1, code_expires_at = unixepoch() + ?2
                             WHERE id = ?3",
                            params![code, CODE_SECONDS, session_id],
                        )?;
                        break;
                    }
                }
                if !issued {
                    return Ok(None);
                }
            }

            transaction.execute(
                "INSERT OR IGNORE INTO session_members (session_id, device_id) VALUES (?1, ?2)",
                params![session_id, device_id],
            )?;
            transaction.execute(
                "UPDATE clips SET session_id = ?1, owner = ?2 WHERE session_id IS NULL AND owner = ?3",
                params![session_id, device_id, key],
            )?;

            let session = info(&transaction, Access { session_id, device_id })?;
            transaction.commit()?;
            Ok(Some(session))
        })
        .await?
        .ok_or(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "An invite code could not be created. Try again.",
        ))?;
    Ok(Json(session))
}

enum JoinResult {
    Joined(SessionInfo),
    Invalid,
    RateLimited,
}

pub(crate) async fn join(
    State(store): State<Store>,
    headers: HeaderMap,
    Json(input): Json<JoinCode>,
) -> Result<Json<SessionInfo>, ApiError> {
    let device_id = device_id(device_key(&headers)?);
    let code = input.code.trim().to_ascii_uppercase();
    if code.len() != 4 || !code.bytes().all(|byte| ALPHABET.contains(&byte)) {
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Enter a four-character invite code.",
        ));
    }

    let joined = store
        .query(move |connection| {
            let transaction = connection.transaction()?;
            let limited = transaction.query_row(
                "SELECT EXISTS (
                     SELECT 1 FROM join_attempts
                     WHERE minute = unixepoch() / 60 AND failures >= ?1
                 )",
                [FAILED_JOINS_PER_MINUTE],
                |row| row.get::<_, bool>(0),
            )?;
            if limited {
                return Ok(JoinResult::RateLimited);
            }

            let session_id = transaction
                .query_row(
                    "SELECT id FROM sessions WHERE code = ?1 AND code_expires_at > unixepoch()",
                    [code],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            let Some(session_id) = session_id else {
                transaction.execute(
                    "INSERT INTO join_attempts (id, minute, failures) VALUES (1, unixepoch() / 60, 1)
                     ON CONFLICT(id) DO UPDATE SET minute = excluded.minute,
                     failures = CASE WHEN minute = excluded.minute THEN failures + 1 ELSE 1 END",
                    [],
                )?;
                transaction.commit()?;
                return Ok(JoinResult::Invalid);
            };

            transaction.execute(
                "INSERT OR IGNORE INTO session_members (session_id, device_id) VALUES (?1, ?2)",
                params![session_id, device_id],
            )?;
            let session = info(&transaction, Access { session_id, device_id })?;
            transaction.commit()?;
            Ok(JoinResult::Joined(session))
        })
        .await?;

    match joined {
        JoinResult::Joined(session) => Ok(Json(session)),
        JoinResult::Invalid => Err(ApiError(
            StatusCode::NOT_FOUND,
            "Invite code is invalid or expired.",
        )),
        JoinResult::RateLimited => Err(ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Too many incorrect codes. Try again in a minute.",
        )),
    }
}

pub(crate) async fn current(
    State(store): State<Store>,
    access: Access,
) -> Result<Json<SessionInfo>, ApiError> {
    Ok(Json(
        store
            .query(move |connection| info(connection, access))
            .await?,
    ))
}

pub(crate) async fn leave(
    State(store): State<Store>,
    access: Access,
) -> Result<StatusCode, ApiError> {
    store
        .query(move |connection| {
            connection.execute(
                "DELETE FROM session_members WHERE session_id = ?1 AND device_id = ?2",
                params![access.session_id, access.device_id],
            )
        })
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub(crate) fn initialize(connection: &mut Connection) -> rusqlite::Result<()> {
    let transaction = connection.transaction()?;
    transaction.execute_batch(
        "CREATE TABLE IF NOT EXISTS sessions (
             id TEXT PRIMARY KEY,
             creator TEXT NOT NULL UNIQUE,
             code TEXT UNIQUE,
             code_expires_at INTEGER
         );
         CREATE TABLE IF NOT EXISTS session_members (
             session_id TEXT NOT NULL REFERENCES sessions(id),
             device_id TEXT NOT NULL,
             PRIMARY KEY (session_id, device_id)
         );
         CREATE TABLE IF NOT EXISTS issued_codes (
             code TEXT PRIMARY KEY
         );
         CREATE TABLE IF NOT EXISTS join_attempts (
             id INTEGER PRIMARY KEY CHECK (id = 1),
             minute INTEGER NOT NULL,
             failures INTEGER NOT NULL
         );",
    )?;
    let session_column = transaction.query_row(
        "SELECT EXISTS (SELECT 1 FROM pragma_table_info('clips') WHERE name = 'session_id')",
        [],
        |row| row.get::<_, bool>(0),
    )?;
    if !session_column {
        transaction.execute_batch(
            "ALTER TABLE clips ADD COLUMN session_id TEXT REFERENCES sessions(id);",
        )?;
    }
    transaction
        .execute_batch("CREATE INDEX IF NOT EXISTS clips_by_session ON clips(session_id, id);")?;
    transaction.commit()
}
