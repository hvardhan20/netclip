# Netclip

Netclip is a shared browser clipboard for a trusted LAN. Paste text or choose a file and select **Share**. Open the same URL on another device to copy the text or download the file. Open boards refresh every three seconds while visible.

Only the posting browser can remove a clip. The browser stores its identity for the current URL origin. A different browser profile, a different hostname or port, or clearing site data means losing that browser's removal access. Anyone who can reach the app can read and post clips.

Text clips can be up to 64 KiB and files up to 25 MiB each. Clips stay in SQLite across restarts until the posting browser removes them.

## Run locally

From this directory:

```sh
cargo run --locked
```

Open `http://127.0.0.1:8081`. To test from another device on the LAN, start with `NETCLIP_BIND=0.0.0.0:8081 cargo run --locked` and open the host's LAN address on port 8081.

## Container

Build with `docker build -t netclip .`. The image listens on port 8081. Mount persistent storage at `/data`, writable by UID/GID `10001:10001`. For an Unraid deployment, configure the image, port and mount through the Unraid container template. Serve the board through the LAN reverse proxy for HTTPS clipboard support.

| Environment variable | Native default | Container default |
| --- | --- | --- |
| `NETCLIP_BIND` | `127.0.0.1:8081` | `0.0.0.0:8081` |
| `NETCLIP_DATA_DIR` | `data` relative to the working directory | `/data` |
