use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::api::error::AppError;

/// Résultat d'une connexion réussie ou d'un mot de passe temporaire à changer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LoginOutcome {
    Success,
    PasswordChangeRequired,
}

/// Demande de login
/// (j'ai précédemment fait la doc interne en anglais et j'ai la flemme de la traduire)
#[server]
pub async fn login(email: String, password: String) -> Result<LoginOutcome, AppError> {
    use crate::server::{access, audit, auth, error as server_error};
    let email = crate::api::validation::normalize_email(&email);
    if !email.contains('@') || !email.contains('.') {
        return Err(AppError::Validation {
            field: Some("email".to_string()),
            message: "Email invalide".to_string(),
        });
    }

    debug!("AUTH : tentative de connexion");

    // Search inside the DB for user with this email
    match auth::account::check_login(&email, &password)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("auth::login", error))?
    {
        // SCENARIO 1 : The user exists and it's the good password
        auth::account::LoginCheck::Success {
            user_id,
            password_hash,
        } => {
            access::prepare_login(user_id)
                .await
                .map_err(|error| server_error::sanitize_server_fn_error("auth::login", error))?
                .map_err(|message| AppError::Forbidden { message })?;
            // Create a session_record and fill the cookie
            let token = auth::credentials::create_login_session(user_id, &password_hash)
                .await
                .map_err(|error| server_error::sanitize_server_fn_error("auth::login", error))?
                .ok_or_else(|| AppError::InvalidCredentials {
                    message: "Mot de passe incorrect.".to_string(),
                })?;
            auth::cookie::create_in_response(token)
                .map_err(|error| server_error::sanitize_server_fn_error("auth::login", error))?;
            audit::log_activity_best_effort(user_id, "login", "Connexion réussie".to_string())
                .await;
            Ok(LoginOutcome::Success)
        }
        // SCENARIO 1 bis : mot de passe temporaire, aucune session normale.
        auth::account::LoginCheck::PasswordChangeRequired(user_id) => {
            access::prepare_login(user_id)
                .await
                .map_err(|error| server_error::sanitize_server_fn_error("auth::login", error))?
                .map_err(|message| AppError::Forbidden { message })?;
            Ok(LoginOutcome::PasswordChangeRequired)
        }
        // SCENARIO 2 : The user exists but wrong password
        auth::account::LoginCheck::WrongPassword => Err(AppError::InvalidCredentials {
            message: "Mot de passe incorrect.".to_string(),
        }),
        // SCENARIO 3 : The user doesn't exist in the DB
        auth::account::LoginCheck::NonexistentAccount => {
            // Check Helloasso to see the email is registered
            match auth::account::try_create(&email, &password)
                .await
                .map_err(|error| server_error::sanitize_server_fn_error("auth::login", error))?
            {
                // SCENARIO 3.1 The user exists in Helloasso
                Ok((user_id, password_hash)) => {
                    access::prepare_login(user_id)
                        .await
                        .map_err(|error| {
                            server_error::sanitize_server_fn_error("auth::login", error)
                        })?
                        .map_err(|message| AppError::Forbidden { message })?;
                    // Create a session_record and fill the cookie
                    let token = auth::credentials::create_login_session(user_id, &password_hash)
                        .await
                        .map_err(|error| {
                            server_error::sanitize_server_fn_error("auth::login", error)
                        })?
                        .ok_or_else(|| AppError::InvalidCredentials {
                            message: "Mot de passe incorrect.".to_string(),
                        })?;
                    auth::cookie::create_in_response(token).map_err(|error| {
                        server_error::sanitize_server_fn_error("auth::login", error)
                    })?;
                    audit::log_activity_best_effort(
                        user_id,
                        "login",
                        "Création du compte et connexion".to_string(),
                    )
                    .await;
                    Ok(LoginOutcome::Success)
                }
                // SCENARIO 3.2 : The user is not registered in Helloasso
                Err(message) => Err(map_account_creation_error(message)),
            }
        }
    }
}

