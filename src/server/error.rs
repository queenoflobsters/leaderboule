//! Conversions d'erreurs serveur vers `AppError`.
//!
//! Les détails techniques (SQL, HTTP amont, Argon2…) restent dans les journaux
//! serveur et ne traversent jamais la frontière client.

use std::ops::Deref;

use dioxus::logger::tracing;
use dioxus::server::ServerFnError;
use sea_orm::{DbErr, RuntimeErr, SqlErr};

use crate::api::error::AppError;

const SERVICE_UNAVAILABLE_MESSAGE: &str =
    "Le service Helloasso est temporairement indisponible. Réessayez plus tard.";
const GENERIC_UNAVAILABLE_MESSAGE: &str =
    "Le service est temporairement indisponible. Réessayez plus tard.";

/// Messages de validation connus, produits par les helpers serveur actuels.
/// Tout autre message 400 est considéré comme non fiable et remplacé par
/// `AppError::Internal` au lieu d'être relayé au client.
const SAFE_VALIDATION_MESSAGES: &[&str] = &[
    "Identifiant invalide",
    "Page invalide",
    "Recherche trop longue (100 caractères maximum)",
];

fn is_safe_validation_message(message: &str) -> bool {
    SAFE_VALIDATION_MESSAGES.contains(&message)
}

/// Journalise une erreur PostgreSQL avec un contexte structuré, sans SQL brut
/// ni PII (type d'erreur, SQLSTATE ou contrainte uniquement).
pub(crate) fn log_db_error(operation: &'static str, error: &DbErr) {
    tracing::error!(
        operation,
        cause = %describe_db_error(error),
        "Erreur PostgreSQL"
    );
}

/// Journalise un avertissement de server function structuré sans texte brut.
pub(crate) fn log_server_fn_warning(operation: &'static str, error: &ServerFnError) {
    tracing::warn!(
        operation,
        cause = %describe_server_fn_error(error),
        "Erreur serveur"
    );
}

/// Résume une erreur de server function sans exposer son message brut.
pub(crate) fn describe_server_fn_error(error: &ServerFnError) -> String {
    match error {
        ServerFnError::ServerError { code, .. } => format!("erreur serveur (code {code})"),
        ServerFnError::Request(_) => "erreur de requête".to_string(),
        ServerFnError::StreamError(_) => "erreur de flux de réponse".to_string(),
        ServerFnError::Registration(_) => "erreur d'enregistrement".to_string(),
        ServerFnError::UnsupportedRequestMethod(_) => "méthode HTTP non supportée".to_string(),
        ServerFnError::MiddlewareError(_) => "erreur de middleware".to_string(),
        ServerFnError::Deserialization(_) => "erreur de désérialisation".to_string(),
        ServerFnError::Serialization(_) => "erreur de sérialisation".to_string(),
        ServerFnError::Args(_) => "arguments invalides".to_string(),
        ServerFnError::MissingArg(_) => "argument manquant".to_string(),
        ServerFnError::Response(_) => "erreur de réponse".to_string(),
    }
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
            message: GENERIC_UNAVAILABLE_MESSAGE.to_string(),
        }
    }
}

/// Journalise une erreur de server function côté serveur et la convertit en
/// `AppError` sans exposer son texte brut au client.
pub fn sanitize_server_fn_error(operation: &'static str, error: ServerFnError) -> AppError {
    match error {
        ServerFnError::ServerError {
            code: 400,
            message,
            details: None,
        } if is_safe_validation_message(&message) => {
            tracing::warn!(
                operation,
                code = 400,
                cause = %redact_log_message(&message),
                "Requête invalide"
            );
            AppError::Validation {
                field: None,
                message,
            }
        }
        ServerFnError::ServerError {
            code: 503, message, ..
        } => {
            tracing::warn!(
                operation,
                code = 503,
                cause = %redact_log_message(&message),
                "Service indisponible"
            );
            AppError::ServiceUnavailable {
                message: SERVICE_UNAVAILABLE_MESSAGE.to_string(),
            }
        }
        other => {
            log_server_error(operation, &other);
            AppError::from(other)
        }
    }
}

fn log_server_error(operation: &'static str, error: &ServerFnError) {
    match error {
        ServerFnError::ServerError {
            code,
            message,
            details,
        } => {
            tracing::error!(
                operation,
                code = *code,
                has_details = details.is_some(),
                cause = %redact_log_message(message),
                "Erreur serveur"
            );
        }
        other => {
            tracing::error!(
                operation,
                cause = %redact_log_message(&other.to_string()),
                "Erreur serveur"
            );
        }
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
        describe_db_error, describe_reqwest_error, describe_server_fn_error, redact_log_message,
        sanitize_server_fn_error,
    };
    use crate::api::error::AppError;
    use dioxus::server::ServerFnError;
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
    fn server_fn_internal_error_is_sanitized() {
        let raw = "Execution Error: SELECT secret FROM sessions";
        let converted = sanitize_server_fn_error("test", ServerFnError::new(raw));
        assert_eq!(converted, AppError::Internal);
        assert!(!converted.to_string().contains("SELECT"));
    }

    #[test]
    fn server_fn_validation_error_keeps_only_allowlisted_domain_messages() {
        for message in [
            "Identifiant invalide",
            "Page invalide",
            "Recherche trop longue (100 caractères maximum)",
        ] {
            let converted = sanitize_server_fn_error(
                "test",
                ServerFnError::ServerError {
                    message: message.to_string(),
                    code: 400,
                    details: None,
                },
            );
            assert_eq!(
                converted,
                AppError::Validation {
                    field: None,
                    message: message.to_string(),
                }
            );
        }

        let raw = "Failed to deserialize query string for /api/login: missing field `email`";
        let converted = sanitize_server_fn_error(
            "test",
            ServerFnError::ServerError {
                message: raw.to_string(),
                code: 400,
                details: None,
            },
        );
        assert_eq!(converted, AppError::Internal);
        assert!(!converted.to_string().contains("deserialize"));
        assert!(!converted.to_string().contains("email"));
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
    fn server_fn_warning_summary_omits_raw_message_and_pii() {
        let raw = "Execution Error: SELECT secret FROM users WHERE email = 'secret@example.com'";
        let summary = describe_server_fn_error(&ServerFnError::new(raw));
        assert_eq!(summary, "erreur serveur (code 500)");
        assert!(!summary.contains("SELECT"));
        assert!(!summary.contains("secret@example.com"));

        let args = ServerFnError::Args("secret@example.com".to_string());
        assert_eq!(describe_server_fn_error(&args), "arguments invalides");
    }

    #[test]
    fn server_fn_service_unavailable_uses_canonical_message() {
        let converted = sanitize_server_fn_error(
            "test",
            ServerFnError::ServerError {
                message: "raw upstream detail".to_string(),
                code: 503,
                details: None,
            },
        );
        assert_eq!(
            converted,
            AppError::ServiceUnavailable {
                message:
                    "Le service Helloasso est temporairement indisponible. Réessayez plus tard."
                        .to_string(),
            }
        );
        assert!(!converted.to_string().contains("raw"));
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
