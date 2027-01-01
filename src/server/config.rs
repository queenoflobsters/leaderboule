//! Chargement et validation de la configuration serveur.

use std::{collections::HashSet, fmt, net::IpAddr, sync::OnceLock, time::Duration};

use crate::api::validation::{is_valid_email, normalize_email};

const DATABASE_URL_ENV: &str = "DATABASE_URL";
const PUBLIC_ORIGIN_ENV: &str = "PUBLIC_ORIGIN";
const APP_PORT_ENV: &str = "APP_PORT";
const DIOXUS_CLI_ENABLED_ENV: &str = "DIOXUS_CLI_ENABLED";
const DIOXUS_DEVSERVER_PORT_ENV: &str = "DIOXUS_DEVSERVER_PORT";
const SERVER_IP_ENV: &str = "IP";
const SERVER_PORT_ENV: &str = "PORT";
const ADMIN_EMAILS_ENV: &str = "ADMIN_EMAILS";
const HELLOASSO_CLIENT_ID_ENV: &str = "HELLOASSO_CLIENT_ID";
const HELLOASSO_CLIENT_SECRET_ENV: &str = "HELLOASSO_CLIENT_SECRET";
const HELLOASSO_SLUG_ENV: &str = "HELLOASSO_SLUG";
const HELLOASSO_FORM_SLUG_ENV: &str = "HELLOASSO_FORM_SLUG";
const DB_MAX_CONNECTIONS_ENV: &str = "DB_MAX_CONNECTIONS";
const DB_MIN_CONNECTIONS_ENV: &str = "DB_MIN_CONNECTIONS";
const DB_CONNECT_TIMEOUT_SECS_ENV: &str = "DB_CONNECT_TIMEOUT_SECS";
const DB_ACQUIRE_TIMEOUT_SECS_ENV: &str = "DB_ACQUIRE_TIMEOUT_SECS";
const DB_IDLE_TIMEOUT_SECS_ENV: &str = "DB_IDLE_TIMEOUT_SECS";
const DB_MAX_LIFETIME_SECS_ENV: &str = "DB_MAX_LIFETIME_SECS";
const DB_STATEMENT_TIMEOUT_SECS_ENV: &str = "DB_STATEMENT_TIMEOUT_SECS";

/// Configuration Helloasso chargée au démarrage.
#[derive(Clone, PartialEq, Eq)]
pub struct HelloassoConfig {
    pub client_id: String,
    pub client_secret: String,
    pub asso_slug: String,
    pub form_slug: String,
}

impl fmt::Debug for HelloassoConfig {
    // Ne jamais exposer le secret dans les journaux.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HelloassoConfig")
            .field("client_id_configured", &!self.client_id.is_empty())
            .field("client_secret_configured", &!self.client_secret.is_empty())
            .field("asso_slug", &self.asso_slug)
            .field("form_slug", &self.form_slug)
            .finish()
    }
}

/// Variables Helloasso manquantes ou invalides (noms uniquement, jamais de valeurs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HelloassoConfigError {
    missing_or_invalid: Vec<&'static str>,
}

impl fmt::Display for HelloassoConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "variables Helloasso manquantes ou invalides : {}",
            self.missing_or_invalid.join(", ")
        )
    }
}

impl std::error::Error for HelloassoConfigError {}

/// Schéma d'une origine autorisée.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OriginScheme {
    Http,
    Https,
}

impl OriginScheme {
    pub(crate) fn default_port(self) -> u16 {
        match self {
            OriginScheme::Http => 80,
            OriginScheme::Https => 443,
        }
    }
}

/// Origine normalisée : schéma, hôte en minuscules et port effectif.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    pub(crate) scheme: OriginScheme,
    pub(crate) host: String,
    pub(crate) port: u16,
}

/// Autorité `Host` que le proxy de développement de la CLI Dioxus utilise
/// lorsqu'il transmet les requêtes au serveur interne.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DevProxyHost {
    pub(crate) host: String,
    pub(crate) port: u16,
}

impl DevProxyHost {
    pub(crate) fn matches(&self, host: &str, port: u16) -> bool {
        self.host == host && self.port == port
    }
}

/// Liste des origines autorisées pour les requêtes mutantes `/api/*`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OriginConfig {
    origins: Vec<Origin>,
}

impl OriginConfig {
    /// Parse une liste d'origines séparées par des virgules.
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let mut origins = Vec::new();
        for entry in raw.split(',') {
            let entry = entry.trim();
            if entry.is_empty() {
                return Err(ConfigError::InvalidPublicOrigin);
            }
            let origin = parse_origin(entry)?;
            if !origins.contains(&origin) {
                origins.push(origin);
            }
        }
        if origins.is_empty() {
            return Err(ConfigError::InvalidPublicOrigin);
        }
        Ok(Self { origins })
    }

    pub(crate) fn contains(&self, origin: &Origin) -> bool {
        self.origins.contains(origin)
    }
}

