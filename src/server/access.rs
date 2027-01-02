//! Contrôle d'accès, rôles et état de modération.
//!
//! Le rôle effectif d'un utilisateur est toujours recalculé depuis la base et
//! la liste `ADMIN_EMAILS` chargée au démarrage à chaque requête : une
//! rétrogradation ou un redémarrage après modification de `ADMIN_EMAILS` prend
//! donc effet immédiatement, sans écriture en base. Les emails listés dans
//! `ADMIN_EMAILS` reçoivent le rôle admin effectif et ne peuvent pas être
//! rétrogradés ni sanctionnés tant qu'ils y figurent.

use sea_orm::{sea_query::Expr, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter};
use uuid::Uuid;

use crate::{
    api::{error::AppError, types::UserStatus, utils::format_date_and_hour},
    server::{auth::session, config, db, entities::user, utils},
};

fn forbidden(message: impl Into<String>) -> AppError {
    AppError::Forbidden {
        message: message.into(),
    }
}

/// Vrai si l'email fait partie de la liste `ADMIN_EMAILS` chargée au démarrage.
pub fn is_env_admin(email: &str) -> bool {
    is_env_admin_with(config::admin_emails(), email)
}

/// Variante explicite de `is_env_admin` pour les tests et transactions.
pub(crate) fn is_env_admin_with(
    admin_emails: Option<&config::AdminEmailsConfig>,
    email: &str,
) -> bool {
    admin_emails.is_some_and(|admin_emails| admin_emails.is_admin_email(email))
}

/// Vrai si l'utilisateur possède le rôle admin en base ou via `ADMIN_EMAILS`.
pub fn is_admin(user: &user::Model) -> bool {
    user.role.is_admin() || is_env_admin(&user.email)
}

