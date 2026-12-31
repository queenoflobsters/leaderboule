//! Interface client/serveur du système de modération.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::api::{
    error::AppError,
    types::{SanctionKind, UserRole, UserStatus},
};

/// Résumé d'un utilisateur dans la liste de modération.
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ModerationUserSummary {
    pub id: String,
    pub username: String,
    pub email: String,
    pub role: UserRole,
    pub status: UserStatus,
    pub elo: i64,
    pub best_elo: i64,
    pub games_played: i64,
    pub games_won: i64,
    pub games_lost: i64,
    pub win_ratio: f32,
    pub member_since: u64,
    pub suspended_until: Option<u64>,
    pub status_reason: Option<String>,
    pub is_env_admin: bool,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ModerationUserPage {
    pub users: Vec<ModerationUserSummary>,
    pub total: u64,
    pub page: u64,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ActivityEntry {
    pub kind: String,
    pub label: String,
    pub detail: String,
    pub occurred_at: u64,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct AuditEntry {
    pub id: String,
    pub actor_username: String,
    pub action: String,
    pub details: String,
    pub target_username: Option<String>,
    pub target_game_id: Option<String>,
    pub created_at: u64,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ModerationGamePlayer {
    pub user_id: String,
    pub username: String,
    pub elo: i64,
    pub elo_change: i64,
    pub won: bool,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ModerationGameSummary {
    pub id: String,
    pub won_score: i64,
    pub lost_score: i64,
    pub played_at: u64,
    pub recorded_by: String,
    pub players: Vec<ModerationGamePlayer>,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ModerationGamePage {
    pub games: Vec<ModerationGameSummary>,
    pub total: u64,
    pub page: u64,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct ModerationUserDetail {
    pub user: ModerationUserSummary,
    pub moderated_by: Option<String>,
    pub activity: Vec<ActivityEntry>,
    pub games: Vec<ModerationGameSummary>,
    /// `false` si aucun mot de passe n'est défini : une réinitialisation
    /// administrateur est nécessaire.
    pub has_password: bool,
    /// `true` si un mot de passe temporaire doit être changé à la connexion.
    pub must_change_password: bool,
    pub is_self: bool,
}

/// Réponse à usage unique d'une réinitialisation de mot de passe.
#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct IssuedTemporaryPassword {
    pub temporary_password: String,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct UserStatsUpdate {
    pub elo: i64,
    pub best_elo: i64,
    pub games_played: i64,
    pub games_won: i64,
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct SanctionInput {
    pub kind: SanctionKind,
    pub reason: String,
    /// `None` = suspension indéterminée.
    pub duration_hours: Option<u64>,
}

#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
pub struct GameEditInput {
    pub game_id: String,
    pub won_score: u64,
    pub lost_score: u64,
    pub winning_team: Vec<String>,
    pub losing_team: Vec<String>,
}

/// Nettoie un nom d'utilisateur : espaces multiples, caractères de contrôle
/// et symboles exotiques sont retirés, tout en conservant les accents.
pub fn sanitize_username(raw: &str) -> String {
    let mut output = String::new();
    let mut last_was_space = false;

    for character in raw.trim().chars() {
        if character.is_control() {
            continue;
        }

        if character.is_whitespace() {
            if !last_was_space && !output.is_empty() {
                output.push(' ');
                last_was_space = true;
            }
            continue;
        }

        let allowed =
            character.is_alphanumeric() || matches!(character, '_' | '-' | '.' | '\'' | '’' | '‘');
        if allowed {
            output.push(character);
            last_was_space = false;
        } else if !last_was_space && !output.is_empty() {
            output.push(' ');
            last_was_space = true;
        }
    }

    let output = output.trim().to_string();
    output.chars().take(32).collect()
}

/// Liste paginée des utilisateurs.
#[server]
pub async fn moderation_list_users(
    search: String,
    status: Option<UserStatus>,
    page: u64,
) -> Result<ModerationUserPage, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin()
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::list_users", error))?;
    moderation::list_users(&actor, search, status, page)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::list_users", error))
}

/// Détail d'un utilisateur et de son activité.
#[server]
pub async fn moderation_get_user(user_id: String) -> Result<ModerationUserDetail, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin()
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::get_user", error))?;
    moderation::get_user_detail(&actor, user_id)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::get_user", error))
}

/// Modifie l'Elo et les compteurs d'un utilisateur.
#[server]
pub async fn moderation_update_stats(
    user_id: String,
    update: UserStatsUpdate,
) -> Result<(), AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::update_stats", error)
    })?;
    let result = moderation::update_stats(&actor, user_id, update)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::update_stats", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Force le changement du nom d'utilisateur.
#[server]
pub async fn moderation_change_username(
    user_id: String,
    new_username: String,
) -> Result<String, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::change_username", error)
    })?;
    let result = moderation::change_username(&actor, user_id, new_username)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::change_username", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Réinitialise le mot de passe d'un utilisateur.
#[server]
pub async fn moderation_reset_password(
    user_id: String,
) -> Result<IssuedTemporaryPassword, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::reset_password", error)
    })?;
    let result = moderation::reset_password(&actor, user_id)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::reset_password", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Promeut ou rétrograde un utilisateur.
#[server]
pub async fn moderation_set_role(user_id: String, role: UserRole) -> Result<(), AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin()
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::set_role", error))?;
    let result = moderation::set_role(&actor, user_id, role)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::set_role", error))?;
    result.map_err(map_moderation_error)
}

/// Applique une suspension ou un bannissement.
#[server]
pub async fn moderation_apply_sanction(
    user_id: String,
    sanction: SanctionInput,
) -> Result<(), AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::apply_sanction", error)
    })?;
    let result = moderation::apply_sanction(&actor, user_id, sanction)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::apply_sanction", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Lève une sanction.
