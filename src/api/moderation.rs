//! Interface client/serveur du système de modération.

use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

use crate::api::{
    error::AppError,
    pagination::Page,
    types::{SanctionKind, UserRole, UserStatus},
};

/// Taille de page de la liste des utilisateurs en modération.
pub const MODERATION_USER_PAGE_SIZE: u64 = 20;
/// Taille de page de la liste des parties en modération.
pub const MODERATION_GAME_PAGE_SIZE: u64 = 12;
/// Taille de page de l'historique d'audit de modération.
#[cfg_attr(not(feature = "server"), allow(dead_code))]
pub const MODERATION_AUDIT_PAGE_SIZE: u64 = 20;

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
    pub rank: Option<u64>,
    pub member_since: u64,
    pub suspended_until: Option<u64>,
    pub status_reason: Option<String>,
    pub is_env_admin: bool,
    /// Visibilité de l'historique du joueur pour les autres joueurs.
    pub show_game_history: bool,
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

/// Liste paginée des utilisateurs.
#[server]
pub async fn moderation_list_users(
    search: String,
    status: Option<UserStatus>,
    page: u64,
) -> Result<Page<ModerationUserSummary>, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::list_users(&actor, search, status, page).await
}

/// Détail d'un utilisateur et de son activité.
#[server]
pub async fn moderation_get_user(user_id: String) -> Result<ModerationUserDetail, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::get_user_detail(&actor, user_id).await
}

/// Modifie l'Elo et les compteurs d'un utilisateur.
#[server]
pub async fn moderation_update_stats(
    user_id: String,
    update: UserStatsUpdate,
) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::update_stats(&actor, user_id, update).await
}

/// Force le changement du nom d'utilisateur.
#[server]
pub async fn moderation_change_username(
    user_id: String,
    new_username: String,
) -> Result<String, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::change_username(&actor, user_id, new_username).await
}

/// Réinitialise le mot de passe d'un utilisateur.
#[server]
pub async fn moderation_reset_password(
    user_id: String,
) -> Result<IssuedTemporaryPassword, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::reset_password(&actor, user_id).await
}

/// Promeut ou rétrograde un utilisateur.
#[server]
pub async fn moderation_set_role(user_id: String, role: UserRole) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::set_role(&actor, user_id, role).await
}

/// Applique une suspension ou un bannissement.
#[server]
pub async fn moderation_apply_sanction(
    user_id: String,
    sanction: SanctionInput,
) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::apply_sanction(&actor, user_id, sanction).await
}

/// Lève une sanction.
#[server]
pub async fn moderation_lift_sanction(user_id: String) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::lift_sanction(&actor, user_id).await
}

/// Active ou masque la visibilité des parties d'un joueur pour les autres joueurs.
#[server]
pub async fn moderation_set_game_history_visibility(
    user_id: String,
    visible: bool,
) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::set_game_history_visibility(&actor, user_id, visible).await
}

/// Liste paginée des parties.
#[server]
pub async fn moderation_list_games(
    search: String,
    page: u64,
) -> Result<Page<ModerationGameSummary>, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::list_games(&actor, search, page).await
}

/// Détail d'une partie.
#[server]
pub async fn moderation_get_game(game_id: String) -> Result<ModerationGameSummary, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::get_game(&actor, game_id).await
}

/// Modifie le score et les participants d'une partie.
#[server]
pub async fn moderation_update_game(input: GameEditInput) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::update_game(&actor, input).await
}

/// Supprime une partie et annule ses effets.
#[server]
pub async fn moderation_delete_game(game_id: String) -> Result<(), AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::delete_game(&actor, game_id).await
}

