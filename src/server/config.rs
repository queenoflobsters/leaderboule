//! Chargement et validation de la configuration serveur.

use std::{fmt, sync::OnceLock};

const DATABASE_URL_ENV: &str = "DATABASE_URL";
const HELLOASSO_CLIENT_ID_ENV: &str = "HELLOASSO_CLIENT_ID";
const HELLOASSO_CLIENT_SECRET_ENV: &str = "HELLOASSO_CLIENT_SECRET";
const HELLOASSO_SLUG_ENV: &str = "HELLOASSO_SLUG";
const HELLOASSO_FORM_SLUG_ENV: &str = "HELLOASSO_FORM_SLUG";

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

/// Erreur de configuration bloquante pour le démarrage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    MissingDatabaseUrl,
    InvalidDatabaseUrl,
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
            ConfigError::NotInitialized => write!(f, "configuration serveur non initialisée"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Configuration serveur validée au démarrage.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    pub database_url: String,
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

/// Construit la configuration à partir d'un fournisseur de variables
/// (pur, sans lecture d'environnement globale : pratique pour les tests).
pub fn load(get_env: impl Fn(&str) -> Option<String>) -> Result<Config, ConfigError> {
    let database_url = parse_database_url(get_env(DATABASE_URL_ENV).as_deref())?;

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
        let env = env_of(&[(
            DATABASE_URL_ENV,
            "postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule",
        )]);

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
}
