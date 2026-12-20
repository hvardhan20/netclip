# Netclip

Netclip is a shared clipboard for a trusted LAN. Browser profiles and CLI installations each have a persistent device ID. Select **Open my session** to open your device’s clipboard and get a four-character invite code. On another device, open the same URL and enter that code to join. The browser, CLI, and HTTP API use the same session.

An invite expires after 15 minutes. The owner can renew it, and devices already in the session can stay until they leave. Invite attempts are rate-limited across the server. Serve Netclip on your trusted LAN, with HTTPS when available.

Session members can view and post clips. The device that posted an item can remove it. Each browser profile stores a separate device key for each server origin. Clearing site data loses that identity and its removal access. When upgrading an existing board, earlier clips appear in their posting device’s own session when that device opens it.

Text clips can be up to 64 KiB and files up to 25 MiB each. Clips stay in SQLite across restarts until their owner removes them.

## Run locally

From this directory:

```sh
cargo run --locked
```

Open `http://127.0.0.1:8081`. To test from another device on the LAN, start with `NETCLIP_BIND=0.0.0.0:8081 cargo run --locked` and open the host's LAN address on port 8081.

## CLI

Download the archive for your system from [GitHub Releases](https://github.com/hvardhan20/netclip/releases). Choose `macos-arm64` for Apple Silicon, `macos-x86_64` for Intel Macs, or the corresponding `linux-*` build for Linux. On Windows, choose the `windows-x86_64.zip` archive for Intel or AMD PCs and `windows-arm64.zip` for ARM PCs.

Extract the archive and run `./netclip --help` on macOS or Linux, or `.\netclip.exe --help` in PowerShell on Windows. You can also put the binary on your `PATH` or install from a source checkout with `cargo install --locked --path .`.

Start the server with `netclip serve` or `netclip` on the host. Set `NETCLIP_URL` to the URL you open in the browser. Run `netclip session create` to open this device’s session and show its code. On another device, join with that code before using clipboard commands.

```sh
export NETCLIP_URL=https://netclip.example.com
netclip session join ABCD
netclip session status
clip_id=$(printf 'Move this text to another device\n' | netclip post)
netclip post "Text from an argument"
netclip list
netclip list --json
netclip get "$clip_id"
file_id=$(netclip upload ./photo.jpg)
netclip get "$file_id" --output ./received.jpg
netclip remove "$clip_id"
netclip session leave
```

`--url` overrides `NETCLIP_URL`, which defaults to `http://127.0.0.1:8081`. `post` and `upload` print the new clip ID. `get` writes the exact text or file bytes to standard output unless you use `--output`. An output file must be new. Supply the final HTTPS URL when the reverse proxy redirects HTTP.

The CLI saves its device key and selected session per server origin under `${XDG_CONFIG_HOME:-~/.config}/netclip` on Unix or `%APPDATA%\Netclip` on Windows. Set `NETCLIP_CONFIG_DIR` to choose another directory. For scripts that use both the CLI and API, set `NETCLIP_OWNER` to share the same device key. `NETCLIP_SESSION` optionally overrides the saved session ID.

## HTTP API

Requests go to the same origin as the browser. Every API call uses a stable `X-Netclip-Owner` device key of 64 lowercase hex characters. Generate it once with `openssl rand -hex 32` and store it securely. The server derives a `device_id` from that key.

Use `POST /api/session` to open your device’s clipboard or `POST /api/session/join` with JSON `{"code":"ABCD"}` to join another device’s clipboard. Both return `session_id`, `device_id`, and `is_owner`. The host also receives `code` and `code_expires_at` while the invite is active. Repeat the open request to renew an expired invite.

Send the returned ID in `X-Netclip-Session` along with your device key for clipboard requests and for `GET /api/session` or `DELETE /api/session`. The server checks both headers against the session’s membership. Deleting a session membership leaves its clips in the clipboard.

| Method and path | Request | Success response |
| --- | --- | --- |
| `GET /api/clips` | No body | `200`, newest-first JSON array |
| `POST /api/clips/text` | Raw nonempty UTF-8 body, up to 64 KiB | `201`, JSON `{"id":123}` |
| `POST /api/clips/file` | UTF-8 percent-encoded filename in `X-Netclip-Filename` and raw body up to 25 MiB | `201`, JSON `{"id":123}` |
| `GET /api/clips/{id}` | No body | `200`, raw UTF-8 text or file attachment |
| `GET /api/clips/{id}/download` | No body | `200`, file attachment. Text clips return `404` |
| `DELETE /api/clips/{id}` | Same device key used when posting | `204` |

Each list entry contains `id`, `created_at` (UTC), `text`, `filename`, `size` (file bytes), and `can_remove`. Text clips have null `filename` and `size`. File clips have null `text`. `can_remove` is true only when the supplied owner value matches the posting client.

Missing memberships return `401`. Missing clips, clips from another session, and removal attempts by another client return `404`. Oversized requests return `413`, and the invite rate limit returns `429`.

```sh
# Set NETCLIP_URL and NETCLIP_OWNER in the environment first.
session_id=$(curl --fail-with-body -X POST -H "X-Netclip-Owner: $NETCLIP_OWNER" \
  "$NETCLIP_URL/api/session" | jq -r .session_id)
clip_id=$(curl --fail-with-body -H "X-Netclip-Owner: $NETCLIP_OWNER" -H "X-Netclip-Session: $session_id" \
  -H 'Content-Type: text/plain; charset=utf-8' \
  --data-binary 'A clip from the API' "$NETCLIP_URL/api/clips/text" | jq -r .id)
curl --fail-with-body -H "X-Netclip-Owner: $NETCLIP_OWNER" -H "X-Netclip-Session: $session_id" \
  "$NETCLIP_URL/api/clips/$clip_id"
curl --fail-with-body -X DELETE -H "X-Netclip-Owner: $NETCLIP_OWNER" \
  -H "X-Netclip-Session: $session_id" "$NETCLIP_URL/api/clips/$clip_id"
```

## Container

Build with `docker build -t netclip .`. The image listens on port 8081. Mount persistent storage at `/data`, writable by UID/GID `10001:10001`. For an Unraid deployment, configure the image, port and mount through the Unraid container template. Serve the board through the LAN reverse proxy for HTTPS clipboard support.

| Environment variable | Native default | Container default |
| --- | --- | --- |
| `NETCLIP_BIND` | `127.0.0.1:8081` | `0.0.0.0:8081` |
| `NETCLIP_DATA_DIR` | `data` relative to the working directory | `/data` |
| `NETCLIP_CONFIG_DIR` | Per-user CLI config directory | `/data/cli` |