/// Dernières actions de modération.
#[server]
pub async fn moderation_recent_audit(page: u64) -> Result<Page<AuditEntry>, AppError> {
    use crate::server::{access, moderation};
    let actor = access::require_admin().await?;
    moderation::recent_audit(&actor, page).await
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::{
        moderation_apply_sanction, moderation_change_username, moderation_delete_game,
        moderation_get_game, moderation_get_user, moderation_lift_sanction, moderation_list_games,
        moderation_list_users, moderation_recent_audit, moderation_reset_password,
        moderation_set_game_history_visibility, moderation_set_role, moderation_update_game,
        moderation_update_stats, GameEditInput, SanctionInput, UserStatsUpdate,
    };
    use crate::api::{
        error::AppError,
        types::{SanctionKind, UserRole},
    };

    fn assert_unauthenticated<T>(result: Result<T, AppError>, endpoint: &str) {
        assert!(
            matches!(result, Err(AppError::Unauthenticated)),
            "l'endpoint {endpoint} doit refuser un appelant non authentifié"
        );
    }

    fn assert_forbidden<T>(result: Result<T, AppError>, endpoint: &str) {
        assert!(
            matches!(
                result,
                Err(AppError::Forbidden { message })
                    if message == "Accès réservé aux administrateurs"
            ),
            "l'endpoint {endpoint} doit refuser un appelant non administrateur"
        );
    }

    #[tokio::test]
    async fn every_moderation_endpoint_rejects_unauthenticated_callers() {
        assert_unauthenticated(
            moderation_list_users(String::new(), None, 0).await,
            "moderation_list_users",
        );
        assert_unauthenticated(
            moderation_get_user("user".to_string()).await,
            "moderation_get_user",
        );
        assert_unauthenticated(
            moderation_update_stats(
                "user".to_string(),
                UserStatsUpdate {
                    elo: 400,
                    best_elo: 400,
                    games_played: 0,
                    games_won: 0,
                },
            )
            .await,
            "moderation_update_stats",
        );
        assert_unauthenticated(
            moderation_change_username("user".to_string(), "new-name".to_string()).await,
            "moderation_change_username",
        );
        assert_unauthenticated(
            moderation_reset_password("user".to_string()).await,
            "moderation_reset_password",
        );
        assert_unauthenticated(
            moderation_set_role("user".to_string(), UserRole::User).await,
            "moderation_set_role",
        );
        assert_unauthenticated(
            moderation_set_game_history_visibility("user".to_string(), false).await,
            "moderation_set_game_history_visibility",
        );
        assert_unauthenticated(
            moderation_apply_sanction(
                "user".to_string(),
                SanctionInput {
                    kind: SanctionKind::Suspend,
                    reason: "motif".to_string(),
                    duration_hours: Some(1),
                },
            )
            .await,
            "moderation_apply_sanction",
        );
        assert_unauthenticated(
            moderation_lift_sanction("user".to_string()).await,
            "moderation_lift_sanction",
        );
        assert_unauthenticated(
            moderation_list_games(String::new(), 0).await,
            "moderation_list_games",
        );
        assert_unauthenticated(
            moderation_get_game("game".to_string()).await,
            "moderation_get_game",
        );
        assert_unauthenticated(
            moderation_update_game(GameEditInput::default()).await,
            "moderation_update_game",
        );
        assert_unauthenticated(
            moderation_delete_game("game".to_string()).await,
            "moderation_delete_game",
        );
        assert_unauthenticated(moderation_recent_audit(0).await, "moderation_recent_audit");
    }

    #[tokio::test]
    async fn every_moderation_endpoint_rejects_authenticated_non_admins() {
        use dioxus::fullstack::FullstackContext;
        use dioxus::server::axum::http::Request;
        use sea_orm::{ActiveModelTrait, EntityTrait, Set};
        use uuid::Uuid;

        use crate::{
            api::types::UserStatus,
            server::{
                entities::{session as session_entity, user},
                test_support::TestDatabase,
            },
        };

        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };
        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
            email: Set("non-admin@example.com".to_string()),
            username: Set("non-admin".to_string()),
            member_since: Set(0),
            elo: Set(400),
            games_played: Set(0),
            games_won: Set(0),
            role: Set(UserRole::User),
            status: Set(UserStatus::Active),
            suspended_until: Set(None),
            status_reason: Set(None),
            moderated_at: Set(None),
            moderated_by: Set(None),
            ..Default::default()
        }
        .insert(&database.connection)
        .await
        .expect("insertion utilisateur de test impossible");
        let session_id = Uuid::now_v7();
        session_entity::ActiveModel {
            id: Set(session_id),
            user_id: Set(user_id),
            expires_at: Set(4_000_000_000),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session de test impossible");

        let user_model = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur de test présent");
        let session_model = session_entity::Entity::find_by_id(session_id)
            .one(&database.connection)
            .await
            .expect("lecture session impossible")
            .expect("session de test présente");

        let mut parts = Request::builder()
            .method("POST")
            .uri("/")
            .body(())
            .expect("requête de test invalide")
            .into_parts()
            .0;
        parts.extensions.insert(session_model);
        parts.extensions.insert(user_model);
        let context = FullstackContext::new(parts);

        context
            .scope(async {
                assert_forbidden(
                    moderation_list_users(String::new(), None, 0).await,
                    "moderation_list_users",
                );
                assert_forbidden(
                    moderation_get_user("user".to_string()).await,
                    "moderation_get_user",
                );
                assert_forbidden(
                    moderation_update_stats(
                        "user".to_string(),
                        UserStatsUpdate {
                            elo: 400,
                            best_elo: 400,
                            games_played: 0,
                            games_won: 0,
                        },
                    )
                    .await,
                    "moderation_update_stats",
                );
                assert_forbidden(
                    moderation_change_username("user".to_string(), "new-name".to_string()).await,
                    "moderation_change_username",
                );
                assert_forbidden(
                    moderation_reset_password("user".to_string()).await,
                    "moderation_reset_password",
                );
                assert_forbidden(
                    moderation_set_role("user".to_string(), UserRole::User).await,
                    "moderation_set_role",
                );
                assert_forbidden(
                    moderation_set_game_history_visibility("user".to_string(), false).await,
                    "moderation_set_game_history_visibility",
                );
                assert_forbidden(
                    moderation_apply_sanction(
                        "user".to_string(),
                        SanctionInput {
                            kind: SanctionKind::Suspend,
                            reason: "motif".to_string(),
                            duration_hours: Some(1),
                        },
                    )
                    .await,
                    "moderation_apply_sanction",
                );
                assert_forbidden(
                    moderation_lift_sanction("user".to_string()).await,
                    "moderation_lift_sanction",
                );
                assert_forbidden(
                    moderation_list_games(String::new(), 0).await,
                    "moderation_list_games",
                );
                assert_forbidden(
                    moderation_get_game("game".to_string()).await,
                    "moderation_get_game",
                );
                assert_forbidden(
                    moderation_update_game(GameEditInput::default()).await,
                    "moderation_update_game",
                );
                assert_forbidden(
                    moderation_delete_game("game".to_string()).await,
                    "moderation_delete_game",
                );
                assert_forbidden(moderation_recent_audit(0).await, "moderation_recent_audit");
            })
            .await;

        database.cleanup().await;
    }
}
