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
    use crate::api::validation::validate_email;
    use crate::server::{access, audit, auth};

    let email = validate_email(&email)?;

    debug!("AUTH : tentative de connexion");

    // Search inside the DB for user with this email
    match auth::account::check_login(&email, &password).await? {
        // SCENARIO 1 : The user exists and it's the good password
        auth::account::LoginCheck::Success {
            user_id,
            password_hash,
        } => {
            access::prepare_login(user_id).await?;
            // Create a session_record and fill the cookie
            let token = auth::credentials::create_login_session(user_id, &password_hash)
                .await?
                .ok_or_else(|| AppError::InvalidCredentials {
                    message: "Mot de passe incorrect.".to_string(),
                })?;
            auth::cookie::create_in_response(token)?;
            audit::log_activity_best_effort(user_id, "login", "Connexion réussie".to_string())
                .await;
            Ok(LoginOutcome::Success)
        }
        // SCENARIO 1 bis : mot de passe temporaire, aucune session normale.
        auth::account::LoginCheck::PasswordChangeRequired(user_id) => {
            access::prepare_login(user_id).await?;
            Ok(LoginOutcome::PasswordChangeRequired)
        }
        // SCENARIO 2 : The user exists but wrong password
        auth::account::LoginCheck::WrongPassword => Err(AppError::InvalidCredentials {
            message: "Mot de passe incorrect.".to_string(),
        }),
        // SCENARIO 3 : The user doesn't exist in the DB
        auth::account::LoginCheck::NonexistentAccount => {
            // Check Helloasso to see the email is registered
            let (user_id, password_hash) = auth::account::try_create(&email, &password).await?;
            access::prepare_login(user_id).await?;
            // Create a session_record and fill the cookie
            let token = auth::credentials::create_login_session(user_id, &password_hash)
                .await?
                .ok_or_else(|| AppError::InvalidCredentials {
                    message: "Mot de passe incorrect.".to_string(),
                })?;
            auth::cookie::create_in_response(token)?;
            audit::log_activity_best_effort(
                user_id,
                "login",
                "Création du compte et connexion".to_string(),
            )
            .await;
            Ok(LoginOutcome::Success)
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
    use crate::api::validation::validate_email;
    use crate::server::auth;

    let email = validate_email(&email)?;

    let token =
        auth::credentials::complete_password_change(&email, &temporary_password, &new_password)
            .await?;

    auth::cookie::create_in_response(token)?;

    Ok(())
}

/// Demande de logout
#[server]
pub async fn logout() -> Result<(), AppError> {
    use crate::server::{audit, auth};
    let session_record = auth::session::get_from_extension();
    if auth::session::delete().await.is_err() {
        dioxus::logger::tracing::warn!(
            "AUTH : échec de la suppression de la session en base lors de la déconnexion"
        );
    }
    auth::cookie::clear_from_response()?;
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
    use crate::server::auth;

    let session_record = auth::session::require_from_extension()?;
    auth::account::change_username(session_record.user_id, &new_username, &password).await
}

/// Demande pour changer de mot de passe
#[server]
pub async fn change_password(old_password: String, new_password: String) -> Result<(), AppError> {
    use crate::server::auth;

    let session_record = auth::session::require_from_extension()?;
    auth::credentials::change_password(
        session_record.user_id,
        session_record.id,
        &old_password,
        &new_password,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::LoginOutcome;

    #[test]
    fn login_outcome_serializes_and_deserializes_both_variants() {
        for outcome in [LoginOutcome::Success, LoginOutcome::PasswordChangeRequired] {
            let encoded = serde_json::to_value(outcome).expect("sérialisation LoginOutcome");
            let decoded: LoginOutcome =
                serde_json::from_value(encoded).expect("désérialisation LoginOutcome");
            assert_eq!(decoded, outcome);
        }
    }
}
