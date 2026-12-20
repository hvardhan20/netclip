# Netclip

Netclip is a shared clipboard for a trusted LAN. The browser, CLI, and HTTP API all use the same board. In the browser, paste text or choose a file and select **Share**. Open the same URL on another device to copy the text or download the file. Open boards refresh every three seconds while visible.

Anyone who can reach the app can read and post clips. Removal requires the identity used to post the clip. Each browser profile stores a separate identity for each server origin. Clearing browser site data discards that browser's removal access.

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

Start the server with `netclip serve` or `netclip` on the host. In a terminal on another device, set `NETCLIP_URL` to the same URL you open in the browser.

```sh
export NETCLIP_URL=https://netclip.example.com
clip_id=$(printf 'Move this text to another device\n' | netclip post)
netclip post "Text from an argument"
netclip list
netclip list --json
netclip get "$clip_id"
file_id=$(netclip upload ./photo.jpg)
netclip get "$file_id" --output ./received.jpg
netclip remove "$clip_id"
```

`--url` overrides `NETCLIP_URL`, which defaults to `http://127.0.0.1:8081`. `post` and `upload` print the new clip ID. `get` writes the exact text or file bytes to standard output unless you use `--output`. An output file must be new. Supply the final HTTPS URL when the reverse proxy redirects HTTP.

The CLI creates an identity file per server origin under `${XDG_CONFIG_HOME:-~/.config}/netclip` on Unix or `%APPDATA%\Netclip` on Windows. Set `NETCLIP_CONFIG_DIR` to choose another directory. Keep these identity files to retain removal access when you run the CLI again. For scripts that use both the CLI and API, set `NETCLIP_OWNER` to send the same identity through both clients.

## HTTP API

Requests go to the same origin as the browser. Reads are open to clients that can reach the server. For mutations, keep a stable `X-Netclip-Owner` value for each client. It must be 64 lowercase hex characters. Generate it once with `openssl rand -hex 32` and store it securely. The server checks this value on deletion.

| Method and path | Request | Success response |
| --- | --- | --- |
| `GET /api/clips` | Optional `X-Netclip-Owner` | `200`, newest-first JSON array |
| `POST /api/clips/text` | Owner header and raw nonempty UTF-8 body, up to 64 KiB | `201`, JSON `{"id":123}` |
| `POST /api/clips/file` | Owner header, UTF-8 percent-encoded filename in `X-Netclip-Filename`, and raw file body up to 25 MiB | `201`, JSON `{"id":123}` |
| `GET /api/clips/{id}` | No body | `200`, raw UTF-8 text or file attachment |
| `GET /api/clips/{id}/download` | No body | `200`, file attachment. Text clips return `404` |
| `DELETE /api/clips/{id}` | Same owner header used when posting | `204` |

Each list entry contains `id`, `created_at` (UTC), `text`, `filename`, `size` (file bytes), and `can_remove`. Text clips have null `filename` and `size`. File clips have null `text`. `can_remove` is true only when the supplied owner value matches the posting client.

Invalid inputs return `400`, missing clips and removal attempts by another client return `404`, and oversized bodies return `413`. Error bodies are plain text.

```sh
# Set NETCLIP_URL and NETCLIP_OWNER in the environment first.
clip_id=$(curl --fail-with-body -H "X-Netclip-Owner: $NETCLIP_OWNER" \
  -H 'Content-Type: text/plain; charset=utf-8' \
  --data-binary 'A clip from the API' "$NETCLIP_URL/api/clips/text" | jq -r .id)
curl --fail-with-body "$NETCLIP_URL/api/clips"
curl --fail-with-body "$NETCLIP_URL/api/clips/$clip_id"
curl --fail-with-body -X DELETE -H "X-Netclip-Owner: $NETCLIP_OWNER" \
  "$NETCLIP_URL/api/clips/$clip_id"
```

## Container

Build with `docker build -t netclip .`. The image listens on port 8081. Mount persistent storage at `/data`, writable by UID/GID `10001:10001`. For an Unraid deployment, configure the image, port and mount through the Unraid container template. Serve the board through the LAN reverse proxy for HTTPS clipboard support.

| Environment variable | Native default | Container default |
| --- | --- | --- |
| `NETCLIP_BIND` | `127.0.0.1:8081` | `0.0.0.0:8081` |
| `NETCLIP_DATA_DIR` | `data` relative to the working directory | `/data` |
| `NETCLIP_CONFIG_DIR` | Per-user CLI config directory | `/data/cli` |