/// Finalise un mot de passe temporaire et ouvre la session normale.
#[server]
pub async fn complete_password_change(
    email: String,
    temporary_password: String,
    new_password: String,
) -> Result<(), AppError> {
    use crate::server::{auth, error as server_error};

    let email = crate::api::validation::normalize_email(&email);
    if !email.contains('@') || !email.contains('.') {
        return Err(AppError::Validation {
            field: Some("email".to_string()),
            message: "Email invalide".to_string(),
        });
    }

    let token =
        auth::credentials::complete_password_change(&email, &temporary_password, &new_password)
            .await
            .map_err(|error| {
                server_error::sanitize_server_fn_error("auth::complete_password_change", error)
            })?
            .map_err(map_complete_password_change_error)?;

    auth::cookie::create_in_response(token).map_err(|error| {
        server_error::sanitize_server_fn_error("auth::complete_password_change", error)
    })?;

    Ok(())
}

/// Demande de logout
#[server]
pub async fn logout() -> Result<(), AppError> {
    use crate::server::{audit, auth, error as server_error};
    let session_record = auth::session::get_from_extension();
    if auth::session::delete().await.is_err() {
        dioxus::logger::tracing::warn!(
            "AUTH : échec de la suppression de la session en base lors de la déconnexion"
        );
    }
    auth::cookie::clear_from_response()
        .map_err(|error| server_error::sanitize_server_fn_error("auth::logout", error))?;
    if let Some(session_record) = session_record {
        audit::log_activity_best_effort(
            session_record.user_id,
            "logout",
            "Déconnexion".to_string(),
        )
        .await;
    }
    Ok(())
}

/// Demande pour changer le nom d'utilisateur
#[server]
pub async fn change_username(new_username: String, password: String) -> Result<(), AppError> {
    use crate::server::{auth, error as server_error};

    let Some(session_record) = auth::session::get_from_extension() else {
        return Err(AppError::Unauthenticated);
    };

    let result = auth::account::change_username(session_record.user_id, &new_username, &password)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("auth::change_username", error))?;
    result.map_err(map_username_change_error)
}

/// Demande pour changer de mot de passe
#[server]
pub async fn change_password(old_password: String, new_password: String) -> Result<(), AppError> {
    use crate::server::{auth, error as server_error};

    let Some(session_record) = auth::session::get_from_extension() else {
        return Err(AppError::Unauthenticated);
    };

    let result = auth::credentials::change_password(
        session_record.user_id,
        session_record.id,
        &old_password,
        &new_password,
    )
    .await
    .map_err(|error| server_error::sanitize_server_fn_error("auth::change_password", error))?;
    result.map_err(map_password_change_error)
}

#[cfg(feature = "server")]
fn map_account_creation_error(message: String) -> AppError {
    let field = match message.as_str() {
        "Mot de passe trop court" | "Mot de passe trop long" => "password",
        _ => "email",
    };
    AppError::Validation {
        field: Some(field.to_string()),
        message,
    }
}

#[cfg(feature = "server")]
fn map_username_change_error(message: String) -> AppError {
    match message.as_str() {
        "Mot de passe incorrect" => AppError::InvalidCredentials { message },
        "Ce nom d'utilisateur est déjà utilisé" => AppError::Conflict { message },
        _ => AppError::Validation {
            field: Some("username".to_string()),
            message,
        },
    }
}

#[cfg(feature = "server")]
fn map_password_change_error(message: String) -> AppError {
    if message == crate::server::auth::credentials::PASSWORD_CHANGE_CONFLICT {
        return AppError::Conflict { message };
    }

    match message.as_str() {
        "Mot de passe incorrect" => AppError::InvalidCredentials { message },
        _ => AppError::Validation {
            field: Some("new_password".to_string()),
            message,
        },
    }
}

