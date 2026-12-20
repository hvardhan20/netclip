use std::{
    env,
    error::Error,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use clap::{Parser, Subcommand};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{
    Client, RequestBuilder, Response, Url,
    header::{HeaderMap, HeaderValue},
    redirect::Policy,
};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

use crate::{
    Clip, CreatedClip, FILENAME_HEADER, MAX_FILE_BYTES, MAX_TEXT_BYTES, OWNER_HEADER,
    sessions::{JoinCode, SESSION_HEADER, SessionInfo, device_id, valid_session_id},
};

type CliResult<T = ()> = Result<T, Box<dyn Error>>;

#[derive(Parser)]
#[command(version, about = "Share text and files on your LAN")]
struct Args {
    /// Netclip server URL
    #[arg(
        long,
        global = true,
        env = "NETCLIP_URL",
        default_value = "http://127.0.0.1:8081"
    )]
    url: Url,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the web server (default)
    Serve,
    /// Create, join, or leave a clipboard session
    Session {
        #[command(subcommand)]
        command: SessionCommand,
    },
    /// List clips newest first
    List {
        /// Print the full API response as JSON
        #[arg(long)]
        json: bool,
    },
    /// Post text from an argument or standard input
    Post { text: Option<String> },
    /// Upload a file
    Upload { path: PathBuf },
    /// Retrieve a clip's exact bytes
    Get {
        id: u64,
        /// Save to a new file instead of standard output
        #[arg(short, long)]
        output: Option<PathBuf>,
    },
    /// Remove a clip posted with this CLI identity
    Remove { id: u64 },
}

#[derive(Subcommand)]
enum SessionCommand {
    /// Open this device's session and display its invite code
    Create,
    /// Join another device's session
    Join { code: String },
    /// Show the current session
    Status {
        /// Print the session ID, device ID, and invite details as JSON
        #[arg(long)]
        json: bool,
    },
    /// Leave the current session
    Leave,
}

pub async fn run() -> CliResult {
    let Args { url, command } = Args::parse();
    let command = command.unwrap_or(Command::Serve);
    if matches!(command, Command::Serve) {
        return crate::serve().await;
    }

    if !matches!(url.scheme(), "http" | "https")
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(
            "Provide an HTTP or HTTPS server URL without credentials, a path, query, or fragment."
                .into(),
        );
    }

    let owner = owner_id(&url)?;
    let mut identity = HeaderValue::from_str(&owner)?;
    identity.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(OWNER_HEADER, identity);
    if let Some(session_id) = saved_session(&url, &owner)? {
        headers.insert(SESSION_HEADER, HeaderValue::from_str(&session_id)?);
    }
    let client = Client::builder()
        .default_headers(headers)
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(120))
        .build()?;
    let clips = url.join("/api/clips")?;

    match command {
        Command::Serve => unreachable!(),
        Command::Session { command } => run_session(command, &client, &url, &owner).await?,
        Command::List { json } => {
            let clips: Vec<Clip> = send(client.get(clips)).await?.json().await?;
            let mut output = io::stdout().lock();
            if json {
                serde_json::to_writer(&mut output, &clips)?;
                writeln!(output)?;
            } else {
                for clip in clips {
                    let (kind, detail) = match (clip.filename, clip.text) {
                        (Some(filename), _) => ("file", filename),
                        (_, text) => {
                            let text = text.as_deref().unwrap_or_default();
                            let preview = text
                                .lines()
                                .next()
                                .unwrap_or_default()
                                .chars()
                                .filter(|value| !value.is_control())
                                .take(72)
                                .collect::<String>();
                            ("text", preview)
                        }
                    };
                    let ownership = if clip.can_remove { "mine" } else { "" };
                    writeln!(
                        output,
                        "{:>6}  {kind:<4}  {ownership:<4}  {detail}",
                        clip.id
                    )?;
                }
            }
        }
        Command::Post { text } => {
            let text = match text {
                Some(text) if text.len() <= MAX_TEXT_BYTES => text.into_bytes(),
                Some(_) => return Err("Text clips can be up to 64 KiB.".into()),
                None => read_limited(
                    io::stdin().lock(),
                    MAX_TEXT_BYTES,
                    "Text clips can be up to 64 KiB.",
                )?,
            };
            let response = send(
                client
                    .post(url.join("/api/clips/text")?)
                    .header("content-type", "text/plain; charset=utf-8")
                    .body(text),
            )
            .await?;
            let clip: CreatedClip = response.json().await?;
            writeln!(io::stdout().lock(), "{}", clip.id)?;
        }
        Command::Upload { path } => {
            let filename = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or("Provide a file with a UTF-8 name.")?;
            let file = File::open(&path)?;
            if !file.metadata()?.is_file() {
                return Err("Provide a regular file.".into());
            }
            let body = read_limited(file, MAX_FILE_BYTES, "Files can be up to 25 MiB.")?;
            let response = send(
                client
                    .post(url.join("/api/clips/file")?)
                    .header("content-type", "application/octet-stream")
                    .header(
                        FILENAME_HEADER,
                        utf8_percent_encode(filename, NON_ALPHANUMERIC).to_string(),
                    )
                    .body(body),
            )
            .await?;
            let clip: CreatedClip = response.json().await?;
            writeln!(io::stdout().lock(), "{}", clip.id)?;
        }
        Command::Get { id, output } => {
            let response = send(client.get(url.join(&format!("/api/clips/{id}"))?)).await?;
            if let Some(path) = output {
                let parent = path
                    .parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let mut temporary = NamedTempFile::new_in(parent)?;
                copy_body(response, temporary.as_file_mut()).await?;
                temporary.persist_noclobber(path)?;
            } else {
                copy_body(response, io::stdout().lock()).await?;
            }
        }
        Command::Remove { id } => {
            send(client.delete(url.join(&format!("/api/clips/{id}"))?)).await?;
        }
    }
    Ok(())
}

