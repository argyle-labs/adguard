//! AdGuard Home tool surface.
//!
//! Endpoint registry: `adguard.{list, detail, create, update, delete}` —
//! generated wholesale by `#[endpoint_resource]` (row struct, db helpers, schema
//! fragment, args/output types, and the five `#[orca_tool]` fns).
//!
//! Hand-written tools over the `/control/*` REST API:
//!   - `adguard.rewrite.list`     list DNS rewrites for an endpoint
//!   - `adguard.rewrite.add`      add one rewrite
//!   - `adguard.rewrite.delete`   delete the rewrite matching (domain, answer)
//!   - `adguard.rewrite.set`      idempotent upsert: point `domain` at `answer`
//!   - `adguard.status`           version + running/protection flags
//!   - `adguard.dns_config.get`   DNS server settings (`/control/dns_info`)
//!   - `adguard.dns_config.set`   partial update of DNS settings, verified by read-back
//!
//! Imports flow through `plugin_toolkit::prelude::*` only.

use plugin_toolkit::prelude::*;
use plugin_toolkit::secrets::Secret;

use crate::{AdguardConfig, AdguardServerStatus, Rewrite};

// ═══════════════════════════════════════════════════════════════════════════
// adguard.{list,detail,create,update,delete} — endpoint registry CRUD.
// ═══════════════════════════════════════════════════════════════════════════

// `routes` is a built-in column on every `#[endpoint_resource]` — an ordered
// fallback list (`--route kind=url`, repeatable, e.g. `--route lan=http://host:80`)
// resolved by `route::resolve_reachable`. Each entry's free-form `kind`
// (`fqdn` / `lan` / `tailscale`) doubles as the locality class the fewest-hop
// router consumes.
#[endpoint_resource(plugin = "adguard")]
pub struct AdguardEndpoint {
    pub name: String,
    #[secret]
    pub username: String,
    #[secret]
    pub password: String,
    pub insecure: bool,
    pub enabled: bool,
}

// ── HTTP client helper ─────────────────────────────────────────────────────

/// Resolve a registered endpoint into a ready [`AdguardConfig`]: the first reachable
/// base URL (`resolve_reachable` over the endpoint's `routes` fallback list)
/// plus the admin username and password from the secrets store.
pub(crate) async fn resolve_config(name: &str) -> Result<AdguardConfig> {
    let row = endpoint_db::require(name)?;
    let credentials = Credentials::resolve(name)?;
    let base_url = route::resolve_reachable(name, &row.routes, row.insecure).await?;
    Ok(
        AdguardConfig::new(base_url, credentials.username, credentials.password)
            .insecure(row.insecure),
    )
}

struct Credentials {
    username: Secret<String>,
    password: Secret<String>,
}

impl Credentials {
    fn resolve(name: &str) -> Result<Self> {
        Ok(Self {
            username: resolve_credential(name, "username")?,
            password: resolve_credential(name, "password")?,
        })
    }
}

fn resolve_credential(name: &str, field: &str) -> Result<Secret<String>> {
    plugin_toolkit::secrets::resolve_scoped("adguard", name, field).map_err(|e| {
        match e.downcast_ref::<plugin_toolkit::secrets::MissingSecret>() {
            Some(_) => anyhow!(
                "adguard endpoint '{name}' has no {field} in the secrets store; run `orca adguard update name={name} {field}=op://<vault>/<item>/{field}`"
            ),
            None => e,
        }
    })
}

// ═══════════════════════════════════════════════════════════════════════════
// adguard.status
// ═══════════════════════════════════════════════════════════════════════════

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct AdguardEndpointArgs {
    /// Registered adguard endpoint name.
    #[arg(long)]
    pub name: String,
}

#[orca_tool(
    id = "01a26806-3117-7d14-b44f-d4bae00da4ef",
    domain = "adguard",
    verb = "status",
    role = "any",
    description = "Read an AdGuard Home instance's version and running/protection status."
)]
async fn adguard_status(args: AdguardEndpointArgs, _ctx: &ToolCtx) -> Result<AdguardServerStatus> {
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    Ok(crate::status(&client, &cfg).await?)
}

