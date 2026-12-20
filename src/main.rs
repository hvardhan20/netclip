mod cli;
mod sessions;

use std::{
    env, fs, io,
    path::PathBuf,
    process::ExitCode,
    sync::{Arc, Mutex},
};

use axum::{
    Json, Router,
    body::Bytes,
    extract::{DefaultBodyLimit, Path, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
};
use percent_encoding::{NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

const MAX_FILE_BYTES: usize = 25 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 64 * 1024;
const OWNER_HEADER: &str = "x-netclip-owner";
const FILENAME_HEADER: &str = "x-netclip-filename";

#[derive(Clone)]
struct Store(Arc<Mutex<Connection>>);

impl Store {
    async fn query<T, F>(&self, query: F) -> Result<T, ApiError>
    where
        T: Send + 'static,
        F: FnOnce(&mut Connection) -> rusqlite::Result<T> + Send + 'static,
    {
        let connection = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || {
            let mut connection = connection.lock().map_err(ApiError::internal)?;
            query(&mut connection).map_err(ApiError::internal)
        })
        .await
        .map_err(ApiError::internal)?
    }
}

#[derive(Deserialize, Serialize)]
struct Clip {
    id: i64,
    created_at: String,
    text: Option<String>,
    filename: Option<String>,
    size: Option<i64>,
    can_remove: bool,
}

#[derive(Deserialize, Serialize)]
struct CreatedClip {
    id: i64,
}

pub(crate) struct ApiError(StatusCode, &'static str);

impl ApiError {
    fn internal(error: impl std::fmt::Display) -> Self {
        eprintln!("Netclip database operation failed: {error}");
        Self(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not access the board.",
        )
    }

    fn missing() -> Self {
        Self(
            StatusCode::NOT_FOUND,
            "This item is no longer available to you.",
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, self.1).into_response()
    }
}

fn valid_owner_id(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

async fn list_clips(
    State(store): State<Store>,
    access: sessions::Access,
) -> Result<Json<Vec<Clip>>, ApiError> {
    let clips = store
        .query(move |connection| {
            let mut statement = connection.prepare(
                "SELECT id, created_at, text, filename, length(file), owner = ?1
                 FROM clips WHERE session_id = ?2 ORDER BY id DESC",
            )?;
            statement
                .query_map(params![access.device_id, access.session_id], |row| {
                    Ok(Clip {
                        id: row.get(0)?,
                        created_at: row.get(1)?,
                        text: row.get(2)?,
                        filename: row.get(3)?,
                        size: row.get(4)?,
                        can_remove: row.get(5)?,
                    })
                })?
                .collect()
        })
        .await?;
    Ok(Json(clips))
}

async fn add_text(
    State(store): State<Store>,
    access: sessions::Access,
    body: Bytes,
) -> Result<(StatusCode, Json<CreatedClip>), ApiError> {
    let text = std::str::from_utf8(&body)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or(ApiError(
            StatusCode::BAD_REQUEST,
            "Provide nonempty UTF-8 text.",
        ))?
        .to_owned();
    let id = store
        .query(move |connection| {
            connection.execute(
                "INSERT INTO clips (session_id, owner, text) VALUES (?1, ?2, ?3)",
                params![access.session_id, access.device_id, text],
            )?;
            Ok(connection.last_insert_rowid())
        })
        .await?;
    Ok((StatusCode::CREATED, Json(CreatedClip { id })))
}

async fn add_file(
    State(store): State<Store>,
    access: sessions::Access,
    headers: HeaderMap,
    body: Bytes,
) -> Result<(StatusCode, Json<CreatedClip>), ApiError> {
    let filename = headers
        .get(FILENAME_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| percent_decode_str(value).decode_utf8().ok())
        .filter(|name| {
            !matches!(name.trim(), "" | "." | "..")
                && name.len() <= 255
                && !name.contains(['/', '\\'])
                && !name.chars().any(char::is_control)
        })
        .ok_or(ApiError(
            StatusCode::BAD_REQUEST,
            "Choose a file with a valid name.",
        ))?
        .into_owned();
    let id = store
        .query(move |connection| {
            connection.execute(
                "INSERT INTO clips (session_id, owner, filename, file) VALUES (?1, ?2, ?3, ?4)",
                params![access.session_id, access.device_id, filename, body.as_ref()],
            )?;
            Ok(connection.last_insert_rowid())
        })
        .await?;
    Ok((StatusCode::CREATED, Json(CreatedClip { id })))
}

enum ClipContent {
    Text(String),
    File(String, Vec<u8>),
}

async fn read_content(
    store: Store,
    id: i64,
    session_id: String,
    files_only: bool,
) -> Result<Response, ApiError> {
    let content = store
        .query(move |connection| {
            connection
                .query_row(
                    "SELECT text, filename, file FROM clips
                     WHERE id = ?1 AND session_id = ?2 AND (NOT ?3 OR file IS NOT NULL)",
                    params![id, session_id, files_only],
                    |row| match row.get(0)? {
                        Some(text) => Ok(ClipContent::Text(text)),
                        None => Ok(ClipContent::File(row.get(1)?, row.get(2)?)),
                    },
                )
                .optional()
        })
        .await?
        .ok_or_else(ApiError::missing)?;

    let (filename, contents) = match content {
        ClipContent::Text(text) => return Ok(text.into_response()),
        ClipContent::File(filename, contents) => (filename, contents),
    };
    let encoded = utf8_percent_encode(&filename, NON_ALPHANUMERIC);
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename*=UTF-8''{encoded}"),
            ),
        ],
        contents,
    )
        .into_response())
}