/// Parse une autorité `hôte[:port]` (IPv6 entre crochets acceptée).
pub(crate) fn parse_authority(raw: &str) -> Option<(String, Option<u16>)> {
    let authority = raw;
    if authority.is_empty()
        || authority
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || authority.contains(['/', '?', '#', '@'])
    {
        return None;
    }

    let (host, port_str) = if authority.starts_with('[') {
        let end = authority.find(']')?;
        let host = &authority[..=end];
        let rest = &authority[end + 1..];
        let port = if rest.is_empty() {
            None
        } else {
            Some(rest.strip_prefix(':')?)
        };
        (host, port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return None;
        }
        (host, Some(port))
    } else {
        (authority, None)
    };

    if host.is_empty() {
        return None;
    }
    if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        if inner.is_empty()
            || !inner
                .chars()
                .all(|character| character.is_ascii_hexdigit() || matches!(character, ':' | '.'))
        {
            return None;
        }
    } else if !host
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || matches!(character, '-' | '.' | '_'))
    {
        return None;
    }

    let port = match port_str {
        Some(port_str) => {
            if port_str.is_empty() || !port_str.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            let port = port_str.parse::<u16>().ok()?;
            if port == 0 {
                return None;
            }
            Some(port)
        }
        None => None,
    };

    Some((host.to_ascii_lowercase(), port))
}

/// Parse une origine `http(s)://hôte[:port]` et normalise son port par défaut.
pub(crate) fn parse_origin(raw: &str) -> Result<Origin, ConfigError> {
    let raw = raw.trim();
    let Some((scheme_raw, authority)) = raw.split_once("://") else {
        return Err(ConfigError::InvalidPublicOrigin);
    };
    let scheme = match scheme_raw.to_ascii_lowercase().as_str() {
        "http" => OriginScheme::Http,
        "https" => OriginScheme::Https,
        _ => return Err(ConfigError::InvalidPublicOrigin),
    };
    let (host, port) = parse_authority(authority).ok_or(ConfigError::InvalidPublicOrigin)?;
    Ok(Origin {
        scheme,
        host,
        port: port.unwrap_or_else(|| scheme.default_port()),
    })
}

/// Emails administrateurs définis par `ADMIN_EMAILS`.
///
/// Lus une seule fois au démarrage : toute modification de la variable prend
/// effet au prochain redémarrage du serveur. Les emails sont normalisés
/// (espaces retirés, minuscules) et dédupliqués. Les entrées vides (virgules
/// consécutives ou finale) sont ignorées.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct AdminEmailsConfig {
    emails: HashSet<String>,
}

impl fmt::Debug for AdminEmailsConfig {
    // Ne jamais exposer les adresses email dans les journaux.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminEmailsConfig")
            .field("count", &self.emails.len())
            .finish()
    }
}

impl AdminEmailsConfig {
    /// Parse une liste d'emails séparés par des virgules.
    pub fn parse(raw: &str) -> Result<Self, ConfigError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Ok(Self::default());
        }

        let mut emails = HashSet::new();
        for entry in raw.split(',') {
            let normalized = normalize_email(entry);
            if normalized.is_empty() {
                continue;
            }
            // `ADMIN_EMAILS` conserve la validation ASCII stricte historique.
            if !is_valid_email(&normalized) || !normalized.is_ascii() {
                return Err(ConfigError::InvalidAdminEmails);
            }
            emails.insert(normalized);
        }

        Ok(Self { emails })
    }

    /// Vrai si l'email appartient à la liste (comparaison insensible à la casse).
    pub fn is_admin_email(&self, email: &str) -> bool {
        self.emails.contains(&normalize_email(email))
    }
}

/// Paramètres du pool de connexions PostgreSQL, validés au démarrage.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolConfig {
    pub max_connections: u32,
    pub min_connections: u32,
    pub connect_timeout: Duration,
    pub acquire_timeout: Duration,
    pub idle_timeout: Duration,
    pub max_lifetime: Duration,
    pub statement_timeout: Duration,
}

impl Default for PoolConfig {
    fn default() -> Self {
        Self {
            max_connections: 10,
            min_connections: 1,
            connect_timeout: Duration::from_secs(10),
            acquire_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(300),
            max_lifetime: Duration::from_secs(1_800),
            statement_timeout: Duration::from_secs(30),
        }
    }
}

impl PoolConfig {
    /// Lit et valide les variables `DB_*`. Absente ou vide = valeur par défaut ;
    /// une valeur présente mais invalide bloque le démarrage (sans journaliser la valeur).
    pub fn from_env(get_env: &impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let mut config = Self::default();

        config.max_connections = parse_pool_u32(
            get_env,
            DB_MAX_CONNECTIONS_ENV,
            config.max_connections,
            false,
        )?;
        config.min_connections = parse_pool_u32(
            get_env,
            DB_MIN_CONNECTIONS_ENV,
            config.min_connections,
            true,
        )?;
        if config.min_connections > config.max_connections {
            return Err(ConfigError::InvalidPoolConfig(DB_MIN_CONNECTIONS_ENV));
        }

        config.connect_timeout =
            parse_pool_timeout(get_env, DB_CONNECT_TIMEOUT_SECS_ENV, config.connect_timeout)?;
        config.acquire_timeout =
            parse_pool_timeout(get_env, DB_ACQUIRE_TIMEOUT_SECS_ENV, config.acquire_timeout)?;
        config.idle_timeout =
            parse_pool_timeout(get_env, DB_IDLE_TIMEOUT_SECS_ENV, config.idle_timeout)?;
        config.max_lifetime =
            parse_pool_timeout(get_env, DB_MAX_LIFETIME_SECS_ENV, config.max_lifetime)?;
        config.statement_timeout = parse_pool_timeout(
            get_env,
            DB_STATEMENT_TIMEOUT_SECS_ENV,
            config.statement_timeout,
        )?;

        Ok(config)
    }
}

