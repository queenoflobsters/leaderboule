//! Logique métier de la modération.
//!
//! Toutes les fonctions publiques reçoivent l'administrateur déjà authentifié
//! par `access::require_admin`. Les modifications de partie sont transactionnelles
//! et commencent par annuler les effets de l'ancienne partie avant d'appliquer
//! les nouveaux, afin que l'Elo et les compteurs restent cohérents.

use dioxus::logger::tracing::warn;
use sea_orm::DatabaseTransaction;
use uuid::Uuid;

use crate::{
    api::{error::AppError, moderation::ModerationUserSummary, types::UserRole},
    server::{access, config, db, entities::user},
};

mod games;
mod queries;
mod sanctions;
mod users;

pub use games::{delete_game, get_game, list_games, update_game};
#[cfg(test)]
pub(crate) use games::{delete_game_with_db, list_games_with_conn, update_game_with_db};
pub use queries::recent_audit;
pub use sanctions::{apply_sanction, lift_sanction, set_role};
#[cfg(test)]
pub(crate) use sanctions::{apply_sanction_with_db, set_role_with_db};
pub use users::{
    change_username, get_user_detail, list_users, reset_password, set_game_history_visibility,
    update_stats,
};
#[cfg(test)]
pub(crate) use users::{
    change_username_with_db, reset_password_with_db, set_game_history_visibility_with_db,
    update_stats_with_db,
};

const TIMELINE_LIMIT: usize = 80;

fn validation(message: impl Into<String>) -> AppError {
    AppError::Validation {
        field: None,
        message: message.into(),
    }
}

fn invalid_user_id() -> AppError {
    validation("Identifiant utilisateur invalide")
}

fn invalid_game_id() -> AppError {
    validation("Identifiant de partie invalide")
}

fn not_found(message: &str) -> AppError {
    AppError::NotFound {
        message: message.to_string(),
    }
}

fn conflict(message: impl Into<String>) -> AppError {
    AppError::Conflict {
        message: message.into(),
    }
}

fn forbidden(message: impl Into<String>) -> AppError {
    AppError::Forbidden {
        message: message.into(),
    }
}

fn summary(user: &user::Model) -> ModerationUserSummary {
    let (is_admin, is_env_admin) = access::effective_admin_with(user, config::admin_emails());
    summary_from_effective_roles(user, is_admin, is_env_admin)
}

#[cfg(test)]
fn summary_with_env_admins(
    user: &user::Model,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> ModerationUserSummary {
    let (is_admin, is_env_admin) = access::effective_admin_with(user, admin_emails);
    summary_from_effective_roles(user, is_admin, is_env_admin)
}

fn summary_from_effective_roles(
    user: &user::Model,
    is_admin: bool,
    is_env_admin: bool,
) -> ModerationUserSummary {
    ModerationUserSummary {
        id: user.id.to_string(),
        username: user.username.clone(),
        email: user.email.clone(),
        role: if is_admin { UserRole::Admin } else { user.role },
        status: user.status,
        elo: user.elo,
        best_elo: user.best_elo,
        games_played: user.games_played,
        games_won: user.games_won,
        games_lost: user.games_lost() as i64,
        win_ratio: user.win_ratio(),
        rank: None,
        member_since: user.member_since.max(0) as u64,
        suspended_until: user.suspended_until.map(|until| until.max(0) as u64),
        status_reason: user.status_reason.clone(),
        is_env_admin,
        show_game_history: user.show_game_history,
    }
}

fn activity_label(kind: &str) -> &'static str {
    match kind {
        "login" => "Connexion",
        "logout" => "Déconnexion",
        "game_recorded" => "Partie enregistrée",
        "username_changed" => "Nom modifié",
        "password_changed" => "Mot de passe modifié",
        "game_history_visibility_changed" => "Visibilité de l'historique modifiée",
        "sanction" => "Sanction",
        _ => "Activité",
    }
}

fn audit_label(action: &str) -> &'static str {
    match action {
        "update_stats" => "Statistiques modifiées",
        "change_username" => "Nom forcé",
        "reset_password" => "Mot de passe réinitialisé",
        "set_role" => "Rôle modifié",
        "suspend" => "Suspension",
        "ban" => "Bannissement",
        "lift_sanction" => "Sanction levée",
        "update_game" => "Partie modifiée",
        "delete_game" => "Partie supprimée",
        "set_game_history_visibility" => "Visibilité des parties modifiée",
        _ => "Action de modération",
    }
}