async fn clip_content(
    State(store): State<Store>,
    Path(id): Path<i64>,
    access: sessions::Access,
) -> Result<Response, ApiError> {
    read_content(store, id, access.session_id, false).await
}

async fn download(
    State(store): State<Store>,
    Path(id): Path<i64>,
    access: sessions::Access,
) -> Result<Response, ApiError> {
    read_content(store, id, access.session_id, true).await
}

async fn remove_clip(
    State(store): State<Store>,
    Path(id): Path<i64>,
    access: sessions::Access,
) -> Result<StatusCode, ApiError> {
    let removed = store
        .query(move |connection| {
            connection.execute(
                "DELETE FROM clips WHERE id = ?1 AND session_id = ?2 AND owner = ?3",
                params![id, access.session_id, access.device_id],
            )
        })
        .await?;
    if removed == 0 {
        return Err(ApiError::missing());
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn response_headers(request: axum::extract::Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        ("cache-control", "no-store"),
        ("x-content-type-options", "nosniff"),
        ("cross-origin-resource-policy", "same-origin"),
        ("referrer-policy", "no-referrer"),
        (
            "content-security-policy",
            "default-src 'self'; frame-ancestors 'none'; object-src 'none'; base-uri 'none'; form-action 'self'",
        ),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[tokio::main]
async fn main() -> ExitCode {
    match cli::run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("netclip: {error}");
            ExitCode::FAILURE
        }
    }
}

async fn serve() -> Result<(), Box<dyn std::error::Error>> {
    let data_dir =
        env::var_os("NETCLIP_DATA_DIR").map_or_else(|| PathBuf::from("data"), PathBuf::from);
    fs::create_dir_all(&data_dir)?;
    let mut connection = Connection::open(data_dir.join("netclip.sqlite3"))?;
    connection.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS clips (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
             owner TEXT NOT NULL,
             text TEXT,
             filename TEXT,
             file BLOB,
             CHECK (
                 (text IS NOT NULL AND filename IS NULL AND file IS NULL)
                 OR (text IS NULL AND filename IS NOT NULL AND file IS NOT NULL)
             )
         );",
    )?;
    sessions::initialize(&mut connection)?;
    let store = Store(Arc::new(Mutex::new(connection)));
    let app = Router::new()
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/theme.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/theme.js"),
                )
            }),
        )
        .route(
            "/logo.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../web/logo.png").as_slice(),
                )
            }),
        )
        .route(
            "/favicon.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../web/favicon.png").as_slice(),
                )
            }),
        )
        .route(
            "/app.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/app.css"),
                )
            }),
        )
        .route(
            "/api/session",
            get(sessions::current)
                .post(sessions::create)
                .delete(sessions::leave),
        )
        .route(
            "/api/session/join",
            post(sessions::join).layer(DefaultBodyLimit::max(256)),
        )
        .route("/api/clips", get(list_clips))
        .route(
            "/api/clips/text",
            post(add_text).layer(DefaultBodyLimit::max(MAX_TEXT_BYTES)),
        )
        .route(
            "/api/clips/file",
            post(add_file).layer(DefaultBodyLimit::max(MAX_FILE_BYTES)),
        )
        .route("/api/clips/{id}", get(clip_content).delete(remove_clip))
        .route("/api/clips/{id}/download", get(download))
        .with_state(store)
        .layer(middleware::from_fn(response_headers));

    let bind = env::var("NETCLIP_BIND").unwrap_or_else(|_| "127.0.0.1:8081".into());
    let listener = tokio::net::TcpListener::bind(&bind).await?;
    println!("Netclip listening on http://{}", listener.local_addr()?);
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = terminate.recv() => {},
                _ = tokio::signal::ctrl_c() => {},
            }
            return;
        }
    }
    let _: io::Result<()> = tokio::signal::ctrl_c().await;
}