async fn run_session(
    command: SessionCommand,
    client: &Client,
    url: &Url,
    owner: &str,
) -> CliResult {
    let endpoint = url.join("/api/session")?;
    match command {
        SessionCommand::Create => {
            let session: SessionInfo = send(client.post(endpoint)).await?.json().await?;
            save_session(url, owner, &session.session_id)?;
            print_session(&session, false)?;
        }
        SessionCommand::Join { code } => {
            let session: SessionInfo = send(
                client
                    .post(url.join("/api/session/join")?)
                    .json(&JoinCode { code }),
            )
            .await?
            .json()
            .await?;
            save_session(url, owner, &session.session_id)?;
            print_session(&session, false)?;
        }
        SessionCommand::Status { json } => {
            let session: SessionInfo = send(client.get(endpoint)).await?.json().await?;
            print_session(&session, json)?;
        }
        SessionCommand::Leave => {
            send(client.delete(endpoint)).await?;
            if env::var_os("NETCLIP_SESSION").is_none() {
                match fs::remove_file(session_path(url, owner)?) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
    }
    Ok(())
}

fn print_session(session: &SessionInfo, json: bool) -> CliResult {
    let mut output = io::stdout().lock();
    if json {
        serde_json::to_writer(&mut output, session)?;
        writeln!(output)?;
    } else if let Some(code) = &session.code {
        writeln!(output, "Invite code {code}")?;
    } else if session.is_owner {
        writeln!(
            output,
            "Invite expired. Run netclip session create to renew it."
        )?;
    } else {
        writeln!(output, "Joined session")?;
    }
    Ok(())
}

fn session_path(url: &Url, owner: &str) -> CliResult<PathBuf> {
    let origin = hex::encode(Sha256::digest(url.origin().ascii_serialization()));
    Ok(config_dir()?.join(format!("session-{origin}-{}", device_id(owner))))
}

fn saved_session(url: &Url, owner: &str) -> CliResult<Option<String>> {
    let session = if let Ok(session) = env::var("NETCLIP_SESSION") {
        session
    } else {
        match fs::read_to_string(session_path(url, owner)?) {
            Ok(session) => session,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        }
    };
    if !valid_session_id(&session) {
        return Err("The Netclip session ID is invalid.".into());
    }
    Ok(Some(session))
}

fn save_session(url: &Url, owner: &str, session: &str) -> CliResult {
    if !valid_session_id(session) {
        return Err("The server returned an invalid Netclip session ID.".into());
    }
    let config = config_dir()?;
    fs::create_dir_all(&config)?;
    let mut temporary = NamedTempFile::new_in(config)?;
    temporary.write_all(session.as_bytes())?;
    temporary.persist(session_path(url, owner)?)?;
    Ok(())
}

async fn send(request: RequestBuilder) -> CliResult<Response> {
    let response = request.send().await?;
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    if status.is_redirection() {
        return Err(
            "The server redirected the request. Set NETCLIP_URL or --url to its final URL.".into(),
        );
    }

    let body = response.text().await?;
    let detail = body.trim();
    if detail.is_empty() {
        Err(format!("HTTP {status}").into())
    } else {
        Err(format!("HTTP {status}: {detail}").into())
    }
}

async fn copy_body(mut response: Response, mut output: impl Write) -> CliResult {
    while let Some(chunk) = response.chunk().await? {
        output.write_all(&chunk)?;
    }
    output.flush()?;
    Ok(())
}

fn read_limited(input: impl Read, limit: usize, message: &str) -> CliResult<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(message.into());
    }
    Ok(bytes)
}

fn owner_id(url: &Url) -> CliResult<String> {
    if let Some(owner) = env::var_os("NETCLIP_OWNER") {
        let owner = owner
            .into_string()
            .ok()
            .filter(|owner| crate::valid_owner_id(owner))
            .ok_or("NETCLIP_OWNER must contain exactly 64 lowercase hexadecimal characters.")?;
        return Ok(owner);
    }

    let config = config_dir()?;
    let origin = url.origin().ascii_serialization();
    let path = config.join(format!("owner-{}", hex::encode(Sha256::digest(origin))));
    match fs::read_to_string(&path) {
        Ok(owner) => return validate_owner(owner),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    fs::create_dir_all(&config)?;
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes)?;
    let owner = hex::encode(bytes);
    let mut temporary = NamedTempFile::new_in(config)?;
    temporary.write_all(owner.as_bytes())?;
    temporary.as_file().sync_all()?;
    match temporary.persist_noclobber(&path) {
        Ok(_) => Ok(owner),
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            validate_owner(fs::read_to_string(path)?)
        }
        Err(error) => Err(error.into()),
    }
}

fn validate_owner(owner: String) -> CliResult<String> {
    if crate::valid_owner_id(&owner) {
        Ok(owner)
    } else {
        Err("The saved Netclip identity is invalid. Restore the identity file or use a different NETCLIP_CONFIG_DIR.".into())
    }
}

fn config_dir() -> CliResult<PathBuf> {
    if let Some(path) = env::var_os("NETCLIP_CONFIG_DIR").filter(|path| !path.is_empty()) {
        return Ok(path.into());
    }

    #[cfg(windows)]
    if let Some(path) = env::var_os("APPDATA").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("Netclip"));
    }

    if let Some(path) = env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("netclip"));
    }
    let home = env::var_os("HOME")
        .filter(|path| !path.is_empty())
        .ok_or("Could not locate the Netclip config directory. Set NETCLIP_CONFIG_DIR.")?;
    Ok(PathBuf::from(home).join(".config/netclip"))
}