#[server]
pub async fn moderation_lift_sanction(user_id: String) -> Result<(), AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::lift_sanction", error)
    })?;
    let result = moderation::lift_sanction(&actor, user_id)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::lift_sanction", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Liste paginée des parties.
#[server]
pub async fn moderation_list_games(
    search: String,
    page: u64,
) -> Result<ModerationGamePage, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin()
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::list_games", error))?;
    moderation::list_games(&actor, search, page)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::list_games", error))
}

/// Détail d'une partie.
#[server]
pub async fn moderation_get_game(game_id: String) -> Result<ModerationGameSummary, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin()
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::get_game", error))?;
    moderation::get_game(&actor, game_id)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::get_game", error))
}

/// Modifie le score et les participants d'une partie.
#[server]
pub async fn moderation_update_game(input: GameEditInput) -> Result<(), AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::update_game", error)
    })?;
    let result = moderation::update_game(&actor, input)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::update_game", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Supprime une partie et annule ses effets.
#[server]
pub async fn moderation_delete_game(game_id: String) -> Result<(), AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::delete_game", error)
    })?;
    let result = moderation::delete_game(&actor, game_id)
        .await
        .map_err(|error| {
            server_error::sanitize_server_fn_error("moderation::delete_game", error)
        })?;
    result.map_err(map_moderation_error)
}

/// Dernières actions de modération.
#[server]
pub async fn moderation_recent_audit(page: u64) -> Result<Vec<AuditEntry>, AppError> {
    use crate::server::{access, error as server_error, moderation};
    let actor = access::require_admin().await.map_err(|error| {
        server_error::sanitize_server_fn_error("moderation::recent_audit", error)
    })?;
    moderation::recent_audit(&actor, page)
        .await
        .map_err(|error| server_error::sanitize_server_fn_error("moderation::recent_audit", error))
}

#[cfg(feature = "server")]
fn map_moderation_error(message: String) -> AppError {
    match message.as_str() {
        "Utilisateur introuvable"
        | "Partie introuvable"
        | "Un ou plusieurs joueurs n'existent plus dans la base de données"
        | "Un ou plusieurs joueurs n'existent pas dans la base de données" => {
            AppError::NotFound { message }
        }
        "Ce nom d'utilisateur est déjà utilisé" => AppError::Conflict { message },
        "Vous ne pouvez pas retirer votre propre rôle administrateur"
        | "Cet utilisateur est administrateur via ADMIN_EMAILS et ne peut pas être rétrogradé"
        | "Vous ne pouvez pas vous sanctionner vous-même"
        | "Retirez d'abord le rôle administrateur avant de sanctionner ce compte" => {
            AppError::Forbidden { message }
        }
        _ => AppError::Validation {
            field: None,
            message,
        },
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "server")]
    use super::map_moderation_error;
    use super::sanitize_username;
    #[cfg(feature = "server")]
    use crate::api::error::AppError;

    #[test]
    fn sanitize_username_trims_and_collapses_spaces() {
        assert_eq!(sanitize_username("  Jean   Dupont  "), "Jean Dupont");
    }

    #[test]
    fn sanitize_username_removes_control_characters() {
        assert_eq!(sanitize_username("Jean\u{0007}Dupont"), "JeanDupont");
        assert_eq!(sanitize_username("Jean\nDupont"), "JeanDupont");
    }

    #[test]
    fn sanitize_username_keeps_accents_and_allowed_punctuation() {
        assert_eq!(
            sanitize_username("  Élise-O'Neil_dit. «Léo» "),
            "Élise-O'Neil_dit. Léo"
        );
        assert_eq!(sanitize_username("l’été"), "l’été");
    }

    #[test]
    fn sanitize_username_replaces_disallowed_runs_with_single_space() {
        assert_eq!(sanitize_username("Jean@@@Dupont!!!"), "Jean Dupont");
        assert_eq!(sanitize_username("@Début"), "Début");
        assert_eq!(sanitize_username("Fin@"), "Fin");
    }

    #[test]
    fn sanitize_username_truncates_to_32_chars() {
        let sanitized = sanitize_username(&"é".repeat(40));
        assert_eq!(sanitized.chars().count(), 32);
        assert_eq!(sanitized, "é".repeat(32));
    }

    #[test]
    fn sanitize_username_handles_empty_and_symbol_only_input() {
        assert_eq!(sanitize_username(""), "");
        assert_eq!(sanitize_username("   \n\t  "), "");
        assert_eq!(sanitize_username("!!!@@@###"), "");
    }

    #[cfg(feature = "server")]
    #[test]
    fn moderation_error_maps_not_found_conflict_forbidden_and_validation() {
        for message in [
            "Utilisateur introuvable",
            "Partie introuvable",
            "Un ou plusieurs joueurs n'existent plus dans la base de données",
            "Un ou plusieurs joueurs n'existent pas dans la base de données",
        ] {
            assert_eq!(
                map_moderation_error(message.to_string()),
                AppError::NotFound {
                    message: message.to_string(),
                }
            );
        }

        assert_eq!(
            map_moderation_error("Ce nom d'utilisateur est déjà utilisé".to_string()),
            AppError::Conflict {
                message: "Ce nom d'utilisateur est déjà utilisé".to_string(),
            }
        );
        assert_eq!(
            map_moderation_error(
                "Vous ne pouvez pas retirer votre propre rôle administrateur".to_string()
            ),
            AppError::Forbidden {
                message: "Vous ne pouvez pas retirer votre propre rôle administrateur".to_string(),
            }
        );
        assert_eq!(
            map_moderation_error("Le motif est trop long".to_string()),
            AppError::Validation {
                field: None,
                message: "Le motif est trop long".to_string(),
            }
        );
    }
}
