//! AdGuard Home REST client.
//!
//! Drives an already-running AdGuard Home instance over its documented
//! `/control/*` REST API — DNS rewrite CRUD plus a status read. HTTP Basic auth.
//!
//! The wire surface is the toolkit's cap-backed HTTP client (`delegated-http`),
//! so every request rides orca's `http.request` capability and this plugin links
//! no reqwest/rustls. Hand-written call sites join their `/control/...` route
//! onto [`Config::base_url`].

#![allow(clippy::disallowed_types)]

pub mod tools;

use plugin_toolkit::reqwest;
use plugin_toolkit::reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use plugin_toolkit::secrets::Secret;
use plugin_toolkit::service::{Runtime, ServiceBackend, ServiceCapability};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use thiserror::Error;
use zeroize::Zeroizing;

/// adguard service backend — AdGuard Home DNS sinkhole.
///
/// Implements `ServiceBackend` so the generic `service.*` tools
/// (deploy/backup/restore/configure/status/connect/sync) drive adguard. This
/// facet is registered ALONGSIDE the `#[orca_tool]` DNS-rewrite surface in
/// [`tools`] — one binary, both facets, via the `Plugin` builder. Modeled on
/// the nfs StorageBackend. See orca/docs/PLUGIN-PROGRAM.md.
///
/// Holds only the provider name; per-instance routes/creds come from the
/// `Routes` the generic `service.*` tools hand each op.
#[derive(Debug, Clone)]
pub struct AdguardBackend {
    provider: &'static str,
}

impl AdguardBackend {
    pub fn new(provider: &'static str) -> Self {
        Self { provider }
    }
}

impl ServiceBackend for AdguardBackend {
    fn provider(&self) -> &str {
        self.provider
    }

    /// Runtimes adguard can be placed on. `service.deploy` hands the
    /// `workload_spec` to a matching deploy target — this backend never
    /// drives pct/docker itself (that mechanic lives in the deploy-target domain).
    fn runtimes(&self) -> Vec<Runtime> {
        vec![Runtime::Docker, Runtime::Podman, Runtime::Lxc, Runtime::Vm]
    }

    fn capabilities(&self) -> Vec<ServiceCapability> {
        vec![
            ServiceCapability::Deploy,
            ServiceCapability::Backup,
            ServiceCapability::Restore,
            ServiceCapability::Configure,
            ServiceCapability::Status,
        ]
    }

    fn default_port(&self) -> u16 {
        3000
    }

    /// In-workload paths holding config/data. This is ALL adguard declares for
    /// backup — the generic pluggable backup (tar for containers/LXC, PBS for
    /// Proxmox guests when available) snapshots these. No backup/restore code
    /// here; those are inherited from ServiceBackend's defaults.
    fn data_paths(&self) -> Vec<String> {
        vec!["/config".to_string()]
    }
}

/// A single DNS rewrite: `domain` → `answer` (an IP or another hostname).
/// Matches AdGuard's `/control/rewrite/*` request/response body verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Rewrite {
    pub domain: String,
    pub answer: String,
}

/// The subset of `/control/status` this plugin surfaces.
#[derive(Debug, Clone, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AdguardServerStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub running: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protection_enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dns_addresses: Vec<String>,
}

#[derive(Debug, Error)]
pub enum AdguardError {
    #[error("adguard transport: {0}")]
    Transport(String),
    #[error("adguard api error (status {status}): {body}")]
    Api { status: u16, body: String },
    #[error("malformed adguard response: {0}")]
    Malformed(String),
}

#[derive(Debug, Clone)]
pub struct AdguardConfig {
    /// Base URL of the AdGuard admin interface (e.g. `http://host:80`). The
    /// `/control/...` API path is joined onto this.
    pub base_url: String,
    pub username: Secret<String>,
    pub password: Secret<String>,
    /// Skip TLS verification (self-signed homelab certs on an https front-end).
    pub insecure: bool,
}

impl AdguardConfig {
    pub fn new(
        base_url: impl Into<String>,
        username: Secret<String>,
        password: Secret<String>,
    ) -> Self {
        Self {
            base_url: base_url.into(),
            username,
            password,
            insecure: false,
        }
    }

    pub fn insecure(mut self, on: bool) -> Self {
        self.insecure = on;
        self
    }