/// Finalise une transaction de modération de façon explicite (commit ou rollback).
async fn finish_transaction<T>(
    operation: &'static str,
    transaction: DatabaseTransaction,
    outcome: Result<T, AppError>,
) -> Result<T, AppError> {
    match outcome {
        Ok(value) => {
            transaction.commit().await.map_err(db::db_err)?;
            Ok(value)
        }
        Err(error) => {
            if let Err(rollback_error) = transaction.rollback().await {
                warn!(
                    operation,
                    cause = %crate::server::error::describe_db_error(&rollback_error),
                    "Modération : échec du rollback de la transaction"
                );
            }
            Err(error)
        }
    }
}

fn generate_temporary_password() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[cfg(test)]
mod tests {
    use sea_orm::{
        sea_query::LockType, ActiveModelTrait, ColumnTrait, EntityTrait, PaginatorTrait,
        QueryFilter, QueryOrder, QuerySelect, Set, TransactionTrait,
    };
    use std::time::Duration;
    use uuid::Uuid;

    use crate::{
        api::{
            db::global::GameSendItem,
            error::AppError,
            moderation::{GameEditInput, SanctionInput, UserStatsUpdate},
            types::{SanctionKind, UserRole, UserStatus},
        },
        server::{
            access,
            auth::credentials,
            config::AdminEmailsConfig,
            db,
            elo::{self, UserWithElo},
            entities::{audit_log, game, game_player, session, user, user_cred},
            test_support::TestDatabase,
        },
    };

    use super::{
        apply_sanction_with_db, change_username_with_db, delete_game_with_db,
        generate_temporary_password, list_games_with_conn, reset_password_with_db,
        set_game_history_visibility_with_db, set_role_with_db, summary_with_env_admins,
        update_game_with_db, update_stats_with_db,
    };
    use crate::server::auth::UserAuthTry;

    async fn setup_database() -> Option<TestDatabase> {
        TestDatabase::create_migrated().await
    }

    async fn seed_user_with_email(
        database: &TestDatabase,
        username: &str,
        email: &str,
        with_credentials: Option<&str>,
        role: UserRole,
    ) -> Uuid {
        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
            email: Set(email.to_string()),
            username: Set(username.to_string()),
            member_since: Set(0),
            elo: Set(400),
            games_played: Set(0),
            games_won: Set(0),
            role: Set(role),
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

        if let Some(password) = with_credentials {
            let password_hash = credentials::create_hash(password)
                .await
                .expect("hash de test impossible");
            user_cred::ActiveModel {
                id: Set(Uuid::now_v7()),
                user_id: Set(user_id),
                password_hash: Set(password_hash),
                must_change_password: Set(false),
            }
            .insert(&database.connection)
            .await
            .expect("insertion identifiants de test impossible");
        }

        user_id
    }

    async fn seed_user(
        database: &TestDatabase,
        username: &str,
        with_credentials: Option<&str>,
        role: UserRole,
    ) -> Uuid {
        let email = format!("test-{}@example.com", Uuid::now_v7().simple());
        seed_user_with_email(database, username, &email, with_credentials, role).await
    }

    fn admin_emails(raw: &str) -> AdminEmailsConfig {
        AdminEmailsConfig::parse(raw).expect("liste ADMIN_EMAILS valide")
    }

    fn user_model(role: UserRole, email: &str) -> user::Model {
        user::Model {
            id: Uuid::now_v7(),
            email: email.to_string(),
            username: "test-user".to_string(),
            member_since: 0,
            elo: 400,
            best_elo: 400,
            games_played: 0,
            games_won: 0,
            role,
            status: UserStatus::Active,
            suspended_until: None,
            status_reason: None,
            moderated_at: None,
            moderated_by: None,
            show_game_history: true,
        }
    }

    async fn insert_session(database: &TestDatabase, user_id: Uuid) {
        session::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            expires_at: Set(4_000_000_000),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session de test impossible");
    }

