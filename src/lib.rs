#![allow(clippy::disallowed_types)]

use plugin_toolkit::anyhow::{anyhow, bail, Result};
use plugin_toolkit::contract::config::OrcaEnv;
use plugin_toolkit::contract::dns::{DnsProvider, DnsRecord, DnsRewrite, DnsUpstreams};
use plugin_toolkit::contract::BoxFuture;
use plugin_toolkit::instances::{instances, InstanceConfig, PluginInstance};
use plugin_toolkit::reqwest;
use plugin_toolkit::secrets::{get_required, Secret};
use plugin_toolkit::serde_json::{self, json, Value};
use plugin_toolkit::service::{Runtime, ServiceBackend, ServiceCapability};
use plugin_toolkit::tool_manifest::minimal_ctx;
use serde::{Deserialize, Serialize};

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

    fn data_paths(&self) -> Vec<String> {
        vec!["/config".to_string()]
    }
}

#[derive(Debug, Clone, Deserialize, schemars::JsonSchema)]
pub struct AdguardInstance {
    pub base_url: String,
    pub username: String,
    #[serde(default)]
    pub insecure: bool,
}

impl InstanceConfig for AdguardInstance {
    const PLUGIN: &'static str = "adguard";
}

#[derive(Debug, Clone)]
pub struct Adguard {
    base_url: String,
    client: reqwest::Client,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Rewrite {
    domain: String,
    answer: String,
}

#[derive(Debug, Default, Deserialize)]
struct DnsInfo {
    #[serde(default)]
    upstream_dns: Vec<String>,
    #[serde(default)]
    bootstrap_dns: Vec<String>,
}

impl Adguard {
    pub fn new(
        base_url: &str,
        username: Secret<String>,
        password: Secret<String>,
        insecure: bool,
    ) -> Result<Self> {
        let client = plugin_toolkit::api_client::ApiClientBuilder::new()
            .basic_auth(&username, &password)
            .and_then(|b| b.insecure(insecure).build())
            .map_err(|e| anyhow!("adguard client build: {e}"))?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            client,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}/control/{path}", self.base_url)
    }

    async fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T> {
        let resp = self.client.get(self.url(path)).send().await?;
        let status = resp.status();
        let body = resp.text().await?;
        if !status.is_success() {
            bail!("adguard {path} answered {}: {body}", status.as_u16());
        }
        Ok(serde_json::from_str(&body)?)
    }

    async fn post(&self, path: &str, body: &Value) -> Result<()> {
        let resp = self.client.post(self.url(path)).json(body).send().await?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        let body = resp.text().await.unwrap_or_default();
        bail!("adguard {path} answered {}: {body}", status.as_u16())
    }

    async fn rewrites(&self) -> Result<Vec<DnsRewrite>> {
        let held: Vec<Rewrite> = self.get("rewrite/list").await?;
        Ok(held
            .into_iter()
            .map(|r| DnsRewrite {
                domain: r.domain,
                answer: r.answer,
            })
            .collect())
    }

    async fn rewrite_delete(&self, rewrite: &DnsRewrite) -> Result<()> {
        self.post(
            "rewrite/delete",
            &json!({ "domain": rewrite.domain, "answer": rewrite.answer }),
        )
        .await
    }

    async fn rewrite_put(&self, rewrite: &DnsRewrite) -> Result<()> {
        for held in self.rewrites().await? {
            if held.domain == rewrite.domain {
                self.rewrite_delete(&held).await?;
            }
        }
        self.post(
            "rewrite/add",
            &json!({ "domain": rewrite.domain, "answer": rewrite.answer }),
        )
        .await
    }

    async fn upstreams(&self) -> Result<DnsUpstreams> {
        let info: DnsInfo = self.get("dns_info").await?;
        Ok(DnsUpstreams {
            servers: info.upstream_dns,
            bootstrap: info.bootstrap_dns,
        })
    }