    /// `Basic <base64(user:pass)>` — AdGuard Home's admin auth scheme.
    fn auth_header_value(&self) -> Secret<String> {
        let raw = Zeroizing::new(format!(
            "{}:{}",
            self.username.expose_secret(),
            self.password.expose_secret()
        ));
        Secret::new(format!(
            "Basic {}",
            plugin_toolkit::base64::base64_encode(raw.as_bytes())
        ))
    }

    /// Build the cap-backed HTTP client with the Basic auth header pre-attached
    /// and TLS verification toggled per `insecure`.
    pub fn build_client(&self) -> Result<reqwest::Client, AdguardError> {
        let mut authorization = HeaderValue::from_str(self.auth_header_value().expose_secret())
            .map_err(|e| AdguardError::Transport(format!("client build: {e}")))?;
        authorization.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(HeaderName::from_static("authorization"), authorization);
        reqwest::ClientBuilder::new()
            .default_headers(headers)
            .danger_accept_invalid_certs(self.insecure)
            .build()
            .map_err(|e| AdguardError::Transport(format!("client build: {e}")))
    }

    /// Join a `/control/<path>` API route onto the base URL.
    fn control_url(&self, path: &str) -> String {
        format!(
            "{}/control/{}",
            self.base_url.trim_end_matches('/'),
            path.trim_start_matches('/')
        )
    }
}

fn transport(e: impl std::fmt::Display) -> AdguardError {
    AdguardError::Transport(e.to_string())
}

/// `GET /control/status` — version + running/protection flags.
pub async fn status(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
) -> Result<AdguardServerStatus, AdguardError> {
    let resp = client
        .get(cfg.control_url("status"))
        .send()
        .await
        .map_err(transport)?;
    let status = resp.status();
    let body = resp.text().await.map_err(transport)?;
    if !status.is_success() {
        return Err(AdguardError::Api {
            status: status.as_u16(),
            body,
        });
    }
    plugin_toolkit::serde_json::from_str(&body).map_err(|e| AdguardError::Malformed(e.to_string()))
}

/// `GET /control/rewrite/list` — every configured DNS rewrite.
pub async fn list_rewrites(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
) -> Result<Vec<Rewrite>, AdguardError> {
    let resp = client
        .get(cfg.control_url("rewrite/list"))
        .send()
        .await
        .map_err(transport)?;
    let status = resp.status();
    let body = resp.text().await.map_err(transport)?;
    if !status.is_success() {
        return Err(AdguardError::Api {
            status: status.as_u16(),
            body,
        });
    }
    plugin_toolkit::serde_json::from_str(&body).map_err(|e| AdguardError::Malformed(e.to_string()))
}

/// `POST /control/rewrite/add` — add one rewrite. AdGuard allows duplicate
/// (domain, answer) rows, so callers that want upsert semantics should use
/// [`set_rewrite`].
pub async fn add_rewrite(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
    rewrite: &Rewrite,
) -> Result<(), AdguardError> {
    post_ok(client, &cfg.control_url("rewrite/add"), rewrite).await
}

/// `POST /control/rewrite/delete` — remove the rewrite matching (domain, answer)
/// exactly.
pub async fn delete_rewrite(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
    rewrite: &Rewrite,
) -> Result<(), AdguardError> {
    post_ok(client, &cfg.control_url("rewrite/delete"), rewrite).await
}

/// Idempotent upsert for a domain: drop every existing rewrite for `domain`
/// (any answer), then add the desired one. AdGuard has no direct update verb, so
/// this is the delete-then-add pattern. Returns the applied rewrite.
pub async fn set_rewrite(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
    domain: &str,
    answer: &str,
) -> Result<Rewrite, AdguardError> {
    let existing = list_rewrites(client, cfg).await?;
    for r in existing.iter().filter(|r| r.domain == domain) {
        delete_rewrite(client, cfg, r).await?;
    }
    let desired = Rewrite {
        domain: domain.to_string(),
        answer: answer.to_string(),
    };
    add_rewrite(client, cfg, &desired).await?;
    Ok(desired)
}

pub async fn dns_config(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
) -> Result<plugin_toolkit::serde_json::Value, AdguardError> {
    let resp = client
        .get(cfg.control_url("dns_info"))
        .send()
        .await
        .map_err(transport)?;
    let status = resp.status();
    let body = resp.text().await.map_err(transport)?;
    if !status.is_success() {
        return Err(AdguardError::Api {
            status: status.as_u16(),
            body,
        });
    }
    plugin_toolkit::serde_json::from_str(&body).map_err(|e| AdguardError::Malformed(e.to_string()))
}