// ═══════════════════════════════════════════════════════════════════════════
// adguard.rewrite.list
// ═══════════════════════════════════════════════════════════════════════════

#[orca_tool(
    id = "01a26806-3117-7c86-bced-4808fa98af45",
    domain = "adguard",
    verb = "rewrite.list",
    role = "any",
    description = "List every DNS rewrite configured on an AdGuard Home instance."
)]
async fn adguard_rewrite_list(args: AdguardEndpointArgs, _ctx: &ToolCtx) -> Result<Vec<Rewrite>> {
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    Ok(crate::list_rewrites(&client, &cfg).await?)
}

// ═══════════════════════════════════════════════════════════════════════════
// adguard.rewrite.add / adguard.rewrite.delete
// ═══════════════════════════════════════════════════════════════════════════

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct RewriteArgs {
    /// Registered adguard endpoint name.
    #[arg(long)]
    pub name: String,
    /// The domain to rewrite (e.g. `service.example.com`).
    #[arg(long)]
    pub domain: String,
    /// The answer the domain resolves to (an IP or another hostname).
    #[arg(long)]
    pub answer: String,
}

#[orca_tool(
    id = "01a26806-3117-7ab9-9dd3-a73e19a6d71b",
    domain = "adguard",
    verb = "rewrite.add",
    data_mutation = true,
    description = "[MUTATES STATE] Add a DNS rewrite. AdGuard permits duplicate (domain, answer) rows — use `adguard.rewrite.set` for idempotent upsert semantics."
)]
async fn adguard_rewrite_add(args: RewriteArgs, _ctx: &ToolCtx) -> Result<Rewrite> {
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    let rewrite = Rewrite {
        domain: args.domain,
        answer: args.answer,
    };
    crate::add_rewrite(&client, &cfg, &rewrite).await?;
    Ok(rewrite)
}

#[orca_tool(
    id = "01a26806-3117-7354-b25e-7d2948466488",
    domain = "adguard",
    verb = "rewrite.delete",
    data_mutation = true,
    description = "[MUTATES STATE] Delete the DNS rewrite matching (domain, answer) exactly."
)]
async fn adguard_rewrite_delete(args: RewriteArgs, _ctx: &ToolCtx) -> Result<Rewrite> {
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    let rewrite = Rewrite {
        domain: args.domain,
        answer: args.answer,
    };
    crate::delete_rewrite(&client, &cfg, &rewrite).await?;
    Ok(rewrite)
}

// ═══════════════════════════════════════════════════════════════════════════
// adguard.rewrite.set — idempotent upsert
// ═══════════════════════════════════════════════════════════════════════════

#[orca_tool(
    id = "01a26806-3117-7995-8258-57eede477bc2",
    domain = "adguard",
    verb = "rewrite.set",
    data_mutation = true,
    description = "[MUTATES STATE] Point `domain` at `answer`, dropping any existing rewrites for `domain` first. Idempotent — the common \"point a name at an IP\" operation."
)]
async fn adguard_rewrite_set(args: RewriteArgs, _ctx: &ToolCtx) -> Result<Rewrite> {
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    Ok(crate::set_rewrite(&client, &cfg, &args.domain, &args.answer).await?)
}

// ═══════════════════════════════════════════════════════════════════════════
// adguard.dns_config.get / adguard.dns_config.set
// ═══════════════════════════════════════════════════════════════════════════

#[orca_tool(
    id = "01a26806-3117-7f29-a588-70a237b90a66",
    domain = "adguard",
    verb = "dns_config.get",
    role = "any",
    description = "Read the DNS server settings (upstreams, bootstrap, cache, rate limit, blocking mode, ...) as AdGuard Home reports them."
)]
async fn adguard_dns_config_get(
    args: AdguardEndpointArgs,
    _ctx: &ToolCtx,
) -> Result<plugin_toolkit::serde_json::Value> {
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    Ok(crate::dns_config(&client, &cfg).await?)
}

