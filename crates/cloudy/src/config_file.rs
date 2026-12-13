//! Loads the TOML config; the core checks it while parsing.

use std::path::Path;

use anyhow::{Context, Result};
use cloudy_core::{config::Config, types::Host};

pub fn load(path: &Path) -> Result<Config> {
    let text = std::fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))
}

/// `host` from the config, else the short hostname (`LukserMacBook.local`
/// becomes `luksermacbook`).
pub fn host(cfg: &Config) -> Host {
    cfg.host.clone().unwrap_or_else(|| {
        let full = gethostname::gethostname().to_string_lossy().into_owned();
        let short: String = full
            .split('.')
            .next()
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        short.parse().unwrap_or_else(|_| Host::fallback())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn example_loads() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/config.toml");
        let cfg = load(&path).unwrap();
        assert_eq!(host(&cfg).as_str(), "laptop");
    }
}
