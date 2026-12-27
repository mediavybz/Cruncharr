# Cruncharr

Cruncharr is a self-hosted app for organizing and maintaining your personal anime media library. It provides a headless backend, a REST API, and a single-page web interface.

## Quick Deploy

### Option 1: Docker Run (Recommended)

```bash
# Create directories
mkdir -p Cruncharr/config Cruncharr/downloads Cruncharr/widevine

# Run the container
docker run -d \
  --name cruncharr \
  -p 8585:8585 \
  -v $(pwd)/Cruncharr/config:/config \
  -v $(pwd)/Cruncharr/downloads:/downloads \
  -v $(pwd)/Cruncharr/widevine:/widevine \
  ghcr.io/mediavybz/cruncharr:latest

# Access the web interface
open http://localhost:8585
```

### Option 2: Docker Compose

```yaml
version: '3.8'

services:
  cruncharr:
    image: ghcr.io/mediavybz/cruncharr:latest
    container_name: cruncharr
    ports:
      - "8585:8585"
    volumes:
      - ./config:/config
      - ./downloads:/downloads
      - ./widevine:/widevine
    environment:
      - CRUNCHYROLL_CONFIG_PATH=/config/cruncharr.yaml
    restart: unless-stopped
```

```bash
docker-compose up -d
```

## First Time Setup

1. **Open the web interface** at `http://your-server:8585`
2. **Browse or search** without signing in. Direct Cruncharr downloads require Premium. With Sonarr enabled, guest and free-account requests can use Sonarr instead.
3. **Configure settings**:
   - Library directory: `/downloads` (inside container)
   - Temp directory: `/tmp/cruncharr`
   - Endpoints: use defaults (recommended)
   - Audio languages: `ja-JP` (Japanese) by default
   - Subtitles: `en-US` (English) by default
   - Adjust these in Settings; changes save automatically
4. **Sign in** under Account to download: enter the code it shows on Crunchyroll's website,
   or use your email address and password. On the command line, `cruncharr login` does the same.

See [Sonarr requests](docs/sonarr-requests.md) for automatic series registration, completed-file imports, and guest requests.

## Stable and beta versions

