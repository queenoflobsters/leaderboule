//! Conversions d'erreurs serveur vers `AppError`.
//!
//! Les détails techniques (SQL, HTTP amont, Argon2…) restent dans les journaux
//! serveur et ne traversent jamais la frontière client.

use std::{fmt, ops::Deref};

use dioxus::logger::tracing;
use sea_orm::{DbErr, RuntimeErr, SqlErr};

use crate::{api::error::AppError, server::config::ConfigError};

pub(crate) const HELLOASSO_SERVICE_UNAVAILABLE_MESSAGE: &str =
    "Le service Helloasso est temporairement indisponible. Réessayez plus tard.";
const GENERIC_SERVICE_UNAVAILABLE_MESSAGE: &str =
    "Le service est temporairement indisponible. Réessayez plus tard.";

/// Journalise une erreur PostgreSQL avec un contexte structuré, sans SQL brut
/// ni PII (type d'erreur, SQLSTATE ou contrainte uniquement).
pub(crate) fn log_db_error(operation: &'static str, error: &DbErr) {
    tracing::error!(
        operation,
        cause = %describe_db_error(error),
        "Erreur PostgreSQL"
    );
}

/// Journalise une erreur applicative sans exposer son message ni de PII.
pub(crate) fn log_app_warning(operation: &'static str, error: &AppError) {
    tracing::warn!(
        operation,
        cause = describe_app_error(error),
        "Erreur serveur"
    );
}

/// Résumé technique sûr d'une `AppError` pour les journaux serveur.
pub(crate) fn describe_app_error(error: &AppError) -> &'static str {
    match error {
        AppError::Validation { .. } => "erreur de validation",
        AppError::InvalidCredentials { .. } => "identifiants invalides",
        AppError::Unauthenticated => "authentification requise",
        AppError::Forbidden { .. } => "accès refusé",
        AppError::NotFound { .. } => "ressource introuvable",
        AppError::Conflict { .. } => "conflit",
        AppError::RateLimited { .. } => "trop de requêtes",
        AppError::ServiceUnavailable { .. } => "service indisponible",
        AppError::Network => "erreur réseau",
        AppError::Internal => "erreur interne",
    }
}

/// Journalise une cause interne après rédaction et renvoie l'erreur générique.
pub(crate) fn log_internal_error(operation: &'static str, cause: impl fmt::Display) -> AppError {
    tracing::error!(
        operation,
        cause = %redact_log_message(&cause.to_string()),
        "Erreur interne"
    );
    AppError::Internal
}

impl From<DbErr> for AppError {
    fn from(error: DbErr) -> Self {
        log_db_error("database", &error);
        AppError::Internal
    }
}

impl From<reqwest::Error> for AppError {
    fn from(error: reqwest::Error) -> Self {
        tracing::error!(
            operation = "http",
            cause = %describe_reqwest_error(&error),
            "Erreur HTTP amont"
        );
        AppError::ServiceUnavailable {
            message: GENERIC_SERVICE_UNAVAILABLE_MESSAGE.to_string(),
        }
    }
}

impl From<argon2::password_hash::Error> for AppError {
    fn from(_error: argon2::password_hash::Error) -> Self {
        tracing::error!(
            operation = "argon2",
            cause = "erreur argon2",
            "Erreur de hachage de mot de passe"
        );
        AppError::Internal
    }
}

impl From<ConfigError> for AppError {
    fn from(error: ConfigError) -> Self {
        tracing::error!(
            operation = "config",
            cause = %error,
            "Erreur de configuration serveur"
        );
        AppError::Internal
    }
}

pub(crate) fn redact_log_message(message: &str) -> String {
    message
        .split_whitespace()
        .map(|part| if part.contains('@') { "<email>" } else { part })
        .collect::<Vec<_>>()
        .join(" ")
}

pub(crate) fn describe_db_error(error: &DbErr) -> String {
    if let DbErr::Query(RuntimeErr::SqlxError(sqlx_error))
    | DbErr::Exec(RuntimeErr::SqlxError(sqlx_error)) = error
    {
        if let sea_orm::sqlx::Error::Database(database_error) = sqlx_error.deref() {
            let code = database_error.code().unwrap_or_default();
            return match database_error.constraint() {
                Some(constraint) => {
                    format!("erreur SQL (SQLSTATE {code}, contrainte {constraint})")
                }
                None => format!("erreur SQL (SQLSTATE {code})"),
            };
        }
    }

    let summary = match error {
        DbErr::ConnectionAcquire(_) => "pool de connexions indisponible",
        DbErr::Conn(_) => "erreur de connexion",
        DbErr::Exec(_) => "erreur d'exécution SQL",
        DbErr::Query(_) => "erreur de requête SQL",
        DbErr::RecordNotFound(_) => "enregistrement introuvable",
        DbErr::TryIntoErr { .. } | DbErr::ConvertFromU64(_) => "erreur de conversion",
        DbErr::UpdateGetPrimaryKey | DbErr::PrimaryKeyNotSet { .. } => "clé primaire manquante",
        DbErr::UnpackInsertId => "identifiant inséré manquant",
        DbErr::AttrNotSet(_) => "attribut manquant",
        DbErr::Type(_) => "erreur de type",
        DbErr::Json(_) => "erreur JSON",
        DbErr::Migration(_) => "erreur de migration",
        DbErr::RecordNotInserted => "insertion impossible",
        DbErr::RecordNotUpdated => "mise à jour impossible",
        DbErr::BackendNotSupported { .. } => "opération non supportée",
        DbErr::KeyArityMismatch { .. } => "arité de clé invalide",
        DbErr::RbacError(_) | DbErr::AccessDenied { .. } => "contrôle d'accès refusé",
        DbErr::Custom(_) => "erreur personnalisée",
        DbErr::MutexPoisonError => "verrou empoisonné",
        _ => "erreur inconnue",
    }
    .to_string();

    match error.sql_err() {
        Some(SqlErr::UniqueConstraintViolation(_)) => format!("{summary} (contrainte unique)"),
        Some(SqlErr::ForeignKeyConstraintViolation(_)) => format!("{summary} (clé étrangère)"),
        _ => summary,
    }
}

