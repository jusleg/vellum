<p>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="web/icon-dark.png">
    <img src="web/icon-light.png" alt="Vellum" width="72" height="72">
  </picture>
</p>

# Vellum

Run your own [TRMNL](https://usetrmnl.com/) server. Vellum renders e-ink screens in Rust, stores layouts and schedules in SQLite and serves images to stock TRMNL firmware. It runs as a single binary without a browser.

Thanks to the team behind [Terminus](https://github.com/usetrmnl/terminus), the TRMNL server that inspired Vellum. Start with Terminus if you use HTML, CSS or Liquid plugins.

## Install with an agent

Paste this prompt into Codex, Claude Code or another tool that supports [Agent Skills](https://skills.sh).

```text
Install the Vellum skill with `npx skills add jusleg/vellum --skill vellum` and follow its instructions. Help me choose between Docker Compose and Proxmox LXC, set up HTTPS and OIDC, pair my TRMNL and connect MCP. Show me a preview of my first screen before saving it.
```

To install the [skill](skills/vellum/SKILL.md) yourself, run `npx skills add jusleg/vellum --skill vellum`.

## Installation guide

Read the [pairing instructions](skills/vellum/references/trmnl-pairing.md) or run `sh site/build.sh` and open `.artifacts/site/index.html` for the illustrated Docker Compose guide.

## Screen examples

| Homelab Command Center (`1872×1404`, 2-bit Grayscale) | Local Weather (`800×480`, 1-bit B&W) |
| :---: | :---: |
| ![Homelab Command Center 2-bit grayscale e-ink render](crates/vellum-render/tests/golden/homelab_command_1872x1404_2bit.png) | ![Local Weather 1-bit e-ink render](crates/vellum-render/tests/golden/weather_800x480_1bit.png) |
| **Infrastructure & Top Containers (`800×480`, 1-bit B&W)** | **Critical Alert Override (`800×480`, 1-bit B&W)** |
| ![Infrastructure and Top Containers 1-bit e-ink render](crates/vellum-render/tests/golden/infra_containers_800x480_1bit.png) | ![Critical Alert Override 1-bit e-ink render](crates/vellum-render/tests/golden/alert_pin_800x480_1bit.png) |

## Connect an agent

Point your MCP client at `https://vellum.example.com/mcp` with your hostname. Sign in through OIDC and approve the permissions you need. Clients without OAuth can use a static MCP token from `/ui/tokens`. Static tokens grant access to all 18 tools.

> Preview a weather screen for my desk display. After I approve it, add it to the weekday playlist between 7 and 9 am.

## Combine live data on a screen

A screen can show the temperature from `weather.local` and power use from `home.energy`. Create each source once with `vellum_upsert_source` — either **polled automatically** from any HTTP JSON API (`poll_url` + `poll_interval_secs`, e.g. Open-Meteo) or **pushed** via MCP / a scoped `POST /api/sources/{name}` webhook token.

Each push replaces one source's latest reading. Every screen that uses it picks up the change on its next render. Rolling back a layout keeps the latest readings. Screens can bind text fields, sparkline/bar-chart arrays, or opt into bounded Liquid conditionals and loops (`definition.sources`). See the [two-source & Liquid examples](skills/vellum/references/mcp-and-webhooks.md#named-sources).

## Rendering and operations

- Build screens with JSON components, starter presets, sanitized SVG or raster images. Vellum renders black and white or four shades of gray at the device resolution.
- Set playlists, quiet hours and alert priorities in the admin UI. Vellum never asks the device to update or reset its firmware.
- Send preset updates to `POST /api/webhooks/:slug`. A preset can pin an outage alert and clear it on recovery.
- Track battery voltage, Wi-Fi signal and render time with Prometheus and the [Grafana dashboard](deploy/grafana-dashboard.json).

## Architecture

See [SPEC.md](SPEC.md) for the full protocol, schema, DSL, MCP tool contracts, and security model, [docs/verification.md](docs/verification.md) for formal invariants, and [ROADMAP.md](ROADMAP.md) for project milestones.

```text
crates/
  vellum-core/     Shared types, E-Ink DSL schema, TRMNL protocol structs, pure Smart Scheduler
  vellum-render/   DSL -> SVG compiler, SVG sanitizer, resvg rasterizer, 1-bit/2-bit dithering
  vellum-store/    SQLite WAL persistence, migrations, revisions/undo, telemetry, OAuth/OIDC tokens
  vellum-server/   Axum HTTP server: TRMNL API, webhooks, OIDC, /mcp, /metrics, embedded Admin UI
deploy/            Distroless Dockerfile, compose.example.yaml, proxmox-lxc.sh, Grafana dashboard
skills/vellum/     Self-contained end-user AI agent skill (deploy, pairing, OIDC, MCP, monitoring)
```

## Quickstart

### Docker Compose (Recommended)

```sh
cp deploy/compose.example.yaml compose.yaml
# Set OIDC_CLIENT_ID / OIDC_CLIENT_SECRET in .env and edit URLs in compose.yaml.
docker compose up -d
curl -fsS http://127.0.0.1:2300/up
```

### Proxmox VE LXC

Run on a Proxmox VE host as `root`:

```sh
CTID=210 BRIDGE=vmbr0 STORAGE=local-lvm ./deploy/proxmox-lxc.sh
```

See [`skills/vellum/references/deploy-docker.md`](skills/vellum/references/deploy-docker.md) and [`skills/vellum/references/deploy-proxmox-lxc.md`](skills/vellum/references/deploy-proxmox-lxc.md) for complete production guides.

### Local Development

`vellum-server` reads process environment variables directly (it does not load `.env` automatically). For localhost-only development with OIDC disabled:

```sh
VELLUM_BIND_ADDR=127.0.0.1:2300 VELLUM_AUTH_MODE=none cargo run -p vellum-server
```

Run the full quality gate (format, Clippy `-D warnings`, unit/integration/model/golden tests, and bounded TLC):

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
PROPTEST_CASES=256 cargo test --workspace
just tla
```

## License

[MIT](LICENSE)