fn parse_pool_u32(
    get_env: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: u32,
    allow_zero: bool,
) -> Result<u32, ConfigError> {
    let Some(raw) = read_env_value(get_env, name) else {
        return Ok(default);
    };
    if !raw.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(ConfigError::InvalidPoolConfig(name));
    }
    let value = raw
        .parse::<u32>()
        .map_err(|_| ConfigError::InvalidPoolConfig(name))?;
    if !allow_zero && value == 0 {
        return Err(ConfigError::InvalidPoolConfig(name));
    }
    Ok(value)
}

fn parse_pool_timeout(
    get_env: &impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: Duration,
) -> Result<Duration, ConfigError> {
    let secs = parse_pool_u32(get_env, name, default.as_secs() as u32, false)?;
    Ok(Duration::from_secs(u64::from(secs)))
}

/// Erreur de configuration bloquante pour le démarrage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    MissingDatabaseUrl,
    InvalidDatabaseUrl,
    MissingPublicOrigin,
    MissingPublicOriginForDevPort,
    InvalidPublicOrigin,
    InvalidAdminEmails,
    InvalidPoolConfig(&'static str),
    NotInitialized,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::MissingDatabaseUrl => write!(f, "DATABASE_URL est requis"),
            ConfigError::InvalidDatabaseUrl => write!(
                f,
                "DATABASE_URL doit être une URL PostgreSQL complète (postgres://utilisateur:motdepasse@hôte:port/base)"
            ),
            ConfigError::MissingPublicOrigin => write!(
                f,
                "PUBLIC_ORIGIN est requis en production (exemple : https://votre-domaine.fr)"
            ),
            ConfigError::MissingPublicOriginForDevPort => write!(
                f,
                "PUBLIC_ORIGIN doit être défini lorsque APP_PORT n'est pas 8080 (exemple : http://localhost:<APP_PORT>)"
            ),
            ConfigError::InvalidPublicOrigin => write!(
                f,
                "PUBLIC_ORIGIN doit contenir une ou plusieurs origines http(s)://hôte[:port] valides séparées par des virgules"
            ),
            ConfigError::InvalidAdminEmails => write!(
                f,
                "ADMIN_EMAILS doit contenir une liste d'adresses email valides séparées par des virgules"
            ),
            ConfigError::InvalidPoolConfig(name) => write!(
                f,
                "variable de pool PostgreSQL invalide : {name} (entier strictement positif attendu, sauf DB_MIN_CONNECTIONS qui accepte zéro, et DB_MIN_CONNECTIONS <= DB_MAX_CONNECTIONS)"
            ),
            ConfigError::NotInitialized => write!(f, "configuration serveur non initialisée"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Configuration serveur validée au démarrage.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub database_url: String,
    pub public_origins: OriginConfig,
    pub(crate) dev_proxy_host: Option<DevProxyHost>,
    pub admin_emails: AdminEmailsConfig,
    pub pool: PoolConfig,
    pub helloasso: Option<HelloassoConfig>,
    /// Avertissement sans secret si la configuration Helloasso est incomplète.
    pub helloasso_warning: Option<String>,
}

static CONFIG: OnceLock<Config> = OnceLock::new();

/// Valide et normalise `DATABASE_URL`.
pub fn parse_database_url(raw: Option<&str>) -> Result<String, ConfigError> {
    let Some(raw) = raw else {
        return Err(ConfigError::MissingDatabaseUrl);
    };
    let url = raw.trim();
    if url.is_empty() {
        return Err(ConfigError::MissingDatabaseUrl);
    }

    let rest = url
        .strip_prefix("postgres://")
        .or_else(|| url.strip_prefix("postgresql://"))
        .ok_or(ConfigError::InvalidDatabaseUrl)?;
    let Some((authority, database)) = rest.split_once('/') else {
        return Err(ConfigError::InvalidDatabaseUrl);
    };
    let Some((credentials, host)) = authority.rsplit_once('@') else {
        return Err(ConfigError::InvalidDatabaseUrl);
    };
    let database_name = database.split(&['?', '#'][..]).next().unwrap_or("");

    if credentials.is_empty() || host.is_empty() || database_name.is_empty() {
        return Err(ConfigError::InvalidDatabaseUrl);
    }

    Ok(url.to_string())
}

fn read_env_value(get_env: &impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    get_env(name)
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn is_safe_url_segment(value: &str) -> bool {
    !value.is_empty()
        && value != "."
        && value != ".."
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '~'))
}

