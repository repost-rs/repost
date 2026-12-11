use std::{
    fs::{self, File},
    io::{self, Read},
    net::SocketAddr,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use url::Url;

use crate::{
    payroof::{self, Asset, Payroof},
    withdrawals::{self, Policy},
};

const MAX_STYLES_BYTES: usize = 128 * 1024;
const MAX_LOGO_BYTES: usize = 1024 * 1024;
const HOSTED_PAYROOF: &str = "https://api.payroof.top";
const ANVIL_ASSETS: &str = r#"[{"id":"eip155:31337/slip44:60","label":"ETH","decimals":18}]"#;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct FileConfig {
    pub server: Server,
    pub site: Site,
    pub moderation: Moderation,
    blockchain: Blockchain,
    payroof: PayroofFile,
    assets: Option<Vec<serde_json::Value>>,
    withdrawals: Vec<serde_json::Value>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Moderation {
    pub comments_per_minute: u16,
    pub duplicate_comments_seconds: u32,
}

impl Default for Moderation {
    fn default() -> Self {
        Self {
            comments_per_minute: 10,
            duplicate_comments_seconds: 60,
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Server {
    pub listen: Option<SocketAddr>,
    pub database: Option<PathBuf>,
    pub origin: Option<String>,
    pub log: Option<String>,
}

// Don't derive Debug for the file configuration or its payment credentials.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Blockchain {
    enabled: bool,
}

impl Default for Blockchain {
    fn default() -> Self {
        Self { enabled: true }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PayroofFile {
    url: Option<String>,
    project: Option<String>,
    token: Option<String>,
    webhook_secret: Option<String>,
}

#[derive(Default)]
struct PaymentOverrides {
    enabled: Option<bool>,
    url: Option<String>,
    project: Option<String>,
    token: Option<String>,
    webhook_secret: Option<String>,
    assets: Option<String>,
    withdrawals: Option<String>,
}

#[derive(Default)]
pub(crate) struct Payments {
    pub payroof: Option<Payroof>,
    pub assets: Vec<Asset>,
    pub withdrawals: Vec<Policy>,
}

impl FileConfig {
    pub fn payments(
        &self,
        origin: &Url,
        enabled: Option<bool>,
        url: Option<String>,
    ) -> Result<Payments> {
        if !enabled.unwrap_or(self.blockchain.enabled) {
            return Ok(Payments::default());
        }
        self.resolve_payments(
            origin,
            PaymentOverrides {
                enabled,
                url,
                project: payment_env("PAYROOF_PROJECT")?,
                token: payment_env("PAYROOF_TOKEN")?,
                webhook_secret: payment_env("PAYROOF_WEBHOOK_SECRET")?,
                assets: payment_env("REPOST_ASSETS")?,
                withdrawals: payment_env("REPOST_WITHDRAWALS")?,
            },
        )
    }

    fn resolve_payments(&self, origin: &Url, overrides: PaymentOverrides) -> Result<Payments> {
        if !overrides.enabled.unwrap_or(self.blockchain.enabled) {
            return Ok(Payments::default());
        }
        let base = overrides
            .url
            .as_deref()
            .or(self.payroof.url.as_deref())
            .unwrap_or(HOSTED_PAYROOF);
        let credentials = [
            overrides.project.or_else(|| self.payroof.project.clone()),
            overrides.token.or_else(|| self.payroof.token.clone()),
            overrides
                .webhook_secret
                .or_else(|| self.payroof.webhook_secret.clone()),
        ];
        let payroof = match credentials {
            [Some(project), Some(token), Some(secret)] => {
                Some(Payroof::new(base, project, token, &secret)?)
            }
            [None, None, None] => None,
            _ => bail!(
                "Configure PAYROOF_PROJECT, PAYROOF_TOKEN and PAYROOF_WEBHOOK_SECRET together"
            ),
        };
        // Never supply test credentials or a default catalog to public/hosted
        // deployments. A local stack opts in by provisioning its own Payroof
        // project and explicitly setting its loopback API URL.
        let default_anvil = payroof.is_some()
            && origin.scheme() == "http"
            && crate::loopback(origin)
            && Url::parse(base).is_ok_and(|url| crate::loopback(&url));
        let raw_assets = match (overrides.assets, self.assets.as_ref()) {
            (Some(raw), _) => raw,
            (None, Some(assets)) => serde_json::to_string(assets)?,
            (None, None) if default_anvil => ANVIL_ASSETS.into(),
            (None, None) => "[]".into(),
        };
        let assets = payroof::assets(&raw_assets)?;
        ensure!(
            assets.is_empty() || payroof.is_some(),
            "Configure PAYROOF_PROJECT, PAYROOF_TOKEN and PAYROOF_WEBHOOK_SECRET together"
        );
        let raw_withdrawals = match overrides.withdrawals {
            Some(raw) => raw,
            None => serde_json::to_string(&self.withdrawals)?,
        };
        let withdrawals = withdrawals::policies(&raw_withdrawals, &assets)?;
        Ok(Payments {
            payroof,
            assets,
            withdrawals,
        })
    }
}

fn payment_env(name: &str) -> Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => bail!("{name} must be valid UTF-8"),
    }
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Site {
    name: String,
    tagline: String,
    description: String,
    default_theme: String,
    default_accent: String,
    default_text_size: String,
    default_density: String,
    styles: Option<PathBuf>,
    logo: Option<PathBuf>,
}

impl Default for Site {
    fn default() -> Self {
        Self {
            name: "Repost".into(),
            tagline: "Good work travels.".into(),
            description: "Independent voices and work worth passing on.".into(),
            default_theme: "system".into(),
            default_accent: "terracotta".into(),
            default_text_size: "standard".into(),
            default_density: "comfortable".into(),
            styles: None,
            logo: None,
        }
    }
}

#[derive(Clone, Serialize)]
pub(crate) struct Branding {
    pub name: String,
    pub tagline: String,
    pub description: String,
    pub default_theme: String,
    pub default_accent: String,
    pub default_text_size: String,
    pub default_density: String,
    pub has_logo: bool,
}

impl Default for Branding {
    fn default() -> Self {
        Site::default().branding(false)
    }
}

#[derive(Clone)]
pub(crate) struct Logo {
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

pub fn load(path: Option<&Path>) -> Result<FileConfig> {
    load_path(
        path.unwrap_or_else(|| Path::new("./repost.toml")),
        path.is_some(),
    )
}

fn load_path(path: &Path, required: bool) -> Result<FileConfig> {
    let metadata = match fs::metadata(path) {
        Err(error) if !required && error.kind() == io::ErrorKind::NotFound => {
            return Ok(FileConfig::default());
        }
        result => result.with_context(|| format!("open configuration {}", path.display()))?,
    };
    ensure!(
        metadata.is_file(),
        "configuration {} must be a regular file",
        path.display()
    );
    let input = fs::read_to_string(path)
        .with_context(|| format!("read configuration {}", path.display()))?;
    let mut config =
        parse(&input).with_context(|| format!("invalid configuration {}", path.display()))?;

    let directory = path.parent().unwrap_or_else(|| Path::new("."));
    if config.server.database.as_deref() != Some(Path::new(":memory:")) {
        resolve(&mut config.server.database, directory);
    }
    resolve(&mut config.site.styles, directory);
    resolve(&mut config.site.logo, directory);
    Ok(config)
}

fn parse(input: &str) -> Result<FileConfig> {
    let config: FileConfig = toml::from_str(input).map_err(|error: toml::de::Error| {
        // TOML errors can contain source lines, offending values and even key names.
        // Preserve only the location, never the error text or its source chain.
        if let Some(span) = error.span() {
            let line = input.as_bytes()[..span.start.min(input.len())]
                .iter()
                .filter(|&&byte| byte == b'\n')
                .count()
                + 1;
            anyhow!("invalid TOML at line {line}")
        } else {
            anyhow!("invalid TOML")
        }
    })?;
    for (label, value, max) in [
        ("name", &config.site.name, 48),
        ("tagline", &config.site.tagline, 100),
        ("description", &config.site.description, 320),
    ] {
        ensure!(
            !value.trim().is_empty()
                && value.chars().count() <= max
                && !value.chars().any(char::is_control),
            "site.{label} must contain between 1 and {max} printable characters"
        );
    }
    config.site.validate_appearance()?;
    ensure!(
        (1..=1000).contains(&config.moderation.comments_per_minute),
        "moderation.comments_per_minute must be between 1 and 1000"
    );
    ensure!(
        config.moderation.duplicate_comments_seconds <= 86_400,
        "moderation.duplicate_comments_seconds cannot exceed 86400"
    );
    Ok(config)
}

fn resolve(path: &mut Option<PathBuf>, directory: &Path) {
    if let Some(path) = path
        && path.is_relative()
    {
        *path = directory.join(&*path);
    }
}

impl Site {
    fn validate_appearance(&self) -> Result<()> {
        // Keep in sync with the choices in static/appearance.js.
        for (field, value, choices) in [
            (
                "default_theme",
                &self.default_theme,
                &["system", "light", "dark"][..],
            ),
            (
                "default_accent",
                &self.default_accent,
                &["terracotta", "neutral", "blue", "violet", "teal", "rose"],
            ),
            (
                "default_text_size",
                &self.default_text_size,
                &["standard", "large", "extra-large"],
            ),
            (
                "default_density",
                &self.default_density,
                &["comfortable", "compact"],
            ),
        ] {
            ensure!(
                choices.contains(&value.as_str()),
                "site.{field} must be one of: {}",
                choices.join(", ")
            );
        }
        Ok(())
    }

    fn branding(&self, has_logo: bool) -> Branding {
        Branding {
            name: self.name.clone(),
            tagline: self.tagline.clone(),
            description: self.description.clone(),
            default_theme: self.default_theme.clone(),
            default_accent: self.default_accent.clone(),
            default_text_size: self.default_text_size.clone(),
            default_density: self.default_density.clone(),
            has_logo,
        }
    }

    pub fn load_branding(&self) -> Result<(Branding, String, Option<Logo>)> {
        let mut styles = String::new();
        if let Some(path) = &self.styles {
            let bytes = read_asset(path, "site.styles", MAX_STYLES_BYTES)?;
            styles = String::from_utf8(bytes).map_err(|_| anyhow!("site.styles must be UTF-8"))?;
        }
        let logo = self.logo.as_deref().map(load_logo).transpose()?;
        Ok((self.branding(logo.is_some()), styles, logo))
    }
}

fn read_asset(path: &Path, field: &str, limit: usize) -> Result<Vec<u8>> {
    let context = || format!("read {field} from {}", path.display());
    let metadata = fs::metadata(path).with_context(context)?;
    ensure!(metadata.is_file(), "{field} must be a regular file");
    ensure!(
        metadata.len() <= limit as u64,
        "{field} exceeds {limit} bytes"
    );
    let mut bytes = Vec::new();
    File::open(path)
        .with_context(context)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .with_context(context)?;
    ensure!(bytes.len() <= limit, "{field} exceeds {limit} bytes");
    Ok(bytes)
}

fn load_logo(path: &Path) -> Result<Logo> {
    let bytes = read_asset(path, "site.logo", MAX_LOGO_BYTES)?;
    let mime = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(&b"WEBP"[..]) {
        "image/webp"
    } else {
        bail!("site.logo must be a PNG or WebP image");
    };
    Ok(Logo { mime, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            let mut nonce = [0; 16];
            getrandom::fill(&mut nonce).unwrap();
            let path = std::env::temp_dir().join(format!("repost-config-{}", hex::encode(nonce)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }

        fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn absent_implicit_file_uses_defaults_but_explicit_file_is_required() {
        let temp = TempDir::new();
        let path = temp.0.join("repost.toml");
        let config = load_path(&path, false).unwrap();
        assert!(config.server.listen.is_none());
        assert!(config.blockchain.enabled);
        assert!(config.assets.is_none());
        assert!(config.withdrawals.is_empty());
        let origin = Url::parse("http://localhost:8080").unwrap();
        let payments = config
            .resolve_payments(&origin, PaymentOverrides::default())
            .unwrap();
        assert!(payments.payroof.is_none());
        assert!(payments.assets.is_empty());
        assert!(payments.withdrawals.is_empty());
        let (branding, styles, logo) = config.site.load_branding().unwrap();
        assert_eq!(branding.name, "Repost");
        assert_eq!(branding.default_theme, "system");
        assert_eq!(branding.default_accent, "terracotta");
        assert_eq!(branding.default_text_size, "standard");
        assert_eq!(branding.default_density, "comfortable");
        assert!(!branding.has_logo);
        assert!(styles.is_empty());
        assert!(logo.is_none());
        assert!(load(Some(&path)).is_err());
        assert!(load_path(&temp.0, false).is_err());

        temp.write("repost.toml", "[site]\nname = 'Local Press'\n");
        assert_eq!(
            load_path(&path, false).unwrap().site.branding(false).name,
            "Local Press"
        );
    }

    #[test]
    fn parses_tables_and_resolves_paths_relative_to_the_config() {
        let temp = TempDir::new();
        let path = temp.write(
            "settings.toml",
            r#"
            [server]
            listen = '127.0.0.1:9898'
            database = 'db/repost.sqlite'
            origin = 'https://example.test'
            log = 'info'

            [site]
            name = 'The Press'
            tagline = 'A good read'
            description = 'Independent publishing'
            default_theme = 'dark'
            default_accent = 'teal'
            default_text_size = 'extra-large'
            default_density = 'compact'
            styles = 'theme.css'
            logo = 'brand.bin'

            [payroof]
            url = 'https://payments.test'
            project = 'project'
            token = 'private-token'
            webhook_secret = 'private-secret'

            [[assets]]
            arbitrary_asset_key = 'downstream'

            [[withdrawals]]
            arbitrary_policy_key = 'downstream'
            "#,
        );
        temp.write("theme.css", "body { color: green; }");
        temp.write("brand.bin", b"\x89PNG\r\n\x1a\n");
        let config = load(Some(&path)).unwrap();
        assert_eq!(config.server.listen.unwrap().port(), 9898);
        assert_eq!(
            config.server.database,
            Some(temp.0.join("db/repost.sqlite"))
        );
        assert_eq!(
            config.server.origin.as_deref(),
            Some("https://example.test")
        );
        assert_eq!(config.server.log.as_deref(), Some("info"));
        assert_eq!(config.payroof.url.as_deref(), Some("https://payments.test"));
        assert_eq!(config.payroof.project.as_deref(), Some("project"));
        assert_eq!(config.payroof.token.as_deref(), Some("private-token"));
        assert_eq!(
            config.payroof.webhook_secret.as_deref(),
            Some("private-secret")
        );
        assert_eq!(
            config.assets.as_ref().unwrap()[0]["arbitrary_asset_key"],
            "downstream"
        );
        assert_eq!(config.withdrawals[0]["arbitrary_policy_key"], "downstream");

        let (branding, styles, logo) = config.site.load_branding().unwrap();
        assert_eq!(branding.name, "The Press");
        assert_eq!(branding.tagline, "A good read");
        assert_eq!(branding.description, "Independent publishing");
        assert_eq!(branding.default_theme, "dark");
        assert_eq!(branding.default_accent, "teal");
        assert_eq!(branding.default_text_size, "extra-large");
        assert_eq!(branding.default_density, "compact");
        assert!(branding.has_logo);
        assert_eq!(styles, "body { color: green; }");
        assert_eq!(logo.unwrap().mime, "image/png");

        temp.write("settings.toml", "[server]\ndatabase = ':memory:'\n");
        assert_eq!(
            load(Some(&path)).unwrap().server.database.as_deref(),
            Some(Path::new(":memory:"))
        );
    }

    const KEY: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

    fn local_payroof() -> PaymentOverrides {
        PaymentOverrides {
            url: Some("http://127.0.0.1:8081".into()),
            project: Some("test-project".into()),
            token: Some(format!("prf_{KEY}")),
            webhook_secret: Some(format!("whsec_{KEY}")),
            ..PaymentOverrides::default()
        }
    }

    #[test]
    fn defaults_to_anvil_only_with_loopback_payroof_and_local_origin() {
        let config = parse("").unwrap();
        let local = Url::parse("http://localhost:8080").unwrap();
        let public = Url::parse("https://repost.example").unwrap();
        let payments = config.resolve_payments(&local, local_payroof()).unwrap();
        assert!(payments.payroof.is_some());
        assert_eq!(payments.assets.len(), 1);
        assert_eq!(payments.assets[0].id, "eip155:31337/slip44:60");
        assert_eq!(payments.assets[0].chain, "eip155:31337");
        assert_eq!(payments.assets[0].decimals, 18);
        assert!(payments.withdrawals.is_empty());

        for (origin, overrides) in [
            (&public, local_payroof()),
            (
                &local,
                PaymentOverrides {
                    url: None,
                    ..local_payroof()
                },
            ),
        ] {
            let payments = config.resolve_payments(origin, overrides).unwrap();
            assert!(payments.payroof.is_some());
            assert!(payments.assets.is_empty());
        }
    }

    #[test]
    fn explicit_catalogs_including_empty_lists_override_anvil() {
        let origin = Url::parse("http://localhost:8080").unwrap();
        let config = parse("assets = []").unwrap();
        assert!(
            config
                .resolve_payments(&origin, local_payroof())
                .unwrap()
                .assets
                .is_empty()
        );
        let config = parse(
            r#"
            [[assets]]
            id = "eip155:8453/slip44:60"
            label = "ETH"
            decimals = 18
        "#,
        )
        .unwrap();
        let payments = config.resolve_payments(&origin, local_payroof()).unwrap();
        assert_eq!(payments.assets.len(), 1);
        assert_eq!(payments.assets[0].chain, "eip155:8453");
        let payments = config
            .resolve_payments(
                &origin,
                PaymentOverrides {
                    assets: Some("[]".into()),
                    ..local_payroof()
                },
            )
            .unwrap();
        assert!(payments.assets.is_empty());
    }

    #[test]
    fn explicit_disable_ignores_payment_settings_and_can_be_overridden() {
        let origin = Url::parse("http://localhost:8080").unwrap();
        let config =
            parse("[blockchain]\nenabled = false\n[payroof]\nproject = 'partial'").unwrap();
        let payments = config
            .resolve_payments(
                &origin,
                PaymentOverrides {
                    assets: Some("not JSON".into()),
                    ..PaymentOverrides::default()
                },
            )
            .unwrap();
        assert!(payments.payroof.is_none());
        assert!(payments.assets.is_empty());
        assert!(payments.withdrawals.is_empty());
        assert!(
            config
                .resolve_payments(
                    &origin,
                    PaymentOverrides {
                        enabled: Some(true),
                        ..PaymentOverrides::default()
                    }
                )
                .is_err()
        );

        let config = parse("[blockchain]\nenabled = true").unwrap();
        let payments = config
            .resolve_payments(
                &origin,
                PaymentOverrides {
                    enabled: Some(false),
                    ..local_payroof()
                },
            )
            .unwrap();
        assert!(payments.payroof.is_none());
        assert!(payments.assets.is_empty());
    }

    #[test]
    fn misconfigured_payments_fail_closed() {
        let origin = Url::parse("http://localhost:8080").unwrap();
        let config = parse("").unwrap();
        for overrides in [
            PaymentOverrides {
                project: Some("partial".into()),
                ..PaymentOverrides::default()
            },
            PaymentOverrides {
                url: Some("http://payroof.example".into()),
                ..local_payroof()
            },
            PaymentOverrides {
                assets: Some(ANVIL_ASSETS.into()),
                ..PaymentOverrides::default()
            },
        ] {
            assert!(config.resolve_payments(&origin, overrides).is_err());
        }
    }

    #[test]
    fn rejects_unknown_fields_and_invalid_appearance_without_echoing_input() {
        let temp = TempDir::new();
        for input in [
            "unknown = 'sensitive-value'",
            "[server]\nunknown = 'sensitive-value'",
            "[site]\nunknown = 'sensitive-value'",
            "[blockchain]\nenabled = 'sensitive-value'",
            "[payroof]\nunknown = 'sensitive-value'",
            "[payroof]\ntoken = ['sensitive-value']",
            "[payroof]\nwebhook_secret = 'sensitive-value",
        ] {
            let path = temp.write("settings.toml", input);
            let error = load(Some(&path))
                .err()
                .expect("invalid configuration accepted");
            assert!(format!("{error:#}").contains("invalid TOML at line"));
            assert!(!format!("{error:#} {error:?}").contains("sensitive-value"));
        }

        let error = parse("[site]\ndefault_density = 'sensitive-value'")
            .err()
            .expect("invalid appearance accepted");
        assert!(error.to_string().contains("site.default_density"));
        assert!(!format!("{error:#} {error:?}").contains("sensitive-value"));
    }

    #[test]
    fn enforces_asset_bounds_utf8_and_raster_signatures() {
        let temp = TempDir::new();
        let styles = temp.write("theme.css", vec![b' '; MAX_STYLES_BYTES]);
        let logo = temp.write("brand.svg", b"RIFF\0\0\0\0WEBP");
        let site = Site {
            styles: Some(styles),
            logo: Some(logo),
            ..Site::default()
        };

        let (branding, css, logo) = site.load_branding().unwrap();
        assert!(branding.has_logo);
        assert_eq!(css.len(), MAX_STYLES_BYTES);
        let logo = logo.unwrap();
        assert_eq!(logo.mime, "image/webp");
        assert_eq!(logo.bytes, b"RIFF\0\0\0\0WEBP");

        temp.write("theme.css", vec![b' '; MAX_STYLES_BYTES + 1]);
        assert!(
            site.load_branding()
                .err()
                .unwrap()
                .to_string()
                .contains("exceeds")
        );
        temp.write("theme.css", [0xff]);
        assert!(
            site.load_branding()
                .err()
                .unwrap()
                .to_string()
                .contains("UTF-8")
        );

        temp.write("theme.css", "");
        temp.write("brand.svg", "<svg xmlns='http://www.w3.org/2000/svg'/>");
        assert!(
            site.load_branding()
                .err()
                .unwrap()
                .to_string()
                .contains("PNG or WebP")
        );
        let mut oversized_png = b"\x89PNG\r\n\x1a\n".to_vec();
        oversized_png.resize(MAX_LOGO_BYTES + 1, 0);
        temp.write("brand.svg", oversized_png);
        assert!(
            site.load_branding()
                .err()
                .unwrap()
                .to_string()
                .contains("exceeds")
        );
    }
}
