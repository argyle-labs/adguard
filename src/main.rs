//! Dynamic (subprocess) entrypoint for the adguard plugin: registers the
//! [`ServiceBackend`](adguard::AdguardBackend) facet and serves it over the
//! orca socket.
plugin_toolkit::instrument::bootstrap!();

use adguard::AdguardBackend;
use plugin_toolkit::plugin::Plugin;

fn main() -> plugin_toolkit::anyhow::Result<()> {
    Plugin::named("adguard")
        .service(AdguardBackend::new("adguard"))
        .serve()
}
