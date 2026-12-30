//! AdGuard Home endpoint registry.
//!
//! Endpoints are typed config reconciled by orca; `#[endpoint_resource]` owns
//! their table and generates no tools. [`resolve_config`] turns a registered
//! endpoint into a ready [`AdguardConfig`] for the REST client in the crate root.

use plugin_toolkit::prelude::*;
use plugin_toolkit::secrets::Secret;

use crate::AdguardConfig;

#[endpoint_resource]` owns
//! their table and generates no tools. [`resolve_config`] turns a registered
//! endpoint into a ready [`AdguardConfig`] for the REST client in the crate root.

use plugin_toolkit::prelude::*;
use plugin_toolkit::secrets::Secret;

use crate::AdguardConfig;

// `routes` is a built-in column on every `#[endpoint_resource]` — an ordered
// fallback list (`--route kind=url`, repeatable, e.g. `--route lan=http://host:80`)
// resolved by `route::resolve_reachable`. Each entry's free-form `kind`
// (`fqdn` / `lan` / `tailscale`) doubles as the locality class the fewest-hop
// router consumes.
#[endpoint_resource(plugin = "adguard", skip = "list,detail,create,update,delete")]
pub struct AdguardEndpoint {
    pub name: String,
    #[secret]
    pub username: String,
    #[secret]
    pub password: String,
    pub insecure: bool,
    pub enabled: bool,
}

/// Resolve a registered endpoint into a ready [`AdguardConfig`]: the first reachable
/// base URL (`resolve_reachable` over the endpoint's `routes` fallback list)
/// plus the admin username and password from the secrets store.
pub async fn resolve_config(name: &str) -> Result<AdguardConfig> {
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
                "adguard endpoint '{name}' has no {field} in the secrets store; set its `{field}` secret ref in the endpoint config"
            ),
            None => e,
        }
    })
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
    fn resolve_config_without_a_stored_username_names_the_missing_secret() {
        let e = with_store(None, Some("hunter2"), || block(resolve_config("home"))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "adguard endpoint 'home' has no username in the secrets store; set its `username` secret ref in the endpoint config"
        );
    }

    #[test]
    fn resolve_config_without_a_stored_password_names_the_missing_secret() {
        let e = with_store(Some("admin"), None, || block(resolve_config("home"))).unwrap_err();
        assert_eq!(
            e.to_string(),
            "adguard endpoint 'home' has no password in the secrets store; set its `password` secret ref in the endpoint config"
        );
    }
}
