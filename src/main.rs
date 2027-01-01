plugin_toolkit::instrument::bootstrap!();

use plugin_toolkit::plugin::PluginServer;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    PluginServer::named("adguard", plugin_toolkit::plugin_version!())
        .service(adguard::AdguardBackend::new("adguard"))
        .dns_provider(adguard::AdguardDns)
        .instance_config::<adguard::AdguardInstance>()
        .serve()
}