pub fn parse_patch(
    raw: &str,
) -> Result<plugin_toolkit::serde_json::Map<String, plugin_toolkit::serde_json::Value>, AdguardError>
{
    match plugin_toolkit::serde_json::from_str(raw) {
        Ok(plugin_toolkit::serde_json::Value::Object(m)) if !m.is_empty() => Ok(m),
        Ok(_) => Err(AdguardError::Malformed(
            "patch must be a non-empty JSON object".into(),
        )),
        Err(e) => Err(AdguardError::Malformed(format!("patch: {e}"))),
    }
}

pub fn untaken(
    patch: &plugin_toolkit::serde_json::Map<String, plugin_toolkit::serde_json::Value>,
    after: &plugin_toolkit::serde_json::Value,
) -> Vec<String> {
    patch
        .iter()
        .filter(|(k, v)| after.get(k.as_str()) != Some(*v))
        .map(|(k, _)| k.clone())
        .collect()
}

pub async fn patch_dns_config(
    client: &reqwest::Client,
    cfg: &AdguardConfig,
    patch: &plugin_toolkit::serde_json::Map<String, plugin_toolkit::serde_json::Value>,
) -> Result<plugin_toolkit::serde_json::Value, AdguardError> {
    post_ok(client, &cfg.control_url("dns_config"), patch).await?;
    let after = dns_config(client, cfg).await?;
    let missed = untaken(patch, &after);
    if !missed.is_empty() {
        return Err(AdguardError::Malformed(format!(
            "adguard did not take dns config keys: {}",
            missed.join(", ")
        )));
    }
    Ok(after)
}

/// POST a JSON body and treat any 2xx as success (AdGuard's write endpoints
/// answer 200 with an empty/uninteresting body).
async fn post_ok<B: Serialize>(
    client: &reqwest::Client,
    url: &str,
    body: &B,
) -> Result<(), AdguardError> {
    let resp = client
        .post(url)
        .json(body)
        .send()
        .await
        .map_err(transport)?;
    let status = resp.status();
    if status.is_success() {
        Ok(())
    } else {
        let body = resp.text().await.unwrap_or_default();
        Err(AdguardError::Api {
            status: status.as_u16(),
            body,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_header_is_basic_scheme() {
        let cfg = AdguardConfig::new(
            "http://host",
            Secret::new("admin".to_owned()),
            Secret::new("s3cret".to_owned()),
        );
        // base64("admin:s3cret")
        assert_eq!(
            cfg.auth_header_value().expose_secret(),
            "Basic YWRtaW46czNjcmV0"
        );
    }

    #[test]
    fn debug_redacts_credentials() {
        let cfg = AdguardConfig::new(
            "http://host",
            Secret::new("admin".to_owned()),
            Secret::new("s3cret".to_owned()),
        );
        let shown = format!("{cfg:?}");
        assert!(
            !shown.contains("admin") && !shown.contains("s3cret"),
            "{shown}"
        );
    }

    #[test]
    fn declares_provider() {
        let b = AdguardBackend::new("adguard");
        assert_eq!(b.provider(), "adguard");
    }

    #[test]
    fn control_url_joins_cleanly() {
        let cfg = AdguardConfig::new(
            "http://host:80/",
            Secret::new("u".to_owned()),
            Secret::new("p".to_owned()),
        );
        assert_eq!(
            cfg.control_url("rewrite/list"),
            "http://host:80/control/rewrite/list"
        );
        assert_eq!(cfg.control_url("/status"), "http://host:80/control/status");
    }

    #[test]
    fn patch_must_be_a_non_empty_object() {
        assert!(parse_patch(r#"{"upstream_dns":["https://dns.example/dns-query"]}"#).is_ok());
        assert!(parse_patch("{}").is_err());
        assert!(parse_patch("[1]").is_err());
        assert!(parse_patch("nope").is_err());
    }

    #[test]
    fn untaken_lists_keys_the_read_back_does_not_match() {
        let patch =
            parse_patch(r#"{"ratelimit":30,"cache_size":4194304,"blocking_mode":"refused"}"#)
                .unwrap();
        let after = plugin_toolkit::serde_json::json!({
            "ratelimit": 30, "cache_size": 1024, "upstream_dns": []
        });
        assert_eq!(untaken(&patch, &after), vec!["blocking_mode", "cache_size"]);
    }
}