#[derive(clap::Args, Serialize, Deserialize, JsonSchema)]
pub struct DnsConfigSetArgs {
    /// Registered adguard endpoint name.
    #[arg(long)]
    pub name: String,
    /// JSON object of `dns_info` keys to change, e.g.
    /// `{"upstream_dns":["https://dns.example/dns-query"],"cache_size":4194304}`.
    /// Keys not given keep their values.
    #[arg(long)]
    pub patch: String,
}

#[orca_tool(
    id = "01a26806-3117-732e-a750-533d344b5dff",
    domain = "adguard",
    verb = "dns_config.set",
    data_mutation = true,
    description = "[MUTATES STATE] Change the given DNS settings through `/control/dns_config`, then read them back and fail unless every patched key took. Returns the settings after the change."
)]
async fn adguard_dns_config_set(
    args: DnsConfigSetArgs,
    _ctx: &ToolCtx,
) -> Result<plugin_toolkit::serde_json::Value> {
    let patch = crate::parse_patch(&args.patch)?;
    let cfg = resolve_config(&args.name).await?;
    let client = cfg.build_client()?;
    Ok(crate::patch_dns_config(&client, &cfg, &patch).await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    fn endpoint_row() -> plugin_toolkit::serde_json::Value {
        let text = |v: &str| json!({ "t": "text", "v": v });
        json!({
            "id": text("01"),
            "provider": text("adguard"),
            "name": text("home"),
            "routes": text(r#"[{"kind":"lan","scheme":"http","value":"adguard.lan","port":80}]"#),
            "enabled": { "t": "bool", "v": true },
            "auth_principal": { "t": "null" },
            "insecure": { "t": "bool", "v": false },
            "config": text("{}"),
            "updated_at": { "t": "int", "v": 0 },
        })
    }

    fn with_store<T>(
        username: Option<&'static str>,
        password: Option<&'static str>,
        body: impl FnOnce() -> T,
    ) -> T {
        plugin_toolkit::capsink::with_cap_sink(
            Box::new(move |cap: &str, req: &str| {
                let req: plugin_toolkit::serde_json::Value =
                    plugin_toolkit::serde_json::from_str(req).map_err(|e| e.to_string())?;
                let value = match (cap, req["op"].as_str(), req["name"].as_str()) {
                    ("db.op", _, _) => {
                        return Ok(json!({ "rows": [endpoint_row()], "affected": 0 }).to_string())
                    }
                    ("secret.op", Some("get"), Some("adguard.home.username")) => username,
                    ("secret.op", Some("get"), Some("adguard.home.password")) => password,
                    other => return Err(format!("unexpected capability call {other:?}")),
                };
                Ok(json!({ "value": value, "found": value.is_some() }).to_string())
            }),
            body,
        )
    }

    #[test]
    fn resolve_config_reads_both_credentials_from_the_secrets_store() {
        let cfg = with_store(Some("admin"), Some("hunter2"), || {
            block(resolve_config("home"))
        })
        .unwrap();
        assert_eq!(cfg.base_url, "http://adguard.lan:80");
        assert_eq!(cfg.username.expose_secret(), "admin");
        assert_eq!(cfg.password.expose_secret(), "hunter2");
    }

    #[test]
    fn resolve_config_uses_the_value_the_secrets_store_returns() {
        let cfg = with_store(Some("dns-admin"), Some("hunter2"), || {
            block(resolve_config("home"))
        })
        .unwrap();
        assert_eq!(cfg.username.expose_secret(), "dns-admin");
    }

    #[test]
    fn resolve_config_without_a_stored_username_names_the_update_command() {
        let e = with_store(None, Some("hunter2"), || block(resolve_config("home"))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "adguard endpoint 'home' has no username in the secrets store; run `orca adguard update name=home username=op://<vault>/<item>/username`"
        );
    }

    #[test]
    fn resolve_config_without_a_stored_password_names_the_update_command() {
        let e = with_store(Some("admin"), None, || block(resolve_config("home"))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "adguard endpoint 'home' has no password in the secrets store; run `orca adguard update name=home password=op://<vault>/<item>/password`"
        );
    }
}
