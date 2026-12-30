<p align="center">
  <img src="assets/icon-256.png" width="120" alt="adguard" />
</p>

# adguard

AdGuard Home is a network-wide DNS server that blocks ads and trackers for every device pointed at it.

A first-party [orca](https://github.com/argyle-labs/orca) plugin: a `ServiceBackend` for AdGuard Home plus a REST client for its DNS rewrites and settings — so you stop hand-editing `AdGuardHome.yaml`.

This repo is **self-contained** — the steps below run adguard **by hand, without orca**. orca then drives it through its generic seams.

---

## Run it without orca

### Docker Compose

```yaml
# compose.yml
services:
  adguard:
    image: adguard/adguardhome:latest
    container_name: adguard
    restart: unless-stopped
    ports:
      - "53:53/tcp"   # DNS
      - "53:53/udp"   # DNS
      - "3000:3000/tcp"   # first-run setup UI (admin moves to :80)
    volumes:
      - ./work:/opt/adguardhome/work   # runtime data, stats, query log
      - ./conf:/opt/adguardhome/conf   # AdGuardHome.yaml
```

```sh
docker compose up -d
```

### Other runtimes

**Podman** — the compose above works with `podman compose up -d`, or run it directly:

```sh
podman run -d --name adguard --restart unless-stopped \
    -p 53:53/tcp \
    -p 53:53/udp \
    -p 3000:3000/tcp \
    -v ./work:/opt/adguardhome/work \
    -v ./conf:/opt/adguardhome/conf \
    adguard/adguardhome:latest
```

**LXC** — on a container-capable LXC (e.g. a Proxmox LXC with nesting enabled) run the same image via Docker/Podman as above, or install adguard from upstream directly on the guest: <https://github.com/AdguardTeam/AdGuardHome>.

**VM** — install adguard from upstream (<https://github.com/AdguardTeam/AdGuardHome>) or run the same container image inside the VM; expose port `53`.

**Unraid** — add via *Community Applications*, or *Docker → Add Container* with image `adguard/adguardhome:latest`, port `53`, and the volume paths above.

### Ports & data

| | |
|---|---|
| Default port | `3000` |
| Upstream | <https://github.com/AdguardTeam/AdGuardHome> |
| Operator notes | [adguard.md](docs/adguard.md) |


### Backup & restore

Back up the config/data volume(s) above — that's the whole service state (stop the container first for a clean copy). Restore by putting them back and starting it.

## With orca

orca drives adguard through the generic `service.*` seam — deploy, backup,
restore, configure, status. The plugin registers no operations of its own.

```sh
orca service.status adguard
orca service.backup adguard
```

Endpoints are typed configuration that orca reconciles: a name, an ordered
`routes` fallback list, and `username` / `password` secret refs resolved from
orca's secrets domain. The REST client (rewrites, status, DNS settings) is
library code awaiting orca's route-realizer seam, which will point DNS names at
their routes.

## Layout

- `src/lib.rs` — the `ServiceBackend` and the AdGuard Home REST client (rewrite/status/DNS-settings ops).
- `src/endpoint.rs` — the `#[endpoint_resource]` registry (no tools) and config resolution.
- `src/main.rs` — the `Plugin` builder entrypoint.
- `docs/` — standalone operator notes.
- `assets/` — plugin icon.
