use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Output, Stdio},
};

use reqwest::{Client, RequestBuilder, StatusCode};
use serde_json::Value;

const BINARY: &str = env!("CARGO_BIN_EXE_netclip");
const OWNER_HEADER: &str = "x-netclip-owner";
const SESSION_HEADER: &str = "x-netclip-session";
const API_OWNER: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

struct Server(Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn cli(origin: &str, config: &Path) -> Command {
    let mut command = Command::new(BINARY);
    command
        .env("NETCLIP_URL", origin)
        .env("NETCLIP_CONFIG_DIR", config)
        .env_remove("NETCLIP_OWNER")
        .env_remove("NETCLIP_SESSION");
    command
}

fn success(output: Output) -> Vec<u8> {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

fn clip_id(output: Output) -> u64 {
    String::from_utf8(success(output))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn start_server(data: &Path) -> (Server, String) {
    let mut server = Server(
        Command::new(BINARY)
            .env("NETCLIP_BIND", "127.0.0.1:0")
            .env("NETCLIP_DATA_DIR", data)
            .env_remove("NETCLIP_URL")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut started = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut started)
        .unwrap();
    let origin = started
        .trim()
        .strip_prefix("Netclip listening on ")
        .expect("server should print its bound address")
        .to_owned();
    (server, origin)
}

#[tokio::test]
async fn cli_and_http_clients_share_content_and_enforce_ownership() {
    let temp = tempfile::tempdir().unwrap();
    let (_server, origin) = start_server(&temp.path().join("data"));
    let origin = origin.as_str();
    let config = temp.path().join("owner");
    let other_config = temp.path().join("other");
    let client = Client::builder().no_proxy().build().unwrap();
    let list_url = format!("{origin}/api/clips");

    assert_eq!(
        client.get(&list_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    success(
        cli(origin, &config)
            .args(["session", "create"])
            .output()
            .unwrap(),
    );
    let status = success(
        cli(origin, &config)
            .args(["session", "status", "--json"])
            .output()
            .unwrap(),
    );
    let session: Value = serde_json::from_slice(&status).unwrap();
    let session_id = session["session_id"].as_str().unwrap();
    let code = session["code"].as_str().unwrap();
    assert_eq!(code.len(), 4);
    assert_eq!(session["device_id"].as_str().unwrap().len(), 64);
    assert_eq!(session["is_owner"], true);
    success(
        cli(origin, &other_config)
            .args(["session", "join", &code.to_lowercase()])
            .output()
            .unwrap(),
    );

    let guest = client
        .post(format!("{origin}/api/session/join"))
        .header(OWNER_HEADER, API_OWNER)
        .json(&serde_json::json!({ "code": code }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(guest["session_id"], session_id);
    assert_eq!(guest["is_owner"], false);
    assert!(guest["code"].is_null());
    let member = |request: RequestBuilder| {
        request
            .header(OWNER_HEADER, API_OWNER)
            .header(SESSION_HEADER, session_id)
    };

    let contents = "  One shared clip\nUnicode: café\n";
    let mut post = cli(origin, &config)
        .arg("post")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    post.stdin
        .take()
        .unwrap()
        .write_all(contents.as_bytes())
        .unwrap();
    let text_id = clip_id(post.wait_with_output().unwrap());
    let text_url = format!("{list_url}/{text_id}");

    let list = member(client.get(&list_url))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(list[0]["text"], contents);
    assert_eq!(list[0]["can_remove"], false);
    assert_eq!(
        client.get(&text_url).send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    let text = member(client.get(&text_url)).send().await.unwrap();
    let outsider = client
        .post(format!("{origin}/api/session"))
        .header(OWNER_HEADER, "f".repeat(64))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_ne!(outsider["session_id"], session_id);
    let unrelated = client
        .get(&text_url)
        .header(OWNER_HEADER, "f".repeat(64))
        .header(SESSION_HEADER, outsider["session_id"].as_str().unwrap())
        .send()
        .await
        .unwrap();
    assert_eq!(unrelated.status(), StatusCode::NOT_FOUND);
    assert_eq!(text.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(text.text().await.unwrap(), contents);
    assert_eq!(
        member(client.get(format!("{text_url}/download")))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NOT_FOUND,
    );

    let forbidden = cli(origin, &other_config)
        .args(["remove", &text_id.to_string()])
        .output()
        .unwrap();
    assert!(!forbidden.status.success());
    assert!(String::from_utf8_lossy(&forbidden.stderr).contains("404"));

    let own_list = success(
        cli(origin, &config)
            .args(["list", "--json"])
            .output()
            .unwrap(),
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&own_list).unwrap()[0]["can_remove"],
        true
    );
    success(
        cli(origin, &config)
            .args(["remove", &text_id.to_string()])
            .output()
            .unwrap(),
    );
    assert_eq!(
        member(client.get(&text_url)).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let api_posted = member(client.post(format!("{list_url}/text")))
        .body(contents)
        .send()
        .await
        .unwrap();
    assert_eq!(api_posted.status(), StatusCode::CREATED);
    let api_id = api_posted.json::<Value>().await.unwrap()["id"].to_string();
    let api_text = success(
        cli(origin, &other_config)
            .args(["get", &api_id])
            .output()
            .unwrap(),
    );
    assert_eq!(api_text, contents.as_bytes());
    success(
        cli(origin, &other_config)
            .env("NETCLIP_OWNER", API_OWNER)
            .env("NETCLIP_SESSION", session_id)
            .args(["remove", &api_id])
            .output()
            .unwrap(),
    );

    let file_bytes = [0, 1, 0xff, 0xfe, b'\n'];
    let source = temp.path().join("café.bin");
    fs::write(&source, file_bytes).unwrap();
    let file_id = clip_id(
        cli(origin, &config)
            .arg("upload")
            .arg(&source)
            .output()
            .unwrap(),
    );
    let file_url = format!("{list_url}/{file_id}");
    let download = member(client.get(format!("{file_url}/download")))
        .send()
        .await
        .unwrap();
    assert_eq!(
        download.headers()["content-type"],
        "application/octet-stream"
    );
    assert!(
        download.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(download.bytes().await.unwrap().as_ref(), file_bytes);

    let target = temp.path().join("received.bin");
    let mut get = cli(origin, &other_config);
    get.args(["get", &file_id.to_string(), "--output"])
        .arg(&target);
    success(get.output().unwrap());
    assert_eq!(fs::read(&target).unwrap(), file_bytes);
    fs::write(&target, b"preserve existing file").unwrap();
    assert!(!get.output().unwrap().status.success());
    assert_eq!(fs::read(&target).unwrap(), b"preserve existing file");

    success(
        cli(origin, &other_config)
            .args(["session", "leave"])
            .output()
            .unwrap(),
    );
    let left = get.output().unwrap();
    assert!(!left.status.success());
    assert!(String::from_utf8_lossy(&left.stderr).contains("401"));
}

#[tokio::test]
async fn legacy_clips_follow_their_device_and_expired_codes_cannot_join() {
    let temp = tempfile::tempdir().unwrap();
    let data = temp.path().join("data");
    fs::create_dir(&data).unwrap();
    let database = rusqlite::Connection::open(data.join("netclip.sqlite3")).unwrap();
    database
        .execute_batch(
            "CREATE TABLE clips (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ', 'now')),
             owner TEXT NOT NULL,
             text TEXT,
             filename TEXT,
             file BLOB
         );",
        )
        .unwrap();
    for (owner, text) in [
        (API_OWNER.to_owned(), "old owner clip"),
        ("a".repeat(64), "old other clip"),
    ] {
        database
            .execute(
                "INSERT INTO clips (owner, text) VALUES (?1, ?2)",
                rusqlite::params![owner, text],
            )
            .unwrap();
    }

    let (_server, origin) = start_server(&data);
    let client = Client::builder().no_proxy().build().unwrap();
    let session_url = format!("{origin}/api/session");
    let list_url = format!("{origin}/api/clips");
    let open = || client.post(&session_url).header(OWNER_HEADER, API_OWNER);
    let session: Value = open()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let session_id = session["session_id"].as_str().unwrap();
    let code = session["code"].as_str().unwrap();
    let read = || {
        client
            .get(&list_url)
            .header(OWNER_HEADER, API_OWNER)
            .header(SESSION_HEADER, session_id)
    };
    let clips: Vec<Value> = read()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clips.len(), 1);
    assert_eq!(clips[0]["id"], 1);
    assert_eq!(clips[0]["text"], "old owner clip");
    assert_eq!(clips[0]["can_remove"], true);

    let join = |code: &str| {
        client
            .post(format!("{session_url}/join"))
            .header(OWNER_HEADER, "b".repeat(64))
            .json(&serde_json::json!({ "code": code }))
    };
    assert_eq!(join(code).send().await.unwrap().status(), StatusCode::OK);
    database
        .execute(
            "UPDATE sessions SET code_expires_at = unixepoch() - 1 WHERE id = ?1",
            [session_id],
        )
        .unwrap();
    assert_eq!(
        join(code).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        client
            .get(&list_url)
            .header(OWNER_HEADER, "b".repeat(64))
            .header(SESSION_HEADER, session_id)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::OK
    );

    let renewed: Value = open()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(renewed["session_id"], session_id);
    assert_ne!(renewed["code"], code);
    let clips: Vec<Value> = read()
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clips.len(), 1);

    let mut limited = false;
    for _ in 0..26 {
        let status = join(code).send().await.unwrap().status();
        if status == StatusCode::TOO_MANY_REQUESTS {
            limited = true;
            break;
        }
        assert_eq!(status, StatusCode::NOT_FOUND);
    }
    assert!(limited);
}