fn describe_reqwest_error(error: &reqwest::Error) -> String {
    let kind = if error.is_builder() {
        "requête invalide"
    } else if error.is_timeout() {
        "délai dépassé"
    } else if error.is_connect() {
        "connexion impossible"
    } else if error.is_dns() {
        "résolution DNS impossible"
    } else if error.is_redirect() {
        "redirection impossible"
    } else if error.is_body() {
        "corps de réponse invalide"
    } else if error.is_decode() {
        "décodage impossible"
    } else if error.is_request() {
        "requête impossible"
    } else {
        "erreur réseau"
    };
    match error.status() {
        Some(status) => format!("{kind} (statut HTTP {})", status.as_u16()),
        None => kind.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        describe_app_error, describe_db_error, describe_reqwest_error, redact_log_message,
    };
    use crate::{api::error::AppError, server::config::ConfigError};
    use sea_orm::{DbErr, RuntimeErr};

    #[test]
    fn db_error_conversion_is_internal_and_drops_source_details() {
        let source = "SELECT email FROM users WHERE email = 'secret@example.com'";
        let error = DbErr::Query(RuntimeErr::Internal(source.to_string()));
        let converted = AppError::from(error);
        assert_eq!(converted, AppError::Internal);
        assert!(!converted.to_string().contains("SELECT"));
        assert!(!converted.to_string().contains("secret@example.com"));
    }

    #[test]
    fn db_error_log_summary_does_not_include_raw_sql() {
        let source = "SELECT secret FROM users WHERE email = 'secret@example.com'";
        let error = DbErr::Query(RuntimeErr::Internal(source.to_string()));
        let summary = describe_db_error(&error);
        assert!(!summary.contains("SELECT"));
        assert!(!summary.contains("secret@example.com"));
    }

    #[test]
    fn argon2_error_conversion_is_internal_without_source_details() {
        let phc_error = argon2::PasswordHash::new("pas-un-hash-argon2")
            .expect_err("format PHC invalide attendu");
        let error = argon2::password_hash::Error::from(phc_error);
        let converted = AppError::from(error);
        assert_eq!(converted, AppError::Internal);
        assert!(!converted.to_string().contains("argon2"));
    }

    #[test]
    fn config_error_conversion_is_internal_without_source_details() {
        let error = ConfigError::MissingDatabaseUrl;
        let converted = AppError::from(error);
        assert_eq!(converted, AppError::Internal);
        assert!(!converted.to_string().contains("DATABASE_URL"));
    }

    #[test]
    fn redact_log_message_hides_email_tokens() {
        let redacted = redact_log_message(
            "login failed for alice@example.com and bob@example.org (operation login)",
        );
        assert!(!redacted.contains("alice@example.com"));
        assert!(!redacted.contains("bob@example.org"));
        assert!(redacted.contains("<email>"));
        assert!(redacted.contains("operation"));
        assert_eq!(redact_log_message("aucun email ici"), "aucun email ici");
    }

    #[test]
    fn describe_app_error_labels_all_variants_without_messages() {
        let cases = [
            (
                AppError::Validation {
                    field: None,
                    message: "secret detail".to_string(),
                },
                "erreur de validation",
            ),
            (
                AppError::InvalidCredentials {
                    message: "secret detail".to_string(),
                },
                "identifiants invalides",
            ),
            (AppError::Unauthenticated, "authentification requise"),
            (
                AppError::Forbidden {
                    message: "secret detail".to_string(),
                },
                "accès refusé",
            ),
            (
                AppError::NotFound {
                    message: "secret detail".to_string(),
                },
                "ressource introuvable",
            ),
            (
                AppError::Conflict {
                    message: "secret detail".to_string(),
                },
                "conflit",
            ),
            (
                AppError::RateLimited {
                    retry_after_secs: Some(30),
                },
                "trop de requêtes",
            ),
            (
                AppError::ServiceUnavailable {
                    message: "secret detail".to_string(),
                },
                "service indisponible",
            ),
            (AppError::Network, "erreur réseau"),
            (AppError::Internal, "erreur interne"),
        ];
        for (error, expected) in cases {
            assert_eq!(describe_app_error(&error), expected);
            assert!(!describe_app_error(&error).contains("secret"));
        }
    }

    #[tokio::test]
    async fn reqwest_error_conversion_is_sanitized_service_unavailable() {
        let error = reqwest::Client::new()
            .get("http://[::1")
            .send()
            .await
            .expect_err("URL invalide attendue");
        let summary = describe_reqwest_error(&error);
        assert!(!summary.contains("http://"));
        assert!(!summary.contains("[::1"));

        let converted = AppError::from(error);
        assert!(matches!(converted, AppError::ServiceUnavailable { .. }));
        assert!(!converted.to_string().contains("http://"));
        assert!(!converted.to_string().contains("[::1"));
    }
}
