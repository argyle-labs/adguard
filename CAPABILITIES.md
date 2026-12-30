# adguard — service backend

Pure-Rust plugin (**no bash/compose/provision scripts**) that drives an
already-running AdGuard Home instance over its `/control/*` REST API. HTTP Basic
auth; the client rides orca's `http.request` capability (`delegated-http`), so
the plugin links no reqwest/rustls.

The binary registers one facet, a `ServiceBackend`, and no tools.

## Service backend (`service.*`)
- [x] declares runtimes (docker/podman/lxc/vm), capabilities
      (deploy/backup/restore/configure/status), default port, and `data_paths`
      for the generic pluggable backup
- [ ] `workload_spec` / `configure` / `status` — planned (currently
      `ServiceError::unimplemented`)

## Library code (no tool registration)
- endpoint registry table (`#[endpoint_resource]`, all CRUD tools skipped)
- DNS rewrites: list / add / delete / idempotent set
- status read and DNS-settings read / verified patch

These wait on the route-realizer seam; once it lands on orca main the rewrite
client implements it.

## Provided generically by orca (NO code here)
- endpoint reachability resolution (`route::resolve_reachable` over the `routes` list)
- secret storage/resolution (`adguard.<endpoint>.password`)
- backup / restore of `data_paths`