/// Parse les quatre variables Helloasso. Une erreur ne liste que les noms.
pub fn parse_helloasso_config(
    get_env: &impl Fn(&str) -> Option<String>,
) -> Result<HelloassoConfig, HelloassoConfigError> {
    let client_id = read_env_value(get_env, HELLOASSO_CLIENT_ID_ENV);
    let client_secret = read_env_value(get_env, HELLOASSO_CLIENT_SECRET_ENV);
    let asso_slug =
        read_env_value(get_env, HELLOASSO_SLUG_ENV).filter(|value| is_safe_url_segment(value));
    let form_slug =
        read_env_value(get_env, HELLOASSO_FORM_SLUG_ENV).filter(|value| is_safe_url_segment(value));

    let mut missing_or_invalid = Vec::new();
    if client_id.is_none() {
        missing_or_invalid.push(HELLOASSO_CLIENT_ID_ENV);
    }
    if client_secret.is_none() {
        missing_or_invalid.push(HELLOASSO_CLIENT_SECRET_ENV);
    }
    if asso_slug.is_none() {
        missing_or_invalid.push(HELLOASSO_SLUG_ENV);
    }
    if form_slug.is_none() {
        missing_or_invalid.push(HELLOASSO_FORM_SLUG_ENV);
    }

    match (client_id, client_secret, asso_slug, form_slug) {
        (Some(client_id), Some(client_secret), Some(asso_slug), Some(form_slug)) => {
            Ok(HelloassoConfig {
                client_id,
                client_secret,
                asso_slug,
                form_slug,
            })
        }
        _ => Err(HelloassoConfigError { missing_or_invalid }),
    }
}

fn resolve_public_origins(
    get_env: &impl Fn(&str) -> Option<String>,
    is_debug_build: bool,
) -> Result<OriginConfig, ConfigError> {
    if let Some(raw) = read_env_value(get_env, PUBLIC_ORIGIN_ENV) {
        return OriginConfig::parse(&raw);
    }

    if !is_debug_build {
        return Err(ConfigError::MissingPublicOrigin);
    }

    if let Some(app_port) = read_env_value(get_env, APP_PORT_ENV) {
        if app_port != "8080" {
            return Err(ConfigError::MissingPublicOriginForDevPort);
        }
    }

    OriginConfig::parse("http://localhost:8080")
}

/// Dérive l'autorité interne du proxy `dx serve` quand le serveur tourne sous
/// la CLI Dioxus. Les variables `IP`/`PORT` seules ne suffisent pas car le
/// Dockerfile de production les définit aussi.
fn resolve_dev_proxy_host(get_env: &impl Fn(&str) -> Option<String>) -> Option<DevProxyHost> {
    if read_env_value(get_env, DIOXUS_CLI_ENABLED_ENV).as_deref() != Some("true")
        || read_env_value(get_env, DIOXUS_DEVSERVER_PORT_ENV).is_none()
    {
        return None;
    }

    let ip = read_env_value(get_env, SERVER_IP_ENV)?
        .parse::<IpAddr>()
        .ok()?;
    let port = read_env_value(get_env, SERVER_PORT_ENV)?
        .parse::<u16>()
        .ok()?;
    if port == 0 {
        return None;
    }

    let host = match ip {
        IpAddr::V4(ip) => ip.to_string(),
        IpAddr::V6(ip) => format!("[{ip}]"),
    };

    Some(DevProxyHost { host, port })
}

fn resolve_admin_emails(
    get_env: &impl Fn(&str) -> Option<String>,
) -> Result<AdminEmailsConfig, ConfigError> {
    let raw = read_env_value(get_env, ADMIN_EMAILS_ENV).unwrap_or_default();
    AdminEmailsConfig::parse(&raw)
}

/// Construit la configuration à partir d'un fournisseur de variables
/// (pur, sans lecture d'environnement globale : pratique pour les tests).
pub fn load(get_env: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
    load_with_debug_flag(get_env, cfg!(debug_assertions))
}

/// Variante de `load` avec profil explicite (les tests simulent le mode release).
pub fn load_with_debug_flag(
    get_env: impl Fn(&str) -> Option<String>,
    is_debug_build: bool,
) -> Result<Config, ConfigError> {
    let database_url = parse_database_url(get_env(DATABASE_URL_ENV).as_deref())?;
    let public_origins = resolve_public_origins(&get_env, is_debug_build)?;
    let dev_proxy_host = resolve_dev_proxy_host(&get_env);
    let admin_emails = resolve_admin_emails(&get_env)?;
    let pool = PoolConfig::from_env(&get_env)?;

    let (helloasso, helloasso_warning) = match parse_helloasso_config(&get_env) {
        Ok(helloasso) => (Some(helloasso), None),
        Err(error) => (
            None,
            Some(format!(
                "Helloasso n'est pas configuré : {error}. La connexion d'un email inconnu échouera proprement (503) jusqu'à configuration."
            )),
        ),
    };

    Ok(Config {
        database_url,
        public_origins,
        dev_proxy_host,
        admin_emails,
        pool,
        helloasso,
        helloasso_warning,
    })
}

/// Charge la configuration depuis l'environnement et la conserve pour le processus.
pub fn init_from_env() -> Result<&'static Config, ConfigError> {
    if let Some(config) = CONFIG.get() {
        return Ok(config);
    }

    let config = load(|name| std::env::var(name).ok())?;
    Ok(CONFIG.get_or_init(|| config))
}