`master` contains the stable release; [testing](https://github.com/mediavybz/Cruncharr/tree/testing)
contains beta changes. Compare matching branches when checking repository sync.
Use `ghcr.io/mediavybz/cruncharr:testing` to test beta fixes. The `latest` image follows
the stable release.

## Volume Mounts

| Path | Purpose | Required |
|------|---------|----------|
| `/config` | Settings, tokens, catalog/activity history | Yes |
| `/downloads` | Your media library files | Yes |
| `/widevine` | Optional device files, if your source requires them | Optional |

## Hardware Acceleration (GPU)

The image ships a full-GPU **ffmpeg** build (NVIDIA NVENC/CUDA, Intel QSV, AMD
VAAPI/AMF, Vulkan). It is used by **encoding presets** with a hardware encoder,
such as `hevc_nvenc` or `hevc_vaapi` (Settings → Muxing). Pass your GPU into the
container to use one.

**Intel / AMD (VAAPI, QSV, AMF)** — pass the render device:

```yaml
    devices:
      - /dev/dri:/dev/dri
    group_add:
      - "video"
      - "render"
```

**NVIDIA (NVENC/CUDA)** — requires the [NVIDIA Container Toolkit](https://docs.nvidia.com/datacenter/cloud-native/container-toolkit/latest/install-guide.html)
on the host:

```yaml
    deploy:
      resources:
        reservations:
          devices:
            - driver: nvidia
              count: all
              capabilities: [gpu]
```

> The runtime image is Debian-based; ffmpeg is a BtbN GPL build. NVIDIA encode
> needs the host driver injected by the NVIDIA Container Toolkit — the image
> alone does not bundle the driver.

## Configuration

### Config File

Create `config/cruncharr.yaml`:

```yaml
crunchyroll:
  email: "your@email.com"
  password: "yourpassword"
  use_beta_api: true
  stream_endpoint:
    endpoint: tv/android_tv
    use_default: true
    video: true
    audio: true
download:
  output_dir: /downloads
  temp_dir: /tmp/cruncharr
  filename: "${seriesTitle} - S${season}E${episode} [${height}p]"
  quality_video: best
  quality_audio: best
  dub_languages:
    - ja-JP  # Default: Japanese only
  soft_subs:
    - en-US  # Default: English only
  simultaneous_downloads: 2
  simultaneous_processing_jobs: 2
queue:
  persist_queue: false
  auto_download: false
history:
  enabled: true
  remove_missing_episodes: true
```

## Building Images

The Dockerfile supports Linux AMD64 and ARM64. The published images include the
application and its media-processing tools. Use `latest` for stable releases or
`testing` for beta changes. See `scripts/publish-docker.sh` for the build command
and supported arguments.

## API Endpoints

The backend exposes a REST API at `http://localhost:8585/api/v1/`:

- `GET /api/v1/auth/status` - Auth status
- `POST /api/v1/auth/code` - Get a code to confirm on Crunchyroll's website
- `GET /api/v1/auth/code/state` - Whether the code was confirmed
- `POST /api/v1/auth/login` - Sign in with credentials
- `GET /api/v1/queue` - Activity queue
- `POST /api/v1/queue` - Add to queue
- `POST /api/v1/queue/{id}/first` - Start an item before all others that wait
- `DELETE /api/v1/queue/finished` - Take finished items off the list
- `GET /api/v1/series/search?query=QUERY` - Search catalog
- `GET /api/v1/series/{id}/episodes` - Get episodes
- `GET /api/v1/config` - Get configuration
- `POST /api/v1/config` - Update configuration

## Features

- **Web interface**: Single-page app at `/` - search the catalog, browse episodes, manage activity, configure settings
- **Sign-in**: Confirm a code on Crunchyroll's website, or use email and password; the session is renewed automatically
- **Library**: Select episodes with multi-track support and concurrent processing with progress tracking
- **Queue**: Add episodes to a queue, optional automatic processing, filters, and a choice of what comes next
- **History**: Track your catalog, Sonarr integration with matches you can correct, refresh series data, filter by progress and dub language, list every finished download
- **Calendar**: View upcoming release schedule
- **Endpoints**: Configurable device endpoints (Android TV, Web, Console) with working defaults
- **Languages**: Select audio and subtitle languages (default: Japanese audio, English subtitles)
- **Muxing**: Automatic muxing with ffmpeg/mkvtoolnix, MP4/MP3 output options
- **Hardware acceleration**: Full-GPU ffmpeg (NVENC/CUDA, QSV, VAAPI/AMF, Vulkan) for your own encoding presets
- **Themes**: Multiple selectable UI themes (Dark, Light, Cinematic, AMOLED, Nebula, Seerr) with a centralized design-token system
- **Settings**: Full settings panel with library, queue, history, notifications, and appearance options
- **Notifications**: Webhooks for finished and failed downloads, new releases, updates, and a sign-in that expired or works again

## Troubleshooting

### No Audio Track
- Check that `dub_languages` in config includes the item's audio language
- Default is `ja-JP` only - add more languages in Settings if needed

### Sign-in Issues
- Sign out under Account, or delete `config/token_*.json`, to force a fresh sign-in
- Check that the stream endpoint "Use Default" is enabled

### Reset All Settings
- Stop the container
- Delete `config/cruncharr.yaml`
- Restart the container - it will recreate with defaults

### Device Files
- Some sources require `device_private_key.pem` and `device_client_id_blob.bin` in the `widevine/` directory

## Security

Cruncharr is built for **private, self-hosted** use (your LAN, or behind a reverse
proxy). Before exposing it more widely:

- **API key.** The API is unauthenticated by default. If the container is reachable
  from an untrusted network, set the `CRUNCHARR_API_KEY` env var — every `/api/*`
  request must then present it via the `X-Api-Key` header, `Authorization: Bearer
  <key>`, or (only for the browser Server-Sent-Events stream, which cannot send
  headers) the `?apiKey=` query param. The web interface prompts for the key once and
  stores it locally. Health checks stay exempt.
- **Allowed hosts.** Set the `AllowedHosts` env var (semicolon-separated, e.g.
  `192.168.1.10;cruncharr.lan;localhost`) so the server only answers requests addressed
  to it. This stops DNS-rebinding, where a web page you visit points its own hostname
  at your LAN address to reach the API from your browser. State-changing API calls
  issued by other sites' pages are also refused outright (`403`); your own UI and any
  `CORS_ORIGINS` entries are unaffected.
- **Brute-force limits.** Signing in, also with a code, allows 10 attempts per minute per
  client address, and after 30 wrong API keys in a minute further wrong keys from that
  address are delayed and answered `429`. A correct key is never blocked.
- **TLS.** The container serves plain HTTP. Terminate HTTPS at a reverse proxy
  (Caddy / nginx / Traefik) if it leaves your host.
- **Credentials at rest.** The session, any Sonarr/proxy keys, and an email address and
  password given in the settings file or on the command line are kept in `/config` in
  plaintext (file mode `600`) — the same model as Sonarr/Radarr. Protect the `/config`
  volume accordingly. The config API never
  returns secrets (they read back as `[configured]`), and credentials are never
  written to logs.
- **CORS.** Cross-origin API access defaults to `http://localhost:8585`; override
  with the `CORS_ORIGINS` env var (comma-separated) if you serve the UI elsewhere.
- **Outbound calls are guarded.** Webhook URLs are rejected if they resolve to
  private/loopback/link-local addresses (SSRF protection); catalog images are proxied
  and cached server-side only from the source's own image host over HTTPS.

## Development checks

See [development checks](docs/development.md) for build and test prerequisites
and validation commands.

## Credits

This project began as a port of the **Crunchy-Downloader** desktop application by [Crunchy-DL](https://github.com/Crunchy-DL/Crunchy-Downloader). Since 2.0 the server, the web page and the command line are written anew in Rust; the helper program that loads the tracks of an episode still contains code from upstream.

- **Upstream**: https://github.com/Crunchy-DL/Crunchy-Downloader
- **Upstream License**: MIT License (Copyright (c) 2024 Crunchy DL)

## License

MIT License - See upstream [LICENSE](https://github.com/Crunchy-DL/Crunchy-Downloader/blob/master/LICENSE) for full text.