/// Calcule en une passe le rôle admin effectif et l'appartenance à
/// `ADMIN_EMAILS`.
pub(crate) fn effective_admin_with(
    user: &user::Model,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> (bool, bool) {
    let is_env_admin = is_env_admin_with(admin_emails, &user.email);
    (user.role.is_admin() || is_env_admin, is_env_admin)
}

/// Variante explicite de `is_admin` pour les tests.
#[cfg(test)]
pub(crate) fn is_admin_with_env_admins(
    user: &user::Model,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> bool {
    effective_admin_with(user, admin_emails).0
}

/// Vrai si le compte peut se connecter et utiliser l'application.
pub fn is_active(user: &user::Model) -> bool {
    user.status.is_active()
}

/// Message affiché à la connexion lorsqu'un compte est sanctionné.
pub fn sanction_message(user: &user::Model) -> String {
    match user.status {
        UserStatus::Banned => format!(
            "Ce compte est banni.{}",
            user.status_reason
                .as_deref()
                .map(|reason| format!(" Motif : {reason}"))
                .unwrap_or_default()
        ),
        UserStatus::Suspended => {
            let duration = match user.suspended_until {
                Some(until) => format!(" jusqu'au {}", format_date_and_hour(until.max(0) as u64)),
                None => " indéfiniment".to_string(),
            };
            format!(
                "Ce compte est suspendu{duration}.{}",
                user.status_reason
                    .as_deref()
                    .map(|reason| format!(" Motif : {reason}"))
                    .unwrap_or_default()
            )
        }
        UserStatus::Active => "Ce compte n'est pas autorisé à se connecter.".to_string(),
    }
}

/// Réactive automatiquement une suspension arrivée à échéance.
///
/// Retourne `None` si le compte est banni ou encore suspendu.
#[allow(dead_code)] // façade historique conservée ; les appelants utilisent la variante explicite
pub async fn refresh_sanction_state(user: user::Model) -> Result<Option<user::Model>, AppError> {
    let db = db::get().await?;
    refresh_sanction_state_with_conn(db, user).await
}

/// Variante explicite de `refresh_sanction_state` pour les transactions.
pub async fn refresh_sanction_state_with_conn(
    conn: &impl ConnectionTrait,
    user: user::Model,
) -> Result<Option<user::Model>, AppError> {
    match user.status {
        UserStatus::Active => Ok(Some(user)),
        UserStatus::Suspended => {
            let now = utils::current_time_secs() as i64;
            let expired = user.suspended_until.is_some_and(|until| until <= now);
            if !expired {
                return Ok(None);
            }

            // Réactivation conditionnelle : ne jamais écraser un bannissement
            // ou une nouvelle suspension posée concurremment.
            user::Entity::update_many()
                .col_expr(user::Column::Status, Expr::value(UserStatus::Active))
                .col_expr(
                    user::Column::SuspendedUntil,
                    Expr::value(Option::<i64>::None),
                )
                .col_expr(
                    user::Column::StatusReason,
                    Expr::value(Option::<String>::None),
                )
                .filter(user::Column::Id.eq(user.id))
                .filter(user::Column::Status.eq(UserStatus::Suspended))
                .filter(user::Column::SuspendedUntil.lte(now))
                .exec(conn)
                .await
                .map_err(db::db_err)?;

            let refreshed = user::Entity::find_by_id(user.id)
                .one(conn)
                .await
                .map_err(db::db_err)?;
            Ok(refreshed.filter(|current| current.status == UserStatus::Active))
        }
        UserStatus::Banned => Ok(None),
    }
}

/// Applique le contrôle de connexion (sanction) sur une connexion explicite.
///
/// Ne modifie jamais le rôle : l'appartenance à `ADMIN_EMAILS` est un override
/// runtime évalué à chaque requête, jamais persisté en base.
pub(crate) async fn prepare_login_user_with_conn(
    conn: &impl ConnectionTrait,
    user: user::Model,
) -> Result<user::Model, AppError> {
    let original = user.clone();
    let Some(user) = refresh_sanction_state_with_conn(conn, user).await? else {
        return Err(forbidden(sanction_message(&original)));
    };

    Ok(user)
}

/// Vérifie qu'un compte peut se connecter.
pub async fn prepare_login(user_id: Uuid) -> Result<(), AppError> {
    let db = db::get().await?;
    let Some(user) = db::get_user(user_id).await? else {
        return Err(forbidden("Compte introuvable"));
    };

    prepare_login_user_with_conn(db, user).await?;
    Ok(())
}

/// Autorise un utilisateur déjà chargé à accéder à la modération.
pub(crate) fn authorize_admin_with(
    user: Option<&user::Model>,
    admin_emails: Option<&config::AdminEmailsConfig>,
) -> Result<(), AppError> {
    let Some(user) = user else {
        return Err(AppError::Unauthenticated);
    };
    if !is_active(user) {
        return Err(forbidden("Compte suspendu ou banni"));
    }
    if !effective_admin_with(user, admin_emails).0 {
        return Err(forbidden("Accès réservé aux administrateurs"));
    }
    Ok(())
}

/// Récupère l'utilisateur courant et exige le rôle admin.
///
/// Toute server function de modération commence par cet appel. Le middleware
/// HTTP a déjà chargé et mis en cache l'utilisateur validé dans les extensions
/// de la requête ; en son absence (appel direct), l'utilisateur est rechargé
/// depuis la base. Le contrôle `is_admin` est toujours refait ici
/// (défense en profondeur).
pub async fn require_admin() -> Result<user::Model, AppError> {
    let session_record = session::require_from_extension()?;

    let cached_user =
        session::get_user_from_extension().filter(|user| user.id == session_record.user_id);

    let user = match cached_user {
        Some(user) => user,
        None => {
            let db = db::get().await?;
            let Some(user) = db::get_user_with_conn(db, session_record.user_id).await? else {
                return Err(forbidden("Compte introuvable"));
            };
            let original = user.clone();
            let user = match refresh_sanction_state_with_conn(db, user).await? {
                Some(user) => user,
                None => return Err(forbidden(sanction_message(&original))),
            };
            session::ensure_session_credentials_valid_with_conn(db, user.id).await?;
            user
        }
    };

    authorize_admin_with(Some(&user), config::admin_emails())?;
    Ok(user)
}

#[cfg(test)]
mod tests {
    use sea_orm::{ActiveModelTrait, EntityTrait, Set};
    use uuid::Uuid;

    use crate::{
        api::{
            error::AppError,
            types::{UserRole, UserStatus},
        },
        server::{config::AdminEmailsConfig, entities::user, test_support::TestDatabase},
    };

    use super::{
        authorize_admin_with, is_admin_with_env_admins, is_env_admin_with,
        prepare_login_user_with_conn,
    };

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

    fn admin_emails(raw: &str) -> AdminEmailsConfig {
        AdminEmailsConfig::parse(raw).expect("liste ADMIN_EMAILS valide")
    }

    #[test]
    fn effective_admin_is_persisted_role_or_runtime_env_override() {
        let listed = admin_emails("Admin@Example.com");
        let env_only = user_model(UserRole::User, " Admin@Example.com ");
        let not_listed = user_model(UserRole::User, "other@example.com");
        let persisted = user_model(UserRole::Admin, "other@example.com");

        assert!(is_admin_with_env_admins(&env_only, Some(&listed)));
        assert!(is_env_admin_with(Some(&listed), &env_only.email));
        assert_eq!(env_only.role, UserRole::User);

        assert!(!is_admin_with_env_admins(&not_listed, Some(&listed)));
        assert!(is_admin_with_env_admins(&persisted, Some(&listed)));
        assert!(!is_env_admin_with(Some(&listed), &persisted.email));
    }

    #[test]
    fn removing_env_override_revokes_only_env_granted_admin() {
        let listed = admin_emails("admin@example.com");
        let removed = admin_emails("");
        let env_only = user_model(UserRole::User, "admin@example.com");
        let persisted = user_model(UserRole::Admin, "admin@example.com");

        assert!(is_admin_with_env_admins(&env_only, Some(&listed)));
        assert!(!is_admin_with_env_admins(&env_only, Some(&removed)));
        assert!(!is_admin_with_env_admins(&env_only, None));

        assert!(is_admin_with_env_admins(&persisted, Some(&listed)));
        assert!(is_admin_with_env_admins(&persisted, Some(&removed)));
        assert!(!is_env_admin_with(Some(&removed), &persisted.email));
    }

    #[test]
    fn admin_authorization_maps_unauthenticated_and_forbidden_classes() {
        let listed = admin_emails("env-admin@example.com");
        let regular = user_model(UserRole::User, "user@example.com");
        let env_admin = user_model(UserRole::User, "env-admin@example.com");
        let persisted_admin = user_model(UserRole::Admin, "admin@example.com");
        let suspended_admin = {
            let mut model = persisted_admin.clone();
            model.status = UserStatus::Suspended;
            model.suspended_until = Some(4_000_000_000);
            model
        };

        assert_eq!(
            authorize_admin_with(None, Some(&listed)),
            Err(AppError::Unauthenticated)
        );
        assert!(matches!(
            authorize_admin_with(Some(&regular), Some(&listed)),
            Err(AppError::Forbidden { message }) if message == "Accès réservé aux administrateurs"
        ));
        assert!(matches!(
            authorize_admin_with(Some(&suspended_admin), Some(&listed)),
            Err(AppError::Forbidden { message }) if message == "Compte suspendu ou banni"
        ));
        assert_eq!(
            authorize_admin_with(Some(&env_admin), Some(&listed)),
            Ok(())
        );
        assert_eq!(
            authorize_admin_with(Some(&persisted_admin), Some(&listed)),
            Ok(())
        );
    }

    #[tokio::test]
    async fn require_admin_without_request_is_unauthenticated() {
        assert_eq!(
            super::require_admin().await,
            Err(AppError::Unauthenticated),
            "sans session dans la requête, la modération doit refuser en Unauthenticated"
        );
    }

    #[tokio::test]
    async fn login_check_does_not_persist_env_admin_role_or_reactivate_suspended_user() {
        let Some(database) = TestDatabase::create_migrated().await else {
            return;
        };

        let listed = admin_emails("env-admin@example.com");
        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
            email: Set("env-admin@example.com".to_string()),
            username: Set("env-admin".to_string()),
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

        let user = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur introuvable");
        assert!(is_admin_with_env_admins(&user, Some(&listed)));

        let outcome = prepare_login_user_with_conn(&database.connection, user)
            .await
            .expect("contrôle de connexion impossible");
        assert_eq!(outcome.role, UserRole::User);

        let stored = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur introuvable");
        assert_eq!(stored.role, UserRole::User);

        user::ActiveModel {
            id: Set(user_id),
            status: Set(UserStatus::Suspended),
            suspended_until: Set(Some(4_000_000_000)),
            status_reason: Set(Some("motif de test".to_string())),
            ..Default::default()
        }
        .update(&database.connection)
        .await
        .expect("suspension de test impossible");
        let suspended = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur introuvable");

        let outcome = prepare_login_user_with_conn(&database.connection, suspended).await;
        assert!(matches!(
            outcome,
            Err(AppError::Forbidden { message }) if message.contains("suspendu")
        ));

        let stored = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur introuvable");
        assert_eq!(stored.role, UserRole::User);
        assert_eq!(stored.status, UserStatus::Suspended);

        database.cleanup().await;
    }
}