/// Configuration chargée au démarrage, si l'initialisation a réussi.
pub fn get() -> Option<&'static Config> {
    CONFIG.get()
}

/// URL PostgreSQL validée au démarrage.
pub fn database_url() -> Result<&'static str, ConfigError> {
    get()
        .map(|config| config.database_url.as_str())
        .ok_or(ConfigError::NotInitialized)
}

/// Origines autorisées pour les requêtes mutantes `/api/*`.
pub fn public_origins() -> Option<&'static OriginConfig> {
    get().map(|config| &config.public_origins)
}

/// Autorité interne du proxy `dx serve`, si le serveur tourne sous la CLI.
pub(crate) fn dev_proxy_host() -> Option<&'static DevProxyHost> {
    get().and_then(|config| config.dev_proxy_host.as_ref())
}

/// Emails administrateurs définis au démarrage via `ADMIN_EMAILS`.
pub fn admin_emails() -> Option<&'static AdminEmailsConfig> {
    get().map(|config| &config.admin_emails)
}

/// Configuration du pool PostgreSQL validée au démarrage.
pub fn pool_config() -> Option<&'static PoolConfig> {
    get().map(|config| &config.pool)
}

/// Configuration Helloasso, si les quatre variables sont présentes.
pub fn helloasso() -> Option<&'static HelloassoConfig> {
    get().and_then(|config| config.helloasso.as_ref())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn env_of(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| ((*name).to_string(), (*value).to_string()))
            .collect()
    }

    fn env_getter(env: &HashMap<String, String>) -> impl Fn(&str) -> Option<String> + '_ {
        move |name| env.get(name).cloned()
    }

    #[test]
    fn database_url_is_required() {
        assert_eq!(
            parse_database_url(None),
            Err(ConfigError::MissingDatabaseUrl)
        );
        assert_eq!(
            parse_database_url(Some("   ")),
            Err(ConfigError::MissingDatabaseUrl)
        );
    }

    #[test]
    fn database_url_rejects_incomplete_or_non_postgres_urls() {
        for raw in [
            "mysql://user:pass@127.0.0.1:3306/db",
            "postgres://",
            "postgres://user:pass@127.0.0.1:5432/",
            "postgres://host/db",
            "postgres://@host/db",
            "pas-une-url",
        ] {
            assert_eq!(
                parse_database_url(Some(raw)),
                Err(ConfigError::InvalidDatabaseUrl),
                "URL invalide acceptée : {raw}"
            );
        }
    }

    #[test]
    fn database_url_accepts_postgres_urls_and_trims() {
        assert_eq!(
            parse_database_url(Some(" postgres://u:p@127.0.0.1:5432/base ")),
            Ok("postgres://u:p@127.0.0.1:5432/base".to_string())
        );
        assert_eq!(
            parse_database_url(Some("postgresql://u:p@db.local:5432/base?sslmode=disable")),
            Ok("postgresql://u:p@db.local:5432/base?sslmode=disable".to_string())
        );
    }

    #[test]
    fn helloasso_config_parses_all_four_variables() {
        let env = env_of(&[
            (HELLOASSO_CLIENT_ID_ENV, " id "),
            (HELLOASSO_CLIENT_SECRET_ENV, " secret "),
            (HELLOASSO_SLUG_ENV, " slug "),
            (HELLOASSO_FORM_SLUG_ENV, " form "),
        ]);

        let config = parse_helloasso_config(&env_getter(&env)).expect("config Helloasso valide");
        assert_eq!(config.client_id, "id");
        assert_eq!(config.client_secret, "secret");
        assert_eq!(config.asso_slug, "slug");
        assert_eq!(config.form_slug, "form");
    }

    #[test]
    fn helloasso_config_reports_missing_names_without_values() {
        let env = env_of(&[
            (HELLOASSO_CLIENT_ID_ENV, "identifiant-secret"),
            (HELLOASSO_CLIENT_SECRET_ENV, "valeur-tres-secrete"),
            (HELLOASSO_SLUG_ENV, "   "),
        ]);

        let error = parse_helloasso_config(&env_getter(&env)).expect_err("config incomplète");
        assert_eq!(
            error.missing_or_invalid,
            vec![HELLOASSO_SLUG_ENV, HELLOASSO_FORM_SLUG_ENV]
        );

        let message = error.to_string();
        assert!(message.contains("manquantes ou invalides"));
        assert!(message.contains(HELLOASSO_SLUG_ENV));
        assert!(message.contains(HELLOASSO_FORM_SLUG_ENV));
        assert!(!message.contains("valeur-tres-secrete"));
        assert!(!message.contains("identifiant-secret"));
    }

    #[test]
    fn malformed_helloasso_slugs_produce_warning_without_values() {
        for bad_slug in [
            "slug avec espace",
            "slug\ncontrole",
            "slug/segment",
            "slug?query",
            "slug#fragment",
            "..",
        ] {
            let env = env_of(&[
                (
                    DATABASE_URL_ENV,
                    "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
                ),
                (PUBLIC_ORIGIN_ENV, "http://localhost:8080"),
                (HELLOASSO_CLIENT_ID_ENV, "identifiant-secret"),
                (HELLOASSO_CLIENT_SECRET_ENV, "valeur-tres-secrete"),
                (HELLOASSO_SLUG_ENV, bad_slug),
                (HELLOASSO_FORM_SLUG_ENV, "form"),
            ]);

            let config = load(env_getter(&env)).expect("DATABASE_URL suffit au démarrage");
            assert!(config.helloasso.is_none());
            let warning = config.helloasso_warning.expect("avertissement Helloasso");
            assert!(warning.contains("manquantes ou invalides"));
            assert!(warning.contains(HELLOASSO_SLUG_ENV));
            assert!(!warning.contains(bad_slug));
            assert!(!warning.contains("valeur-tres-secrete"));
            assert!(!warning.contains("identifiant-secret"));
        }
    }

    #[test]
    fn missing_helloasso_config_does_not_block_startup() {
        let env = env_of(&[
            (
                DATABASE_URL_ENV,
                "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
            ),
            (PUBLIC_ORIGIN_ENV, "http://localhost:8080"),
        ]);

        let config = load(env_getter(&env)).expect("DATABASE_URL suffit au démarrage");
        assert_eq!(
            config.database_url,
            "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule"
        );
        assert!(config.helloasso.is_none());
        let warning = config.helloasso_warning.expect("avertissement Helloasso");
        assert!(warning.contains("Helloasso"));
        assert!(warning.contains(HELLOASSO_CLIENT_ID_ENV));
        assert!(warning.contains(HELLOASSO_FORM_SLUG_ENV));
        assert!(!warning.contains("leaderboule:leaderboule"));
    }

    #[test]
    fn complete_config_loads_helloasso_without_warning() {
        let env = env_of(&[
            (
                DATABASE_URL_ENV,
                "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
            ),
            (PUBLIC_ORIGIN_ENV, "http://localhost:8080"),
            (HELLOASSO_CLIENT_ID_ENV, "id"),
            (HELLOASSO_CLIENT_SECRET_ENV, "secret"),
            (HELLOASSO_SLUG_ENV, "slug"),
            (HELLOASSO_FORM_SLUG_ENV, "form"),
        ]);

        let config = load(env_getter(&env)).expect("config complète");
        assert!(config.helloasso.is_some());
        assert!(config.helloasso_warning.is_none());
    }

    #[test]
    fn helloasso_config_debug_hides_secret() {
        let config = HelloassoConfig {
            client_id: "id".to_string(),
            client_secret: "secret-a-ne-pas-journaliser".to_string(),
            asso_slug: "slug".to_string(),
            form_slug: "form".to_string(),
        };

        let debug = format!("{config:?}");
        assert!(!debug.contains("secret-a-ne-pas-journaliser"));
    }

    fn db_env() -> HashMap<String, String> {
        env_of(&[(
            DATABASE_URL_ENV,
            "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
        )])
    }

    #[test]
    fn public_origin_defaults_to_localhost_in_debug_when_unset() {
        let env = db_env();
        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        let expected = parse_origin("http://localhost:8080").expect("origine par défaut");
        assert!(config.public_origins.contains(&expected));
    }

    #[test]
    fn public_origin_is_required_in_release_when_unset() {
        let env = db_env();
        assert_eq!(
            load_with_debug_flag(env_getter(&env), false).err(),
            Some(ConfigError::MissingPublicOrigin)
        );
    }

    #[test]
    fn public_origin_must_be_set_when_debug_app_port_is_custom() {
        let mut env = db_env();
        env.insert(APP_PORT_ENV.to_string(), "8081".to_string());
        assert_eq!(
            load_with_debug_flag(env_getter(&env), true).err(),
            Some(ConfigError::MissingPublicOriginForDevPort)
        );

        env.insert(
            PUBLIC_ORIGIN_ENV.to_string(),
            "http://localhost:8081".to_string(),
        );
        let config = load_with_debug_flag(env_getter(&env), true).expect("origine explicite");
        assert!(config
            .public_origins
            .contains(&parse_origin("http://localhost:8081").expect("origine valide")));
    }

    #[test]
    fn public_origin_explicit_works_in_release() {
        let mut env = db_env();
        env.insert(
            PUBLIC_ORIGIN_ENV.to_string(),
            "https://leaderboule.example.com".to_string(),
        );
        let config = load_with_debug_flag(env_getter(&env), false).expect("config release");
        assert!(config
            .public_origins
            .contains(&parse_origin("https://leaderboule.example.com").expect("origine valide")));
    }

    #[test]
    fn public_origin_parses_and_normalizes_allowlist() {
        let config = OriginConfig::parse(
            " HTTPS://Leaderboule.Example.com:443 , http://localhost:80 , https://leaderboule.example.com ",
        )
        .expect("liste d'origines valide");
        assert!(config.contains(
            &parse_origin("https://leaderboule.example.com").expect("origine normalisée")
        ));
        assert!(config.contains(
            &parse_origin("https://leaderboule.example.com:443").expect("port par défaut")
        ));
        assert!(config.contains(&parse_origin("http://localhost").expect("port 80 par défaut")));
        assert_eq!(config.origins.len(), 2);
    }

    #[test]
    fn public_origin_rejects_invalid_entries() {
        for raw in [
            "",
            " ",
            "ftp://example.com",
            "https://",
            "https://example.com/path",
            "https://example.com?query",
            "https://user@example.com",
            "https://example.com:0",
            "https://example.com:99999",
            "https://example.com:abc",
            "https://example.com,",
            "https://exa mple.com",
            "https:// example.com",
        ] {
            assert_eq!(
                OriginConfig::parse(raw).err(),
                Some(ConfigError::InvalidPublicOrigin),
                "origine invalide acceptée : {raw}"
            );
        }
    }

    #[test]
    fn dev_proxy_host_requires_dioxus_cli_devserver_and_bind_address() {
        let mut env = db_env();
        env.insert(SERVER_IP_ENV.to_string(), "127.0.0.1".to_string());
        env.insert(SERVER_PORT_ENV.to_string(), "35675".to_string());

        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        assert_eq!(config.dev_proxy_host, None);

        env.insert(DIOXUS_CLI_ENABLED_ENV.to_string(), "true".to_string());
        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        assert_eq!(config.dev_proxy_host, None);

        env.insert(DIOXUS_DEVSERVER_PORT_ENV.to_string(), "8080".to_string());
        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        assert_eq!(
            config.dev_proxy_host,
            Some(DevProxyHost {
                host: "127.0.0.1".to_string(),
                port: 35675,
            })
        );

        env.insert(SERVER_IP_ENV.to_string(), "::1".to_string());
        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        assert_eq!(
            config.dev_proxy_host,
            Some(DevProxyHost {
                host: "[::1]".to_string(),
                port: 35675,
            })
        );
    }

    #[test]
    fn dev_proxy_host_stays_none_when_cli_metadata_is_incomplete() {
        let mut env = db_env();
        env.insert(DIOXUS_CLI_ENABLED_ENV.to_string(), "true".to_string());
        env.insert(DIOXUS_DEVSERVER_PORT_ENV.to_string(), "8080".to_string());
        env.insert(SERVER_IP_ENV.to_string(), "pas-une-ip".to_string());
        env.insert(SERVER_PORT_ENV.to_string(), "35675".to_string());

        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        assert_eq!(config.dev_proxy_host, None);

        env.insert(SERVER_IP_ENV.to_string(), "127.0.0.1".to_string());
        env.insert(SERVER_PORT_ENV.to_string(), "0".to_string());
        let config = load_with_debug_flag(env_getter(&env), true).expect("config debug valide");
        assert_eq!(config.dev_proxy_host, None);
    }

    #[test]
    fn admin_emails_parse_trims_lowercases_and_deduplicates() {
        let config = AdminEmailsConfig::parse(
            " Admin@Example.com , admin@example.com , SECOND@Example.org ",
        )
        .expect("liste ADMIN_EMAILS valide");

        assert_eq!(config.emails.len(), 2);
        assert!(config.emails.contains("admin@example.com"));
        assert!(config.emails.contains("second@example.org"));
        assert!(config.is_admin_email("ADMIN@example.com"));
        assert!(config.is_admin_email(" admin@EXAMPLE.com "));
        assert!(!config.is_admin_email("other@example.com"));
        let debug = format!("{config:?}");
        assert!(!debug.contains("admin@example.com"));
        assert!(!debug.contains("second@example.org"));
    }

    #[test]
    fn admin_emails_accept_empty_value_and_skip_empty_entries() {
        assert_eq!(
            AdminEmailsConfig::parse("   ").expect("valeur vide valide"),
            AdminEmailsConfig::default()
        );
        assert!(AdminEmailsConfig::parse("").is_ok());
        assert_eq!(
            AdminEmailsConfig::parse(",,").expect("entrées vides ignorées"),
            AdminEmailsConfig::default()
        );

        for (raw, expected) in [
            ("admin@example.com,", vec!["admin@example.com"]),
            (
                "admin@example.com,,other@example.com",
                vec!["admin@example.com", "other@example.com"],
            ),
        ] {
            let config = AdminEmailsConfig::parse(raw).expect("entrées vides ignorées");
            assert_eq!(config.emails.len(), expected.len());
            for email in expected {
                assert!(config.is_admin_email(email));
            }
        }
    }

    #[test]
    fn admin_emails_fail_on_invalid_entries() {
        for raw in [
            "pas-un-email",
            "admin@example",
            "admin@",
            "@example.com",
            "admin@@example.com",
            "admin @example.com",
            "\"admin@example.com\"",
            ".admin@example.com",
            "admin.@example.com",
            "a..b@example.com",
            "admin!#@example.com",
            "admin@example..com",
            "admin@.example.com",
            "admin@example.com.",
            "élise@example.fr",
        ] {
            assert_eq!(
                AdminEmailsConfig::parse(raw).err(),
                Some(ConfigError::InvalidAdminEmails),
                "ADMIN_EMAILS invalide accepté : {raw}"
            );
        }
    }

    #[test]
    fn load_includes_admin_emails_and_defaults_to_empty() {
        let env = env_of(&[
            (
                DATABASE_URL_ENV,
                "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
            ),
            (PUBLIC_ORIGIN_ENV, "http://localhost:8080"),
            (ADMIN_EMAILS_ENV, "Admin@Example.com,ops@example.org"),
        ]);
        let config = load(env_getter(&env)).expect("config avec ADMIN_EMAILS");
        assert!(config.admin_emails.is_admin_email("admin@example.com"));
        assert!(config.admin_emails.is_admin_email("ops@example.org"));
        assert_eq!(config.admin_emails.emails.len(), 2);

        let env = env_of(&[
            (
                DATABASE_URL_ENV,
                "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
            ),
            (PUBLIC_ORIGIN_ENV, "http://localhost:8080"),
        ]);
        let config = load(env_getter(&env)).expect("config sans ADMIN_EMAILS");
        assert_eq!(config.admin_emails, AdminEmailsConfig::default());
    }

    #[test]
    fn load_rejects_invalid_admin_emails_without_leaking_values() {
        let env = env_of(&[
            (
                DATABASE_URL_ENV,
                "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
            ),
            (PUBLIC_ORIGIN_ENV, "http://localhost:8080"),
            (ADMIN_EMAILS_ENV, "valeur-invalide"),
        ]);
        let error = load(env_getter(&env)).err().expect("erreur attendue");
        assert_eq!(error, ConfigError::InvalidAdminEmails);
        assert!(error.to_string().contains(ADMIN_EMAILS_ENV));
        assert!(!error.to_string().contains("valeur-invalide"));
    }

    #[test]
    fn pool_config_defaults_apply_when_unset_or_empty() {
        let default = PoolConfig::default();
        assert_eq!(
            PoolConfig::from_env(&env_getter(&HashMap::new())).expect("défauts valides"),
            default
        );
        let mut env = HashMap::new();
        env.insert(DB_MAX_CONNECTIONS_ENV.to_string(), "   ".to_string());
        env.insert(DB_STATEMENT_TIMEOUT_SECS_ENV.to_string(), "".to_string());
        assert_eq!(
            PoolConfig::from_env(&env_getter(&env)).expect("valeurs vides = défauts"),
            default
        );
    }

    #[test]
    fn pool_config_parses_explicit_values() {
        let env = env_of(&[
            (DB_MAX_CONNECTIONS_ENV, "25"),
            (DB_MIN_CONNECTIONS_ENV, "0"),
            (DB_CONNECT_TIMEOUT_SECS_ENV, "5"),
            (DB_ACQUIRE_TIMEOUT_SECS_ENV, "12"),
            (DB_IDLE_TIMEOUT_SECS_ENV, "120"),
            (DB_MAX_LIFETIME_SECS_ENV, "900"),
            (DB_STATEMENT_TIMEOUT_SECS_ENV, "45"),
        ]);
        let pool = PoolConfig::from_env(&env_getter(&env)).expect("pool valide");
        assert_eq!(
            pool,
            PoolConfig {
                max_connections: 25,
                min_connections: 0,
                connect_timeout: Duration::from_secs(5),
                acquire_timeout: Duration::from_secs(12),
                idle_timeout: Duration::from_secs(120),
                max_lifetime: Duration::from_secs(900),
                statement_timeout: Duration::from_secs(45),
            }
        );
    }

    #[test]
    fn pool_config_rejects_invalid_values_without_leaking_raw_input() {
        for (name, bad_value) in [
            (DB_MAX_CONNECTIONS_ENV, "0"),
            (DB_MAX_CONNECTIONS_ENV, "-1"),
            (DB_MAX_CONNECTIONS_ENV, "abc"),
            (DB_MAX_CONNECTIONS_ENV, "10.5"),
            (DB_MIN_CONNECTIONS_ENV, "supersafevaleur"),
            (DB_CONNECT_TIMEOUT_SECS_ENV, "0"),
            (DB_ACQUIRE_TIMEOUT_SECS_ENV, "-5"),
            (DB_IDLE_TIMEOUT_SECS_ENV, "nope"),
            (DB_MAX_LIFETIME_SECS_ENV, "0"),
            (DB_STATEMENT_TIMEOUT_SECS_ENV, "4294967296"),
        ] {
            let mut env = HashMap::new();
            env.insert(name.to_string(), bad_value.to_string());
            let error = PoolConfig::from_env(&env_getter(&env)).expect_err("doit échouer");
            assert_eq!(error, ConfigError::InvalidPoolConfig(name));
            assert!(error.to_string().contains(name));
            assert!(!error.to_string().contains(bad_value));
        }

        let env = env_of(&[(DB_MAX_CONNECTIONS_ENV, "3"), (DB_MIN_CONNECTIONS_ENV, "4")]);
        assert_eq!(
            PoolConfig::from_env(&env_getter(&env)).err(),
            Some(ConfigError::InvalidPoolConfig(DB_MIN_CONNECTIONS_ENV))
        );
    }

    #[test]
    fn load_rejects_invalid_pool_config_at_startup() {
        let mut env = db_env();
        env.insert(DB_ACQUIRE_TIMEOUT_SECS_ENV.to_string(), "0".to_string());
        assert_eq!(
            load(env_getter(&env)).err(),
            Some(ConfigError::InvalidPoolConfig(DB_ACQUIRE_TIMEOUT_SECS_ENV))
        );
    }
}