    async fn seed_game(
        database: &TestDatabase,
        recorder_username: &str,
        winning_team: &[&str],
        losing_team: &[&str],
        won_score: u64,
        lost_score: u64,
    ) -> Uuid {
        let recorder = user::Entity::find()
            .filter(user::Column::Username.eq(recorder_username))
            .one(&database.connection)
            .await
            .expect("lecture du rapporteur impossible")
            .expect("rapporteur présent");
        db::register_game_with_db(
            &database.connection,
            recorder.id,
            GameSendItem {
                left_score: won_score,
                right_score: lost_score,
                left_team: winning_team.iter().map(|name| name.to_string()).collect(),
                right_team: losing_team.iter().map(|name| name.to_string()).collect(),
            },
        )
        .await
        .expect("appel register_game impossible");

        game::Entity::find()
            .order_by_desc(game::Column::PlayedAt)
            .order_by_desc(game::Column::Id)
            .one(&database.connection)
            .await
            .expect("lecture partie impossible")
            .expect("partie créée")
            .id
    }

    async fn load_actor(database: &TestDatabase, username: &str) -> user::Model {
        let id = seed_user(database, username, None, UserRole::Admin).await;
        user::Entity::find_by_id(id)
            .one(&database.connection)
            .await
            .expect("lecture acteur impossible")
            .expect("acteur présent")
    }

