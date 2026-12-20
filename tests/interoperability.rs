use std::{
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Child, Command, Output, Stdio},
};

use reqwest::{Client, StatusCode};
use serde_json::Value;

const BINARY: &str = env!("CARGO_BIN_EXE_netclip");
const OWNER_HEADER: &str = "x-netclip-owner";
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
        .env_remove("NETCLIP_OWNER");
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

#[tokio::test]
async fn cli_and_http_clients_share_content_and_enforce_ownership() {
    let temp = tempfile::tempdir().unwrap();
    let mut server = Server(
        Command::new(BINARY)
            .env("NETCLIP_BIND", "127.0.0.1:0")
            .env("NETCLIP_DATA_DIR", temp.path().join("data"))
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
        .expect("server should print its bound address");
    let config = temp.path().join("owner");
    let other_config = temp.path().join("other");
    let client = Client::builder().no_proxy().build().unwrap();
    let list_url = format!("{origin}/api/clips");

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

    let list = client
        .get(&list_url)
        .header(OWNER_HEADER, API_OWNER)
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(list[0]["text"], contents);
    assert_eq!(list[0]["can_remove"], false);
    let text = client.get(&text_url).send().await.unwrap();
    assert_eq!(text.headers()["content-type"], "text/plain; charset=utf-8");
    assert_eq!(text.text().await.unwrap(), contents);
    assert_eq!(
        client
            .get(format!("{text_url}/download"))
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
        client.get(&text_url).send().await.unwrap().status(),
        StatusCode::NOT_FOUND
    );

    let api_posted = client
        .post(format!("{list_url}/text"))
        .header(OWNER_HEADER, API_OWNER)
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
    let download = client
        .get(format!("{file_url}/download"))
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
}