#[cfg(feature = "server")]
fn map_complete_password_change_error(
    error: crate::server::auth::CompletePasswordChangeError,
) -> AppError {
    use crate::server::auth::CompletePasswordChangeError;
    match error {
        CompletePasswordChangeError::InvalidTemporaryPassword => AppError::InvalidCredentials {
            message: "Mot de passe temporaire invalide ou expiré.".to_string(),
        },
        CompletePasswordChangeError::ReuseTemporaryPassword => AppError::Validation {
            field: Some("new_password".to_string()),
            message: "Le nouveau mot de passe doit être différent du mot de passe temporaire."
                .to_string(),
        },
        CompletePasswordChangeError::InvalidNewPassword(message) => AppError::Validation {
            field: Some("new_password".to_string()),
            message,
        },
        CompletePasswordChangeError::Forbidden(message) => AppError::Forbidden { message },
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::{
        map_account_creation_error, map_complete_password_change_error, map_password_change_error,
        map_username_change_error, LoginOutcome,
    };
    use crate::api::error::AppError;

    #[test]
    fn login_outcome_serializes_and_deserializes_both_variants() {
        for outcome in [LoginOutcome::Success, LoginOutcome::PasswordChangeRequired] {
            let encoded = serde_json::to_value(outcome).expect("sérialisation LoginOutcome");
            let decoded: LoginOutcome =
                serde_json::from_value(encoded).expect("désérialisation LoginOutcome");
            assert_eq!(decoded, outcome);
        }
    }

    #[test]
    fn account_creation_error_maps_password_policy_to_password_field() {
        assert_eq!(
            map_account_creation_error("Mot de passe trop court".to_string()),
            AppError::Validation {
                field: Some("password".to_string()),
                message: "Mot de passe trop court".to_string(),
            }
        );
        assert_eq!(
            map_account_creation_error("Mot de passe trop long".to_string()),
            AppError::Validation {
                field: Some("password".to_string()),
                message: "Mot de passe trop long".to_string(),
            }
        );
        assert_eq!(
            map_account_creation_error("Cet email n'est pas enregistré chez Helloasso".to_string()),
            AppError::Validation {
                field: Some("email".to_string()),
                message: "Cet email n'est pas enregistré chez Helloasso".to_string(),
            }
        );
    }

    #[test]
    fn username_change_error_maps_domain_variants() {
        assert_eq!(
            map_username_change_error("Mot de passe incorrect".to_string()),
            AppError::InvalidCredentials {
                message: "Mot de passe incorrect".to_string(),
            }
        );
        assert_eq!(
            map_username_change_error("Ce nom d'utilisateur est déjà utilisé".to_string()),
            AppError::Conflict {
                message: "Ce nom d'utilisateur est déjà utilisé".to_string(),
            }
        );
        assert_eq!(
            map_username_change_error("Nom d'utilisateur trop court".to_string()),
            AppError::Validation {
                field: Some("username".to_string()),
                message: "Nom d'utilisateur trop court".to_string(),
            }
        );
    }

    #[test]
    fn password_change_error_maps_domain_variants() {
        assert_eq!(
            map_password_change_error("Mot de passe incorrect".to_string()),
            AppError::InvalidCredentials {
                message: "Mot de passe incorrect".to_string(),
            }
        );
        assert_eq!(
            map_password_change_error("Mot de passe trop long".to_string()),
            AppError::Validation {
                field: Some("new_password".to_string()),
                message: "Mot de passe trop long".to_string(),
            }
        );
        assert_eq!(
            map_password_change_error(
                crate::server::auth::credentials::PASSWORD_CHANGE_CONFLICT.to_string()
            ),
            AppError::Conflict {
                message: crate::server::auth::credentials::PASSWORD_CHANGE_CONFLICT.to_string(),
            }
        );
    }

    #[test]
    fn complete_password_change_error_maps_domain_variants() {
        use crate::server::auth::CompletePasswordChangeError;

        assert_eq!(
            map_complete_password_change_error(
                CompletePasswordChangeError::InvalidTemporaryPassword
            ),
            AppError::InvalidCredentials {
                message: "Mot de passe temporaire invalide ou expiré.".to_string(),
            }
        );
        assert_eq!(
            map_complete_password_change_error(CompletePasswordChangeError::ReuseTemporaryPassword),
            AppError::Validation {
                field: Some("new_password".to_string()),
                message: "Le nouveau mot de passe doit être différent du mot de passe temporaire."
                    .to_string(),
            }
        );
        assert_eq!(
            map_complete_password_change_error(CompletePasswordChangeError::InvalidNewPassword(
                "Mot de passe trop court".to_string()
            )),
            AppError::Validation {
                field: Some("new_password".to_string()),
                message: "Mot de passe trop court".to_string(),
            }
        );
        assert_eq!(
            map_complete_password_change_error(CompletePasswordChangeError::Forbidden(
                "Compte bloqué".to_string()
            )),
            AppError::Forbidden {
                message: "Compte bloqué".to_string(),
            }
        );
    }
}