    #[test]
    fn temporary_password_is_64_hex_chars_and_random() {
        let first = generate_temporary_password();
        let second = generate_temporary_password();
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|character| character.is_ascii_hexdigit()));
        assert_ne!(first, second);
    }

    #[test]
    fn visibility_activity_kind_has_a_french_label() {
        assert_eq!(
            super::activity_label("game_history_visibility_changed"),
            "Visibilité de l'historique modifiée"
        );
    }

    #[tokio::test]
    async fn reset_password_issues_temporary_password_upserts_credentials_revokes_sessions_and_audits(
    ) {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "admin-reset",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let target_id = seed_user(
            &database,
            "target-reset",
            Some("ancien-mot-de-passe"),
            UserRole::User,
        )
        .await;
        insert_session(&database, target_id).await;
        insert_session(&database, target_id).await;

        let issued = reset_password_with_db(&database.connection, &actor, target_id.to_string())
            .await
            .expect("réinitialisation impossible");

        assert_eq!(issued.temporary_password.len(), 64);
        assert!(issued
            .temporary_password
            .chars()
            .all(|character| character.is_ascii_hexdigit()));

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(target_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);

        assert_eq!(
            credentials::verify_with_conn(&database.connection, target_id, "ancien-mot-de-passe")
                .await
                .expect("vérification de l'ancien mot de passe impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                target_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(target_id)
        );

        let sessions = session::Entity::find()
            .filter(session::Column::UserId.eq(target_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());

        let audits = audit_log::Entity::find()
            .filter(audit_log::Column::TargetUserId.eq(target_id))
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible");
        assert_eq!(audits.len(), 1);
        assert_eq!(audits[0].action, "reset_password");
        assert!(!audits[0].details.contains(&issued.temporary_password));

        // Un compte sans ligne user_creds reçoit une insertion avec le drapeau.
        let passwordless_id =
            seed_user(&database, "passwordless-reset", None, UserRole::User).await;
        let inserted =
            reset_password_with_db(&database.connection, &actor, passwordless_id.to_string())
                .await
                .expect("réinitialisation du compte sans mot de passe impossible");
        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(passwordless_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants insérés attendus");
        assert!(credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                passwordless_id,
                &inserted.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(passwordless_id)
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn reset_password_unknown_user_fails_without_side_effects() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "admin-reset-missing",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");

        let outcome =
            reset_password_with_db(&database.connection, &actor, Uuid::now_v7().to_string()).await;
        match outcome {
            Err(AppError::NotFound { message }) => assert_eq!(message, "Utilisateur introuvable"),
            Ok(_) => panic!("réinitialisation inattendue pour un utilisateur absent"),
            Err(error) => panic!("erreur inattendue : {error:?}"),
        }

        let audits = audit_log::Entity::find()
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible");
        assert!(audits.is_empty());

        database.cleanup().await;
    }

    #[test]
    fn moderation_summary_reflects_effective_env_admin_and_removal() {
        let listed = admin_emails("env-admin@example.com");
        let removed = admin_emails("");
        let env_only = user_model(UserRole::User, "env-admin@example.com");
        let persisted = user_model(UserRole::Admin, "persisted@example.com");

        let summary = summary_with_env_admins(&env_only, Some(&listed));
        assert_eq!(summary.role, UserRole::Admin);
        assert!(summary.is_env_admin);
        assert_eq!(env_only.role, UserRole::User);

        let summary = summary_with_env_admins(&env_only, Some(&removed));
        assert_eq!(summary.role, UserRole::User);
        assert!(!summary.is_env_admin);

        let summary = summary_with_env_admins(&persisted, Some(&removed));
        assert_eq!(summary.role, UserRole::Admin);
        assert!(!summary.is_env_admin);
    }

    #[tokio::test]
    async fn env_protection_lifts_after_removal_for_persisted_admin() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "persisted-actor",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let target_id = seed_user_with_email(
            &database,
            "persisted-target",
            "persisted@example.com",
            None,
            UserRole::Admin,
        )
        .await;

        let listed = admin_emails("PERSISTED@example.com");
        let removed = admin_emails("");
        let target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert!(access::is_env_admin_with(Some(&listed), &target.email));
        assert!(access::is_admin_with_env_admins(&target, Some(&removed)));

        let demotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&listed),
        )
        .await;
        assert!(matches!(
            demotion,
            Err(AppError::Forbidden { message })
                if message
                    == "Cet utilisateur est administrateur via ADMIN_EMAILS et ne peut pas être rétrogradé"
        ));

        let sanction = SanctionInput {
            kind: SanctionKind::Ban,
            reason: "motif de test".to_string(),
            duration_hours: None,
        };
        let refused = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction.clone(),
            Some(&listed),
        )
        .await;
        assert!(matches!(
            refused,
            Err(AppError::Forbidden { message })
                if message
                    == "Retirez d'abord le rôle administrateur avant de sanctionner ce compte"
        ));

        let still_admin = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(still_admin.role, UserRole::Admin);

        set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&removed),
        )
        .await
        .expect("rétrogradation impossible");

        apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction,
            Some(&removed),
        )
        .await
        .expect("sanction impossible");

        let demoted_and_banned = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(demoted_and_banned.role, UserRole::User);
        assert_eq!(demoted_and_banned.status, UserStatus::Banned);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn env_only_admin_loses_override_without_db_role_write() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user(
            &database,
            "env-only-actor",
            Some("admin-password"),
            UserRole::Admin,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let target_id = seed_user_with_email(
            &database,
            "env-only-target",
            "env-only@example.com",
            None,
            UserRole::User,
        )
        .await;

        let listed = admin_emails("ENV-ONLY@example.com");
        let removed = admin_emails("");
        let target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert!(access::is_admin_with_env_admins(&target, Some(&listed)));
        assert_eq!(target.role, UserRole::User);

        let demotion = set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&listed),
        )
        .await;
        assert!(matches!(
            demotion,
            Err(AppError::Forbidden { message }) if message.contains("ADMIN_EMAILS")
        ));

        let sanction = SanctionInput {
            kind: SanctionKind::Suspend,
            reason: "motif de test".to_string(),
            duration_hours: Some(1),
        };
        let refused = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction.clone(),
            Some(&listed),
        )
        .await;
        assert!(matches!(
            refused,
            Err(AppError::Forbidden { message }) if message.contains("administrateur")
        ));

        let still_user = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(still_user.role, UserRole::User);

        assert!(!access::is_admin_with_env_admins(
            &still_user,
            Some(&removed)
        ));

        set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::User,
            Some(&removed),
        )
        .await
        .expect("rétrogradation impossible");

        apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            sanction,
            Some(&removed),
        )
        .await
        .expect("sanction impossible");

        let after_removal = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture de la cible impossible")
            .expect("cible introuvable");
        assert_eq!(after_removal.role, UserRole::User);
        assert_eq!(after_removal.status, UserStatus::Suspended);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn env_admin_promotion_is_a_no_op_and_never_persisted() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor_id = seed_user_with_email(
            &database,
            "env-self",
            "env-self@example.com",
            Some("admin-password"),
            UserRole::User,
        )
        .await;
        let target_id = seed_user_with_email(
            &database,
            "env-target",
            "env-target@example.com",
            None,
            UserRole::User,
        )
        .await;
        let actor = user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'administrateur impossible")
            .expect("administrateur introuvable");
        let listed = admin_emails("ENV-SELF@example.com, env-target@example.com");

        set_role_with_db(
            &database.connection,
            &actor,
            actor_id.to_string(),
            UserRole::Admin,
            Some(&listed),
        )
        .await
        .expect("promotion impossible");

        set_role_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserRole::Admin,
            Some(&listed),
        )
        .await
        .expect("promotion impossible");

        let self_demotion = set_role_with_db(
            &database.connection,
            &actor,
            actor_id.to_string(),
            UserRole::User,
            Some(&listed),
        )
        .await;
        assert!(matches!(
            self_demotion,
            Err(AppError::Forbidden { message })
                if message == "Vous ne pouvez pas retirer votre propre rôle administrateur"
        ));

        for user_id in [actor_id, target_id] {
            let stored = user::Entity::find_by_id(user_id)
                .one(&database.connection)
                .await
                .expect("lecture de la cible impossible")
                .expect("cible introuvable");
            assert_eq!(stored.role, UserRole::User);
        }

        let audits = audit_log::Entity::find()
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible");
        assert!(audits.is_empty());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn moderation_validation_and_not_found_errors_are_typed() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "validation-actor").await;
        let target_id = seed_user(&database, "validation-target", None, UserRole::User).await;

        let invalid_stats = update_stats_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            UserStatsUpdate {
                elo: -1,
                best_elo: 0,
                games_played: 0,
                games_won: 0,
            },
        )
        .await;
        assert!(matches!(invalid_stats, Err(AppError::Validation { .. })));

        let invalid_sanction = apply_sanction_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            SanctionInput {
                kind: SanctionKind::Suspend,
                reason: "x".to_string(),
                duration_hours: Some(1),
            },
            None,
        )
        .await;
        assert!(matches!(invalid_sanction, Err(AppError::Validation { .. })));

        let unknown_user = update_stats_with_db(
            &database.connection,
            &actor,
            Uuid::now_v7().to_string(),
            UserStatsUpdate {
                elo: 400,
                best_elo: 400,
                games_played: 0,
                games_won: 0,
            },
        )
        .await;
        assert!(matches!(unknown_user, Err(AppError::NotFound { .. })));

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn update_stats_and_register_game_are_serialized() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "stats-actor").await;
        let target_id = seed_user(&database, "stats-target", None, UserRole::User).await;
        let opponent_id = seed_user(&database, "stats-opponent", None, UserRole::User).await;

        let update = UserStatsUpdate {
            elo: 1000,
            best_elo: 1000,
            games_played: 10,
            games_won: 5,
        };
        // Verrou témoin sur la cible : les deux opérations doivent l'attendre
        // avant de lire/écrire les statistiques.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let stats_db = database.connection.clone();
        let stats_actor = actor.clone();
        let stats_barrier = barrier.clone();
        let stats_task = tokio::spawn(async move {
            stats_barrier.wait().await;
            update_stats_with_db(&stats_db, &stats_actor, target_id.to_string(), update).await
        });
        let game_db = database.connection.clone();
        let game_barrier = barrier.clone();
        let game_task = tokio::spawn(async move {
            game_barrier.wait().await;
            db::register_game_with_db(
                &game_db,
                target_id,
                GameSendItem {
                    left_score: 13,
                    right_score: 8,
                    left_team: vec!["stats-target".to_string()],
                    right_team: vec!["stats-opponent".to_string()],
                },
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let stats_result = stats_task.await.expect("tâche update_stats");
        let game_result = game_task.await.expect("tâche register_game");
        stats_result.expect("update_stats impossible");
        game_result.expect("register_game impossible");

        let apply_game = |target: (i64, i64, i64, i64), opponent: (i64, i64, i64, i64)| {
            let changes = elo::compute_changes(
                13,
                8,
                vec![UserWithElo {
                    id: target_id,
                    elo: target.0.max(0) as u64,
                    games_played: target.2.max(0) as u64,
                }],
                vec![UserWithElo {
                    id: opponent_id,
                    elo: opponent.0.max(0) as u64,
                    games_played: opponent.2.max(0) as u64,
                }],
            );
            let mut new_target = target;
            let mut new_opponent = opponent;
            for update in changes {
                let stats = if update.id == target_id {
                    &mut new_target
                } else {
                    &mut new_opponent
                };
                stats.0 = (stats.0 + update.elo_change).max(0);
                stats.1 = stats.1.max(stats.0);
                stats.2 += 1;
                if update.won {
                    stats.3 += 1;
                }
            }
            (new_target, new_opponent)
        };
        let initial = (400i64, 400i64, 0i64, 0i64);
        let after_stats = (1000i64, 1000i64, 10i64, 5i64);
        let update_then_game = apply_game(after_stats, initial);
        let (_, game_then_update_opponent) = apply_game(initial, initial);
        let game_then_update = (after_stats, game_then_update_opponent);

        let stored_target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture cible impossible")
            .expect("cible présente");
        let stored_opponent = user::Entity::find_by_id(opponent_id)
            .one(&database.connection)
            .await
            .expect("lecture adversaire impossible")
            .expect("adversaire présent");
        let actual = (
            (
                stored_target.elo,
                stored_target.best_elo,
                stored_target.games_played,
                stored_target.games_won,
            ),
            (
                stored_opponent.elo,
                stored_opponent.best_elo,
                stored_opponent.games_played,
                stored_opponent.games_won,
            ),
        );
        assert!(
            actual == update_then_game || actual == game_then_update,
            "état non sérialisé : {actual:?} ; attendu {update_then_game:?} ou {game_then_update:?}"
        );

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn update_stats_uses_no_key_update_lock_compatible_with_key_share() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "stats-lock-actor").await;
        let target_id = seed_user(&database, "stats-lock-target", None, UserRole::User).await;

        // Un `FOR KEY SHARE` (comme celui pris par les clés étrangères
        // d'audit_logs) ne doit pas bloquer `update_stats`.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock(LockType::KeyShare)
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");

        let update = UserStatsUpdate {
            elo: 1000,
            best_elo: 1000,
            games_played: 10,
            games_won: 5,
        };
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            update_stats_with_db(&database.connection, &actor, target_id.to_string(), update),
        )
        .await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        result
            .expect("update_stats ne doit pas attendre un FOR KEY SHARE")
            .expect("update_stats impossible");

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_delete_game_reverses_effects_once() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "delete-actor").await;
        let winner_id = seed_user(&database, "delete-winner", None, UserRole::User).await;
        let loser_id = seed_user(&database, "delete-loser", None, UserRole::User).await;
        let game_id = seed_game(
            &database,
            "delete-winner",
            &["delete-winner"],
            &["delete-loser"],
            13,
            8,
        )
        .await;

        // Verrou témoin sur la partie : les deux suppressions doivent
        // l'attendre avant de lire et d'annuler ses effets.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        game::Entity::find_by_id(game_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("partie témoin présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let first_db = database.connection.clone();
        let first_actor = actor.clone();
        let first_game = game_id.to_string();
        let first_barrier = barrier.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            delete_game_with_db(&first_db, &first_actor, first_game).await
        });
        let second_db = database.connection.clone();
        let second_actor = actor.clone();
        let second_game = game_id.to_string();
        let second_barrier = barrier.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            delete_game_with_db(&second_db, &second_actor, second_game).await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let first = first.await.expect("tâche 1");
        let second = second.await.expect("tâche 2");
        let results = [first, second];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(
            results
                .iter()
                .filter(|result| matches!(result, Err(AppError::NotFound { message }) if message == "Partie introuvable"))
                .count(),
            1
        );

        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            0
        );
        assert_eq!(
            game_player::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage participations"),
            0
        );
        for user_id in [winner_id, loser_id] {
            let stored = user::Entity::find_by_id(user_id)
                .one(&database.connection)
                .await
                .expect("lecture utilisateur impossible")
                .expect("utilisateur présent");
            assert_eq!(stored.elo, 400);
            assert_eq!(stored.games_played, 0);
            assert_eq!(stored.games_won, 0);
        }

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_update_and_delete_game_never_double_reverses() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "race-actor").await;
        let winner_id = seed_user(&database, "race-winner", None, UserRole::User).await;
        let loser_id = seed_user(&database, "race-loser", None, UserRole::User).await;
        let game_id = seed_game(
            &database,
            "race-winner",
            &["race-winner"],
            &["race-loser"],
            13,
            8,
        )
        .await;

        let update_input = GameEditInput {
            game_id: game_id.to_string(),
            won_score: 13,
            lost_score: 0,
            winning_team: vec!["race-winner".to_string()],
            losing_team: vec!["race-loser".to_string()],
        };
        // Verrou témoin sur la partie : modification et suppression doivent
        // l'attendre avant de lire l'ancien état.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        game::Entity::find_by_id(game_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("partie témoin présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let update_db = database.connection.clone();
        let update_actor = actor.clone();
        let update_barrier = barrier.clone();
        let update = tokio::spawn(async move {
            update_barrier.wait().await;
            update_game_with_db(&update_db, &update_actor, update_input).await
        });
        let delete_db = database.connection.clone();
        let delete_actor = actor;
        let delete_game_id = game_id.to_string();
        let delete_barrier = barrier.clone();
        let delete = tokio::spawn(async move {
            delete_barrier.wait().await;
            delete_game_with_db(&delete_db, &delete_actor, delete_game_id).await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");
        let update_result = update.await.expect("tâche update");
        let delete_result = delete.await.expect("tâche delete");
        assert!(matches!(delete_result, Ok(())));
        assert!(
            matches!(update_result, Ok(()))
                || matches!(
                    &update_result,
                    Err(AppError::NotFound { message }) if message == "Partie introuvable"
                ),
            "résultat update inattendu : {update_result:?}"
        );

        assert_eq!(
            game::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage parties"),
            0
        );
        assert_eq!(
            game_player::Entity::find()
                .count(&database.connection)
                .await
                .expect("comptage participations"),
            0
        );
        for user_id in [winner_id, loser_id] {
            let stored = user::Entity::find_by_id(user_id)
                .one(&database.connection)
                .await
                .expect("lecture utilisateur impossible")
                .expect("utilisateur présent");
            assert_eq!(stored.elo, 400);
            assert_eq!(stored.games_played, 0);
            assert_eq!(stored.games_won, 0);
        }

        database.cleanup().await;
    }

    #[tokio::test]
    async fn list_games_total_is_kept_for_out_of_range_pages_and_exact_id_search() {
        let Some(database) = setup_database().await else {
            return;
        };
        let _a = seed_user(&database, "game-search-a", None, UserRole::User).await;
        let _b = seed_user(&database, "game-search-b", None, UserRole::User).await;
        let _c = seed_user(&database, "game-search-c", None, UserRole::User).await;
        let _d = seed_user(&database, "game-search-d", None, UserRole::User).await;
        let game_a = seed_game(
            &database,
            "game-search-a",
            &["game-search-a"],
            &["game-search-b"],
            13,
            8,
        )
        .await;
        let _game_b = seed_game(
            &database,
            "game-search-c",
            &["game-search-c"],
            &["game-search-d"],
            13,
            5,
        )
        .await;

        let out_of_range = list_games_with_conn(&database.connection, String::new(), 99)
            .await
            .expect("liste hors bornes impossible");
        assert!(out_of_range.items.is_empty());
        assert_eq!(out_of_range.total, 2);
        assert_eq!(out_of_range.page, 99);

        let first_page = list_games_with_conn(&database.connection, String::new(), 0)
            .await
            .expect("liste page 0 impossible");
        assert_eq!(first_page.items.len(), 2);
        assert_eq!(first_page.total, 2);

        let by_player = list_games_with_conn(&database.connection, "search-a".to_string(), 0)
            .await
            .expect("recherche joueur impossible");
        assert_eq!(by_player.total, 1);
        assert_eq!(by_player.items.len(), 1);
        assert_eq!(by_player.items[0].id, game_a.to_string());

        let by_id = list_games_with_conn(&database.connection, game_a.to_string(), 0)
            .await
            .expect("recherche identifiant impossible");
        assert_eq!(by_id.total, 1);
        assert_eq!(by_id.items.len(), 1);
        assert_eq!(by_id.items[0].id, game_a.to_string());

        let empty = list_games_with_conn(&database.connection, "aucun-resultat".to_string(), 0)
            .await
            .expect("recherche vide impossible");
        assert!(empty.items.is_empty());
        assert_eq!(empty.total, 0);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn moderation_game_history_visibility_updates_flag_and_audits_changes() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "visibility-actor").await;
        let target_id = seed_user(&database, "visibility-target", None, UserRole::User).await;

        let invalid = set_game_history_visibility_with_db(
            &database.connection,
            &actor,
            "invalid-id".to_string(),
            false,
        )
        .await;
        assert!(matches!(invalid, Err(AppError::Validation { .. })));

        let missing = set_game_history_visibility_with_db(
            &database.connection,
            &actor,
            Uuid::now_v7().to_string(),
            false,
        )
        .await;
        assert!(matches!(missing, Err(AppError::NotFound { .. })));

        set_game_history_visibility_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            false,
        )
        .await
        .expect("masquage par modération impossible");
        // Rejouer la même valeur est un no-op sans audit dupliqué.
        set_game_history_visibility_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            false,
        )
        .await
        .expect("second masquage idempotent impossible");

        let target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("lecture cible impossible")
            .expect("cible présente");
        assert!(!target.show_game_history);
        assert!(!super::summary_from_effective_roles(&target, false, false).show_game_history);

        let audit_count = audit_log::Entity::find()
            .filter(audit_log::Column::TargetUserId.eq(target_id))
            .filter(audit_log::Column::Action.eq("set_game_history_visibility"))
            .count(&database.connection)
            .await
            .expect("comptage audit impossible");
        assert_eq!(audit_count, 1);

        set_game_history_visibility_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            true,
        )
        .await
        .expect("réaffichage par modération impossible");
        let target = user::Entity::find_by_id(target_id)
            .one(&database.connection)
            .await
            .expect("relecture cible impossible")
            .expect("cible toujours présente");
        assert!(target.show_game_history);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn moderation_change_username_reports_duplicate_friendly() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "rename-actor").await;
        let _first = seed_user(&database, "Jean Dupont", None, UserRole::User).await;
        let target_id = seed_user(&database, "rename-target", None, UserRole::User).await;

        let result = change_username_with_db(
            &database.connection,
            &actor,
            target_id.to_string(),
            "  Jean@@Dupont  ".to_string(),
        )
        .await;
        assert!(matches!(
            result,
            Err(AppError::Conflict { message })
                if message == "Ce nom d'utilisateur est déjà utilisé"
        ));

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn moderation_change_username_reports_update_time_unique_conflict() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "rename-update-actor").await;
        let target_id = seed_user(&database, "rename-update-target", None, UserRole::User).await;

        // Bloque la mise à jour de la cible après le pré-contrôle de disponibilité,
        // puis insère un concurrent avec le nom demandé.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let change_db = database.connection.clone();
        let change_actor = actor.clone();
        let change_barrier = barrier.clone();
        let change = tokio::spawn(async move {
            change_barrier.wait().await;
            change_username_with_db(
                &change_db,
                &change_actor,
                target_id.to_string(),
                "Course Cible".to_string(),
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        let _competitor = seed_user(&database, "Course Cible", None, UserRole::User).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");

        let result = change.await.expect("tâche");
        assert!(matches!(
            result,
            Err(AppError::Conflict { message })
                if message == "Ce nom d'utilisateur est déjà utilisé"
        ));

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_change_username_audits_are_serialized() {
        let Some(database) = setup_database().await else {
            return;
        };
        let actor = load_actor(&database, "rename-chain-actor").await;
        let target_id = seed_user(&database, "rename-chain-target", None, UserRole::User).await;

        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target_id)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("cible présente");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(3));

        let first_db = database.connection.clone();
        let first_actor = actor.clone();
        let first_barrier = barrier.clone();
        let first = tokio::spawn(async move {
            first_barrier.wait().await;
            change_username_with_db(
                &first_db,
                &first_actor,
                target_id.to_string(),
                "alpha-rename".to_string(),
            )
            .await
        });
        let second_db = database.connection.clone();
        let second_actor = actor;
        let second_barrier = barrier.clone();
        let second = tokio::spawn(async move {
            second_barrier.wait().await;
            change_username_with_db(
                &second_db,
                &second_actor,
                target_id.to_string(),
                "beta-rename".to_string(),
            )
            .await
        });
        barrier.wait().await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        monitor
            .rollback()
            .await
            .expect("libération du verrou témoin");

        assert_eq!(
            first.await.expect("tâche 1").expect("appel 1"),
            "alpha-rename"
        );
        assert_eq!(
            second.await.expect("tâche 2").expect("appel 2"),
            "beta-rename"
        );

        let mut details: Vec<String> = audit_log::Entity::find()
            .filter(audit_log::Column::Action.eq("change_username"))
            .all(&database.connection)
            .await
            .expect("lecture de l'audit impossible")
            .into_iter()
            .map(|log| log.details)
            .collect();
        details.sort();
        let mut alpha_then_beta = vec![
            "Nom « rename-chain-target » → « alpha-rename »".to_string(),
            "Nom « alpha-rename » → « beta-rename »".to_string(),
        ];
        alpha_then_beta.sort();
        let mut beta_then_alpha = vec![
            "Nom « rename-chain-target » → « beta-rename »".to_string(),
            "Nom « beta-rename » → « alpha-rename »".to_string(),
        ];
        beta_then_alpha.sort();
        assert!(
            details == alpha_then_beta || details == beta_then_alpha,
            "transitions d'audit non sérialisées : {details:?}"
        );

        database.cleanup().await;
    }
}