    async fn upstreams_set(&self, want: &DnsUpstreams) -> Result<()> {
        self.post(
            "dns_config",
            &json!({ "upstream_dns": want.servers, "bootstrap_dns": want.bootstrap }),
        )
        .await?;
        let after = self.upstreams().await?;
        if after != *want {
            bail!("adguard did not take the upstreams: now {after:?}");
        }
        Ok(())
    }
}

fn first_enabled() -> Result<PluginInstance<AdguardInstance>> {
    let mut ctx = minimal_ctx(OrcaEnv::default());
    ctx.set_plugin_principal(AdguardInstance::PLUGIN);
    instances::<AdguardInstance>(&ctx)?
        .into_iter()
        .filter(|i| i.enabled)
        .min_by(|a, b| a.name.cmp(&b.name))
        .ok_or_else(|| anyhow!("no enabled adguard instance"))
}

pub fn connect_to(instance: &PluginInstance<AdguardInstance>) -> Result<Adguard> {
    let decl = instance
        .secrets
        .get("password")
        .ok_or_else(|| anyhow!("instance `{}` has no `password` secret", instance.name))?;
    Adguard::new(
        &instance.config.base_url,
        Secret::new(instance.config.username.clone()),
        get_required(&decl.path.to_string())?,
        instance.config.insecure,
    )
}

fn connect() -> Result<Adguard> {
    connect_to(&first_enabled()?)
}

fn no_records() -> Result<()> {
    bail!("adguard serves rewrites, not zone records")
}

#[derive(Debug, Clone, Copy)]
pub struct AdguardDns;

impl DnsProvider for AdguardDns {
    fn name(&self) -> &str {
        "adguard"
    }

    fn records(&self) -> BoxFuture<'_, Result<Vec<DnsRecord>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn record_put(&self, _record: DnsRecord) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { no_records() })
    }

    fn record_delete(&self, _record: DnsRecord) -> BoxFuture<'_, Result<()>> {
        Box::pin(async { no_records() })
    }

    fn rewrites(&self) -> BoxFuture<'_, Result<Vec<DnsRewrite>>> {
        Box::pin(async { connect()?.rewrites().await })
    }

    fn rewrite_put(&self, rewrite: DnsRewrite) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { connect()?.rewrite_put(&rewrite).await })
    }

    fn rewrite_delete(&self, rewrite: DnsRewrite) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { connect()?.rewrite_delete(&rewrite).await })
    }

    fn upstreams(&self) -> BoxFuture<'_, Result<DnsUpstreams>> {
        Box::pin(async { connect()?.upstreams().await })
    }

    fn upstreams_set(&self, upstreams: DnsUpstreams) -> BoxFuture<'_, Result<()>> {
        Box::pin(async move { connect()?.upstreams_set(&upstreams).await })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client() -> Adguard {
        Adguard::new(
            "http://host:80/",
            Secret::new("u".to_owned()),
            Secret::new("p".to_owned()),
            false,
        )
        .unwrap()
    }

    #[test]
    fn control_urls_join_onto_the_base() {
        assert_eq!(
            client().url("rewrite/list"),
            "http://host:80/control/rewrite/list"
        );
    }

    #[test]
    fn declares_provider_names() {
        assert_eq!(AdguardBackend::new("adguard").provider(), "adguard");
        assert_eq!(AdguardDns.name(), "adguard");
    }

    #[test]
    fn instance_config_defaults_to_verified_tls() {
        let cfg: AdguardInstance =
            serde_json::from_str(r#"{"base_url":"http://h","username":"admin"}"#).unwrap();
        assert!(!cfg.insecure);
    }

    #[test]
    fn dns_info_reads_upstreams_and_bootstrap() {
        let info: DnsInfo = serde_json::from_str(
            r#"{"upstream_dns":["https://dns.example/dns-query"],"bootstrap_dns":["9.9.9.9"],"ratelimit":20}"#,
        )
        .unwrap();
        assert_eq!(info.upstream_dns, vec!["https://dns.example/dns-query"]);
        assert_eq!(info.bootstrap_dns, vec!["9.9.9.9"]);
    }
}
