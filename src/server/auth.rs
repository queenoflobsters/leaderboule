use crate::{
    api::{
        error::AppError,
        types::{UserRole, UserStatus},
        validation::{
            normalize_email, sanitize_username, validate_password, validate_username,
            PASSWORD_MAX_CHARS,
        },
    },
    client::route::Route,
    server::{
        access, audit, config, db, elo,
        entities::{session as session_entity, user, user_cred},
        error::{describe_app_error, log_internal_error},
        helloasso, utils,
    },
};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use dioxus::{
    fullstack::{response::IntoResponse, FullstackContext, Redirect},
    prelude::*,
    server::axum::{
        self,
        extract::Request,
        http::{
            header::{HOST, ORIGIN, SET_COOKIE},
            HeaderValue,
        },
        middleware::Next,
        response::Response,
    },
};
use reqwest::{
    header::{HeaderMap, ACCEPT},
    Method,
};
use sea_orm::{
    sea_query::LockType, ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection,
    DatabaseTransaction, DbBackend, DbErr, EntityTrait, QueryFilter, QuerySelect, Set, Statement,
    TransactionTrait,
};
use serde::{Deserialize, Serialize};
use std::str::FromStr;
use uuid::Uuid;

/// Identifiant d'une session utilisateur dans la base de données.
#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(transparent)]
pub struct SessionToken(pub Uuid);

impl SessionToken {
    /// Crée un nouveau `SessionToken` avec un UUID v7.
    pub fn new_v7() -> Self {
        Self(Uuid::now_v7())
    }
}

impl std::fmt::Display for SessionToken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(formatter)
    }
}

impl FromStr for SessionToken {
    type Err = uuid::Error;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value.parse().map(Self)
    }
}

/// Résultat d'une tentative de connexion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserAuthTry {
    Success(Uuid),
    PasswordChangeRequired(Uuid),
    WrongPassword,
}

/// Erreur métier de la finalisation d'un mot de passe temporaire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletePasswordChangeError {
    InvalidTemporaryPassword,
    ReuseTemporaryPassword,
    InvalidNewPassword(String),
    Forbidden(String),
    Server(AppError),
}

impl From<AppError> for CompletePasswordChangeError {
    fn from(error: AppError) -> Self {
        Self::Server(error)
    }
}

impl From<CompletePasswordChangeError> for AppError {
    fn from(error: CompletePasswordChangeError) -> Self {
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
            CompletePasswordChangeError::Server(error) => error,
        }
    }
}

/// Gère la session de l'utilisateur.
///
/// - L'utilisateur se connecte et un `session_token` est créé.
/// - Le token est enregistré en base, associé à l'utilisateur.
/// - Le token est stocké dans un cookie.
/// - À chaque requête le middleware vérifie le cookie et retrouve la session.
pub mod session {
    use super::*;

    const OPERATION: &str = "auth::session_get";

    /// Récupère un `SessionToken` directement depuis les headers.
    pub fn parse_token_from_cookie(headers: &HeaderMap) -> Option<SessionToken> {
        let cookie_header = headers.get(axum::http::header::COOKIE)?.to_str().ok()?;

        cookie_header.split(';').find_map(|cookie| {
            let (key, value) = cookie.trim().split_once('=')?;
            (key == "session_token")
                .then(|| value.parse().ok())
                .flatten()
        })
    }

    /// Supprime la session courante de la base de données, si elle existe.
    pub async fn delete() -> Result<(), AppError> {
        let Some(session_record) = get_from_extension() else {
            return Ok(());
        };

        session_entity::Entity::delete_by_id(session_record.id)
            .exec(db::get().await?)
            .await
            .map_err(db::db_err)?;

        Ok(())
    }

    /// Taille d'un lot de purge des sessions expirées.
    const SESSION_CLEANUP_BATCH_SIZE: i64 = 1000;
    /// Nombre maximal de lots supprimés par tick de nettoyage.
    const SESSION_CLEANUP_MAX_BATCHES: u64 = 10;

    /// Supprime les sessions expirées par lots bornés (purge périodique ou explicite).
    pub(crate) async fn delete_expired_with_conn(
        conn: &impl ConnectionTrait,
    ) -> Result<u64, DbErr> {
        let now = utils::current_time_secs() as i64;
        let mut total = 0u64;
        for _ in 0..SESSION_CLEANUP_MAX_BATCHES {
            let result = conn
                .execute_raw(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    r#"
                    WITH doomed AS (
                        SELECT id
                        FROM sessions
                        WHERE expires_at <= $1
                        ORDER BY expires_at
                        LIMIT $2
                    )
                    DELETE FROM sessions s
                    USING doomed d
                    WHERE s.id = d.id
                    "#,
                    [now.into(), SESSION_CLEANUP_BATCH_SIZE.into()],
                ))
                .await?;
            let deleted = result.rows_affected();
            total += deleted;
            if deleted < SESSION_CLEANUP_BATCH_SIZE as u64 {
                break;
            }
        }
        Ok(total)
    }

    /// Récupère la session et l'utilisateur actif validé depuis la base de données.
    ///
    /// Une erreur base transitoire est traitée comme une absence de session
    /// sans supprimer la session : seule une session expirée ou rattachée à un
    /// compte bloqué/introuvable est retirée.
    pub async fn get_from_db(
        session_token: &SessionToken,
    ) -> Option<(session_entity::Model, user::Model)> {
        let db = match db::get().await {
            Ok(db) => db,
            Err(error) => {
                warn!(
                    operation = OPERATION,
                    cause = describe_app_error(&error),
                    "AUTH : base de données indisponible pour vérifier la session"
                );
                return None;
            }
        };

        get_from_db_with_conn(db, session_token).await
    }

    /// Variante explicite de `get_from_db` sur une connexion fournie.
    pub(crate) async fn get_from_db_with_conn(
        conn: &impl ConnectionTrait,
        session_token: &SessionToken,
    ) -> Option<(session_entity::Model, user::Model)> {
        let session_match = match session_entity::Entity::find_by_id(session_token.0)
            .one(conn)
            .await
        {
            Ok(Some(session)) => session,
            Ok(None) => return None,
            Err(error) => {
                warn!(
                    operation = OPERATION,
                    cause = %crate::server::error::describe_db_error(&error),
                    "AUTH : erreur de lecture de la session en base"
                );
                return None;
            }
        };

        if session_match.expires_at <= utils::current_time_secs() as i64 {
            debug!("AUTH : session expirée");
            if let Err(error) = session_entity::Entity::delete_by_id(session_match.id)
                .exec(conn)
                .await
            {
                warn!(
                    operation = OPERATION,
                    cause = %crate::server::error::describe_db_error(&error),
                    "AUTH : impossible de supprimer une session expirée"
                );
            }
            return None;
        }

        // Une session ne doit pas survivre à un bannissement ou à une
        // suspension. Une suspension expirée est réactivée au passage.
        let user = match db::get_user_with_conn(conn, session_match.user_id).await {
            Ok(Some(user)) => user,
            Ok(None) => {
                debug!("AUTH : session rattachée à un compte introuvable, suppression");
                if let Err(error) = session_entity::Entity::delete_by_id(session_match.id)
                    .exec(conn)
                    .await
                {
                    warn!(
                        operation = OPERATION,
                        cause = %crate::server::error::describe_db_error(&error),
                        "AUTH : impossible de supprimer une session orpheline"
                    );
                }
                return None;
            }
            Err(error) => {
                warn!(
                    operation = OPERATION,
                    cause = describe_app_error(&error),
                    "AUTH : erreur de lecture du compte lié à la session"
                );
                return None;
            }
        };

        let active_user = match access::refresh_sanction_state_with_conn(conn, user).await {
            Ok(user) => user,
            Err(error) => {
                warn!(
                    operation = OPERATION,
                    cause = describe_app_error(&error),
                    "AUTH : erreur lors de la vérification de l'état du compte"
                );
                return None;
            }
        };

        let Some(active_user) = active_user else {
            debug!("AUTH : session rattachée à un compte bloqué, suppression");
            if let Err(error) = session_entity::Entity::delete_by_id(session_match.id)
                .exec(conn)
                .await
            {
                warn!(
                    operation = OPERATION,
                    cause = %crate::server::error::describe_db_error(&error),
                    "AUTH : impossible de supprimer une session bloquée"
                );
            }
            return None;
        };

        let must_change_password = match user_cred::Entity::find()
            .select_only()
            .column(user_cred::Column::MustChangePassword)
            .filter(user_cred::Column::UserId.eq(session_match.user_id))
            .into_tuple::<bool>()
            .one(conn)
            .await
        {
            Ok(Some(must_change_password)) => must_change_password,
            Ok(None) => {
                debug!("AUTH : session sans identifiants de mot de passe, suppression");
                if let Err(error) = session_entity::Entity::delete_by_id(session_match.id)
                    .exec(conn)
                    .await
                {
                    warn!(
                        operation = OPERATION,
                        cause = %crate::server::error::describe_db_error(&error),
                        "AUTH : impossible de supprimer une session sans identifiants de mot de passe"
                    );
                }
                return None;
            }
            Err(error) => {
                warn!(
                    operation = OPERATION,
                    cause = %crate::server::error::describe_db_error(&error),
                    "AUTH : erreur de lecture des identifiants liés à la session"
                );
                return None;
            }
        };

        if must_change_password {
            debug!(
                "AUTH : session rattachée à un changement de mot de passe obligatoire, suppression"
            );
            if let Err(error) = session_entity::Entity::delete_by_id(session_match.id)
                .exec(conn)
                .await
            {
                warn!(
                    operation = OPERATION,
                    cause = %crate::server::error::describe_db_error(&error),
                    "AUTH : impossible de supprimer une session avec changement de mot de passe requis"
                );
            }
            return None;
        }

        debug!("AUTH : session valide");
        Some((session_match, active_user))
    }

    /// Défense en profondeur pour les chemins qui rechargent l'utilisateur sans
    /// extension en cache : refuse les sessions dont les identifiants sont
    /// absents ou exigent un changement de mot de passe.
    pub(crate) async fn ensure_session_credentials_valid_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
    ) -> Result<(), AppError> {
        let must_change_password = user_cred::Entity::find()
            .select_only()
            .column(user_cred::Column::MustChangePassword)
            .filter(user_cred::Column::UserId.eq(user_id))
            .into_tuple::<bool>()
            .one(conn)
            .await
            .map_err(db::db_err)?;

        match must_change_password {
            Some(false) => Ok(()),
            _ => Err(AppError::Unauthenticated),
        }
    }

    /// Récupère le `SessionRecord` depuis l'extension axum,
    /// qui a été populée par le middleware.
    pub fn get_from_extension() -> Option<session_entity::Model> {
        let ctx = FullstackContext::current()?;
        ctx.extension::<session_entity::Model>()
    }

    /// Récupère l'utilisateur validé mis en cache par le middleware HTTP.
    pub fn get_user_from_extension() -> Option<user::Model> {
        let ctx = FullstackContext::current()?;
        ctx.extension::<user::Model>()
    }

    /// Exige une session dans la requête courante.
    pub fn require_from_extension() -> Result<session_entity::Model, AppError> {
        get_from_extension().ok_or(AppError::Unauthenticated)
    }

    /// Retourne l'utilisateur authentifié (cache requête ou rechargement contrôlé).
    pub async fn require_user() -> Result<user::Model, AppError> {
        let session_record = require_from_extension()?;
        if let Some(user) =
            get_user_from_extension().filter(|user| user.id == session_record.user_id)
        {
            return Ok(user);
        }

        let db = db::get().await?;
        let Some(user) = db::get_user_with_conn(db, session_record.user_id).await? else {
            return Err(AppError::Unauthenticated);
        };
        let original = user.clone();
        let user = match access::refresh_sanction_state_with_conn(db, user).await? {
            Some(user) => user,
            None => {
                return Err(AppError::Forbidden {
                    message: access::sanction_message(&original),
                })
            }
        };
        ensure_session_credentials_valid_with_conn(db, user.id).await?;
        Ok(user)
    }

    /// Variante explicite pour les transactions (rotation de mot de passe).
    pub(crate) async fn create_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
    ) -> Result<SessionToken, AppError> {
        let session_token = SessionToken::new_v7();
        let expires_at = (utils::current_time_secs() + utils::THIRTY_DAYS_IN_SECS) as i64;

        session_entity::ActiveModel {
            id: Set(session_token.0),
            user_id: Set(user_id),
            expires_at: Set(expires_at),
        }
        .insert(conn)
        .await
        .map_err(db::db_err)?;

        debug!("AUTH : session créée pour l'utilisateur {user_id}");

        Ok(session_token)
    }
}

/// Gestion des cookies.
///
/// On y stocke uniquement le `session_token`.
pub mod cookie {
    use super::*;

    /// Génère le header HTTP du cookie et le range dans la réponse.
    pub fn create_in_response(session_token: SessionToken) -> Result<(), AppError> {
        let cookie_str = format!(
            "session_token={}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={}",
            session_token.0,
            utils::THIRTY_DAYS_IN_SECS
        );

        let ctx = FullstackContext::current().ok_or_else(|| {
            log_internal_error(
                "auth::cookie",
                "contexte de requête indisponible pour le cookie de session",
            )
        })?;
        let header_val = HeaderValue::from_str(&cookie_str)
            .map_err(|error| log_internal_error("auth::cookie", error))?;
        ctx.add_response_header(SET_COOKIE, header_val);

        debug!("AUTH : cookie de session ajouté à la réponse");

        Ok(())
    }

    /// Péremption un cookie en générant un nouveau vide.
    pub fn clear_from_response() -> Result<(), AppError> {
        let clear_cookie = "session_token=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0";

        if let Some(ctx) = FullstackContext::current() {
            if let Ok(val) = HeaderValue::from_str(clear_cookie) {
                ctx.add_response_header(SET_COOKIE, val);
            }
        }

        Ok(())
    }
}

/// Middleware d'authentification.
pub mod middleware {

    use super::*;

    /// Raison d'un refus de validation `Origin`/`Host`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub(crate) enum OriginCheckError {
        MissingOrigin,
        InvalidOrigin,
        OriginNotAllowed,
        MissingHost,
        InvalidHost,
        HostMismatch,
    }

    /// Vérifie si le chemin appartient aux server functions `/api/*`.
    pub(crate) fn is_api_path(path: &str) -> bool {
        path == "/api" || path.starts_with("/api/")
    }

    /// Vérifie `Origin` et `Host` pour les requêtes mutantes.
    ///
    /// Fonction pure : les méthodes non mutantes passent toujours, les autres
    /// exigent un `Origin` dans la liste autorisée et un `Host` qui pointe vers
    /// la même autorité hôte:port (ports 80/443 normalisés), ou vers l'autorité
    /// interne du proxy `dx serve` configurée pour le développement. Les
    /// en-têtes `X-Forwarded-*` ne sont jamais consultés.
    pub(crate) fn check_origin_host(
        method: &Method,
        headers: &HeaderMap,
        origin_config: &config::OriginConfig,
        dev_proxy_host: Option<&config::DevProxyHost>,
    ) -> Result<(), OriginCheckError> {
        if !is_state_changing_method(method) {
            return Ok(());
        }

        let mut origins = headers.get_all(ORIGIN).iter();
        let origin_value = origins.next().ok_or(OriginCheckError::MissingOrigin)?;
        if origins.next().is_some() {
            return Err(OriginCheckError::InvalidOrigin);
        }
        let origin_str = origin_value
            .to_str()
            .map_err(|_| OriginCheckError::InvalidOrigin)?;
        let origin =
            config::parse_origin(origin_str).map_err(|_| OriginCheckError::InvalidOrigin)?;
        if !origin_config.contains(&origin) {
            return Err(OriginCheckError::OriginNotAllowed);
        }

        let mut hosts = headers.get_all(HOST).iter();
        let host_value = hosts.next().ok_or(OriginCheckError::MissingHost)?;
        if hosts.next().is_some() {
            return Err(OriginCheckError::InvalidHost);
        }
        let host_str = host_value
            .to_str()
            .map_err(|_| OriginCheckError::InvalidHost)?;
        let (host, port) =
            config::parse_authority(host_str).ok_or(OriginCheckError::InvalidHost)?;
        let effective_port = port.unwrap_or_else(|| origin.scheme.default_port());
        let host_matches_origin = host == origin.host && effective_port == origin.port;
        let host_matches_dev_proxy =
            dev_proxy_host.is_some_and(|proxy| proxy.matches(&host, effective_port));
        if !host_matches_origin && !host_matches_dev_proxy {
            return Err(OriginCheckError::HostMismatch);
        }

        Ok(())
    }

    fn is_state_changing_method(method: &Method) -> bool {
        matches!(
            *method,
            Method::POST | Method::PUT | Method::PATCH | Method::DELETE
        )
    }

    /// Axum Middleware : valide l'origine puis remplit la session si le cookie est valide.
    ///
    /// - Les requêtes mutantes `/api/*` sont d'abord soumises à la validation
    ///   `Origin`/`Host` avant toute lecture de session ou de base.
    /// - Les assets statiques sont servis sans vérification.
    /// - Si le cookie correspond à une session valide, la session est ajoutée
    ///   aux extensions de la requête.
    /// - Une navigation vers une page privée non authentifiée redirige vers le
    ///   login. Les appels d'API passent et décideront eux-mêmes quoi faire.
    pub async fn server_auth_guard(mut req: Request, next: Next) -> Response {
        let path = req.uri().path().to_string();
        debug!("GUARD : requête reçue");

        if is_api_path(&path) {
            let Some(origin_config) = config::public_origins() else {
                error!(
                    operation = "auth::guard",
                    cause = "configuration des origines indisponible",
                    "GUARD : configuration des origines indisponible"
                );
                return origin_forbidden_response();
            };
            if let Err(rejection) = check_origin_host(
                req.method(),
                req.headers(),
                origin_config,
                config::dev_proxy_host(),
            ) {
                debug!("GUARD : requête API refusée (Origin/Host invalide : {rejection:?})");
                return origin_forbidden_response();
            }
        }

        if is_static_asset(&path) {
            debug!("GUARD : static asset, forwarding request");
            return next.run(req).await;
        }

        debug!("GUARD : checking for auth");
        let authenticated =
            if let Some(session_token) = session::parse_token_from_cookie(req.headers()) {
                debug!("GUARD : cookie de session trouvé");
                session::get_from_db(&session_token).await
            } else {
                None
            };

        if let Some((session_record, user)) = &authenticated {
            debug!("GUARD : session_record found in db, inserting axum extension");
            req.extensions_mut().insert(session_record.clone());
            req.extensions_mut().insert(user.clone());
        }

        // Deuxième barrière, au niveau HTTP, pour toutes les server functions
        // de modération. Les fonctions elles-mêmes revérifient le rôle et
        // renvoient aussi un 403, mais ce garde couvre les appels directs.
        if path.starts_with("/api/moderation") {
            let allowed = authenticated
                .as_ref()
                .is_some_and(|(_, user)| access::is_admin(user));
            if !allowed {
                debug!("GUARD : moderation API call refused for non-admin");
                return forbidden_response();
            }
        }

        let is_nav = is_page_navigation(req.headers(), req.method());
        let route = Route::from_str(&path).unwrap_or(Route::PageNotFound { segments: vec![] });

        if is_nav && !route.is_public() {
            let Some((_, user)) = &authenticated else {
                return Redirect::to(&Route::Login.to_string()).into_response();
            };

            if route.is_admin_only() && !access::is_admin(user) {
                debug!("GUARD : moderation page refused for non-admin");
                return Redirect::to(&Route::Leaderboard.to_string()).into_response();
            }
        }

        debug!("GUARD : forwarding request");
        next.run(req).await
    }

    /// Réponse JSON minimale renvoyée aux appels d'API de modération refusés.
    fn forbidden_response() -> Response {
        forbidden_json("Accès réservé aux administrateurs")
    }

    /// Réponse JSON minimale renvoyée quand `Origin`/`Host` est refusé.
    fn origin_forbidden_response() -> Response {
        forbidden_json("Origine ou hôte de la requête non autorisé")
    }

    pub(super) fn forbidden_json(message: &'static str) -> Response {
        Response::builder()
            .status(axum::http::StatusCode::FORBIDDEN)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(format!(
                r#"{{"message":"{message}","code":403}}"#
            )))
            .unwrap_or_else(|_| Response::new(axum::body::Body::empty()))
    }

    /// Vérifie si la requête correspond à un asset public.
    pub(crate) fn is_static_asset(path: &str) -> bool {
        if path.starts_with("/public")
            || path.starts_with("/_dioxus")
            || path.starts_with("/assets")
            || path.starts_with("/wasm")
            || path.starts_with("/fonts")
        {
            return true;
        }

        // Un fichier à la racine (ex. /manifest.json) est un asset ; un chemin
        // de page comme `/user/jean.dupont` ne doit jamais être ignoré par le
        // garde d'authentification.
        let trimmed = path.trim_start_matches('/');
        !trimmed.contains('/') && trimmed.contains('.')
    }

    /// Vérifie si la requête correspond à une navigation.
    fn is_page_navigation(headers: &HeaderMap, method: &Method) -> bool {
        if let Some(mode) = headers.get("sec-fetch-mode") {
            if mode == "navigate" {
                return true;
            }
        }

        if let Some(dest) = headers.get("sec-fetch-dest") {
            if dest == "document" {
                return true;
            }
        }

        // Fallback pour les vieux clients : GET qui demande du HTML.
        if method == Method::GET {
            if let Some(accept) = headers.get(ACCEPT).and_then(|h| h.to_str().ok()) {
                if accept.contains("text/html") {
                    return true;
                }
            }
        }

        false
    }
}

pub mod account {
    use super::*;

    /// Construit un nom d'utilisateur valide (3 à 32 caractères) à partir des
    /// informations Helloasso.
    pub(super) fn generate_username(
        first_name: Option<&str>,
        last_name: Option<&str>,
        name_id: &str,
    ) -> String {
        let raw = match (first_name, last_name) {
            (None, None) => format!("Anonyme {name_id}"),
            (Some(first), None) => first.to_string(),
            (None, Some(last)) => format!("Humain {last}"),
            (Some(first), Some(last)) => format!("{first} {last}"),
        };
        let sanitized = sanitize_username(&raw);
        if sanitized.chars().count() < 3 {
            sanitize_username(&format!("Anonyme {name_id}"))
        } else {
            sanitized
        }
    }

    /// Résultat de la vérification des identifiants de connexion.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub(crate) enum LoginCheck {
        Success {
            user_id: Uuid,
            password_hash: String,
        },
        PasswordChangeRequired(Uuid),
        WrongPassword,
        NonexistentAccount,
    }

    /// Vérifie si l'utilisateur existe et si le mot de passe est le bon.
    pub(crate) async fn check_login(email: &str, password: &str) -> Result<LoginCheck, AppError> {
        let db = db::get().await?;
        debug!("AUTH : recherche de l'utilisateur en base");

        let Some(user_record) = db::get_user_by_email_with_conn(db, email).await? else {
            debug!("AUTH : utilisateur introuvable en base");
            return Ok(LoginCheck::NonexistentAccount);
        };

        debug!("AUTH : utilisateur trouvé en base");
        check_login_user_with_conn(db, user_record.id, password).await
    }

    #[allow(dead_code)] // variante explicite utilisée par les tests DB et appelants directs
    pub(crate) async fn check_login_with_conn(
        conn: &impl ConnectionTrait,
        email: &str,
        password: &str,
    ) -> Result<LoginCheck, AppError> {
        debug!("AUTH : recherche de l'utilisateur en base");

        let Some(user_record) = db::get_user_by_email_with_conn(conn, email).await? else {
            debug!("AUTH : utilisateur introuvable en base");
            return Ok(LoginCheck::NonexistentAccount);
        };

        debug!("AUTH : utilisateur trouvé en base");
        check_login_user_with_conn(conn, user_record.id, password).await
    }

    async fn check_login_user_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
        password: &str,
    ) -> Result<LoginCheck, AppError> {
        Ok(
            match credentials::verify_password_with_conn(conn, user_id, password).await? {
                credentials::PasswordVerification::Success {
                    user_id,
                    password_hash,
                } => LoginCheck::Success {
                    user_id,
                    password_hash,
                },
                credentials::PasswordVerification::PasswordChangeRequired(user_id) => {
                    LoginCheck::PasswordChangeRequired(user_id)
                }
                credentials::PasswordVerification::WrongPassword => LoginCheck::WrongPassword,
            },
        )
    }

    /// Appelle Helloasso pour vérifier si l'utilisateur est un adhérent.
    /// Si oui, crée le `UserRecord` et son mot de passe.
    pub async fn try_create(email: &str, password: &str) -> Result<(Uuid, String), AppError> {
        debug!("AUTH : vérification de l'adhésion auprès de Helloasso");
        let email = normalize_email(email);
        let helloasso_payer = helloasso::get_adherent(&email).await?;

        let Some(payer) = helloasso_payer else {
            debug!("AUTH : aucun adhérent Helloasso correspondant, connexion refusée");
            return Err(AppError::Validation {
                field: Some("email".to_string()),
                message: "Cet email n'est pas enregistré chez Helloasso".to_string(),
            });
        };
        debug!("AUTH : adhérent Helloasso trouvé");
        if let Err(message) = validate_password(password) {
            return Err(AppError::Validation {
                field: Some("password".to_string()),
                message,
            });
        }

        let password_hash = credentials::create_hash(password).await?;
        let user_id = create_account_in_db(payer, &password_hash).await?;
        Ok((user_id, password_hash))
    }

    /// Crée le compte (utilisateur + identifiants) dans une seule transaction.
    async fn create_account_in_db(
        payer: helloasso::PayerInfo,
        password_hash: &str,
    ) -> Result<Uuid, AppError> {
        let db = db::get().await?;
        create_account_with_db(db, payer, password_hash).await
    }

    /// Variante explicite de `create_account_in_db` sur une connexion fournie.
    ///
    /// L'utilisateur et ses identifiants sont insérés atomiquement : un échec
    /// de l'insertion des identifiants annule aussi la création du compte.
    pub(crate) async fn create_account_with_db(
        db: &DatabaseConnection,
        payer: helloasso::PayerInfo,
        password_hash: &str,
    ) -> Result<Uuid, AppError> {
        let transaction = db.begin().await.map_err(db::db_err)?;
        let outcome = create_account_in_tx(&transaction, payer, password_hash).await;
        match outcome {
            Ok(user_id) => {
                transaction.commit().await.map_err(db::db_err)?;
                Ok(user_id)
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    warn!(
                        operation = "auth::create_account",
                        cause = %crate::server::error::describe_db_error(&rollback_error),
                        "AUTH : échec du rollback de la création de compte"
                    );
                }
                Err(error)
            }
        }
    }

    async fn create_account_in_tx(
        transaction: &DatabaseTransaction,
        payer: helloasso::PayerInfo,
        password_hash: &str,
    ) -> Result<Uuid, AppError> {
        let user_id = create_user_record_in_db_with_conn(transaction, payer).await?;
        credentials::insert_with_conn(transaction, user_id, password_hash).await?;
        Ok(user_id)
    }

    /// Variante explicite de `create_user_record_in_db`.
    ///
    /// Le rôle persisté est toujours `User` : l'override `ADMIN_EMAILS` est
    /// appliqué à la lecture, jamais recopié en base à la création du compte.
    pub(crate) async fn create_user_record_in_db_with_conn(
        conn: &impl ConnectionTrait,
        payer: helloasso::PayerInfo,
    ) -> Result<Uuid, AppError> {
        let email = payer.email.ok_or_else(|| {
            log_internal_error("auth::create_user", "réponse Helloasso sans adresse email")
        })?;
        let email = normalize_email(&email);
        let name_id: String = Uuid::new_v4()
            .simple()
            .to_string()
            .chars()
            .take(8)
            .collect();
        let username = generate_username(
            payer.first_name.as_deref(),
            payer.last_name.as_deref(),
            &name_id,
        );

        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
            email: Set(email),
            username: Set(username),
            member_since: Set(utils::current_time_secs() as i64),
            elo: Set(elo::DEFAULT_ELO as i64),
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
        .insert(conn)
        .await
        .map_err(db::db_err)?;

        debug!(
            "AUTH : successfully created user inside db with id {:?}",
            user_id
        );

        Ok(user_id)
    }

    /// Change le nom d'utilisateur.
    pub async fn change_username(
        user_id: Uuid,
        new_username: &str,
        password: &str,
    ) -> Result<(), AppError> {
        let db = db::get().await?;
        change_username_with_db(db, user_id, new_username, password).await
    }

    /// Variante explicite de `change_username` sur une connexion fournie.
    pub(crate) async fn change_username_with_db(
        db: &DatabaseConnection,
        user_id: Uuid,
        new_username: &str,
        password: &str,
    ) -> Result<(), AppError> {
        let UserAuthTry::Success(_) = credentials::verify_with_conn(db, user_id, password).await?
        else {
            return Err(AppError::InvalidCredentials {
                message: "Mot de passe incorrect".to_string(),
            });
        };

        let username = check_username_validity_with_conn(db, new_username, user_id).await?;

        let updated = user::ActiveModel {
            id: Set(user_id),
            username: Set(username.clone()),
            ..Default::default()
        }
        .update(db)
        .await;

        if let Err(error) = updated {
            if db::is_unique_constraint_violation(&error, "users_username_unique") {
                return Err(AppError::Conflict {
                    message: "Ce nom d'utilisateur est déjà utilisé".to_string(),
                });
            }
            return Err(db::db_err(error));
        }

        debug!("AUTH : nom d'utilisateur modifié pour l'utilisateur {user_id}");

        audit::log_activity_best_effort_with_conn(
            db,
            user_id,
            "username_changed",
            format!("Nom d'utilisateur changé en « {username} »"),
        )
        .await;

        Ok(())
    }

    /// Valide la syntaxe, assainit le nom d'utilisateur puis vérifie qu'il est libre.
    #[allow(dead_code)]
    pub(crate) async fn check_username_validity(
        username: &str,
        user_id: Uuid,
    ) -> Result<String, AppError> {
        let db = db::get().await?;
        check_username_validity_with_conn(db, username, user_id).await
    }

    pub(crate) async fn check_username_validity_with_conn(
        conn: &impl ConnectionTrait,
        username: &str,
        user_id: Uuid,
    ) -> Result<String, AppError> {
        let sanitized = validate_username(username)?;

        let existing_user = user::Entity::find()
            .select_only()
            .column(user::Column::Id)
            .filter(user::Column::Username.eq(&sanitized))
            .filter(user::Column::Id.ne(user_id))
            .into_tuple::<Uuid>()
            .one(conn)
            .await
            .map_err(db::db_err)?;

        if existing_user.is_some() {
            return Err(AppError::Conflict {
                message: "Ce nom d'utilisateur est déjà utilisé".to_string(),
            });
        }

        Ok(sanitized)
    }
}

pub mod credentials {
    use super::*;

    /// Crée un hash à partir d'un mot de passe.
    ///
    /// Argon2 est volontairement exécuté sur un thread bloquant pour ne pas
    /// ralentir le runtime asynchrone.
    pub async fn create_hash(password: &str) -> Result<String, AppError> {
        let password = password.to_owned();

        let hashed = tokio::task::spawn_blocking(move || {
            // Depuis argon2 0.6 (password-hash 0.6), le sel aléatoire de 16 octets
            // est généré automatiquement via `getrandom` par `hash_password`.
            Argon2::default()
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
        })
        .await
        .map_err(|error| log_internal_error("auth::create_hash", error))?;

        hashed.map_err(AppError::from)
    }

    /// Vérifie si le mot de passe est bien celui de l'utilisateur.
    #[allow(dead_code)]
    pub async fn verify(user_id: Uuid, password: &str) -> Result<UserAuthTry, AppError> {
        let db = db::get().await?;
        verify_with_conn(db, user_id, password).await
    }

    async fn verify_password_hash(password_hash: &str, password: &str) -> Result<bool, AppError> {
        let password_hash = password_hash.to_owned();
        let password = password.to_owned();

        let verified = tokio::task::spawn_blocking(move || {
            let parsed_hash = PasswordHash::new(&password_hash)?;
            Ok::<bool, argon2::password_hash::Error>(
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed_hash)
                    .is_ok(),
            )
        })
        .await
        .map_err(|error| log_internal_error("auth::verify_password_hash", error))?;

        verified.map_err(AppError::from)
    }

    /// Résultat détaillé de la vérification d'un mot de passe contre `user_creds`.
    pub(crate) enum PasswordVerification {
        Success {
            user_id: Uuid,
            password_hash: String,
        },
        PasswordChangeRequired(Uuid),
        WrongPassword,
    }

    /// Message renvoyé lorsqu'un changement de mot de passe est invalidé par
    /// une réinitialisation ou une autre modification concurrente.
    pub(crate) const PASSWORD_CHANGE_CONFLICT: &str =
        "Le mot de passe a été modifié entre-temps. Veuillez réessayer.";

    pub(crate) async fn verify_password_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
        password: &str,
    ) -> Result<PasswordVerification, AppError> {
        if password.chars().count() > PASSWORD_MAX_CHARS {
            return Ok(PasswordVerification::WrongPassword);
        }

        let user_cred_record = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(conn)
            .await
            .map_err(db::db_err)?;

        let Some(user_cred_record) = user_cred_record else {
            return Ok(PasswordVerification::WrongPassword);
        };

        let is_valid = verify_password_hash(&user_cred_record.password_hash, password).await?;

        if is_valid {
            if user_cred_record.must_change_password {
                Ok(PasswordVerification::PasswordChangeRequired(user_id))
            } else {
                Ok(PasswordVerification::Success {
                    user_id,
                    password_hash: user_cred_record.password_hash,
                })
            }
        } else {
            Ok(PasswordVerification::WrongPassword)
        }
    }

    pub(crate) async fn verify_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
        password: &str,
    ) -> Result<UserAuthTry, AppError> {
        Ok(
            match verify_password_with_conn(conn, user_id, password).await? {
                PasswordVerification::Success { user_id, .. } => UserAuthTry::Success(user_id),
                PasswordVerification::PasswordChangeRequired(user_id) => {
                    UserAuthTry::PasswordChangeRequired(user_id)
                }
                PasswordVerification::WrongPassword => UserAuthTry::WrongPassword,
            },
        )
    }

    /// Insère les identifiants d'un compte dans une transaction existante.
    ///
    /// Le mot de passe doit déjà avoir été validé et haché par l'appelant.
    pub(crate) async fn insert_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
        password_hash: &str,
    ) -> Result<(), AppError> {
        user_cred::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            password_hash: Set(password_hash.to_string()),
            must_change_password: Set(false),
        }
        .insert(conn)
        .await
        .map_err(db::db_err)?;
        Ok(())
    }

    /// Crée une session de connexion après revérification atomique de
    /// l'identifiant ayant servi à valider le mot de passe.
    pub async fn create_login_session(
        user_id: Uuid,
        verified_password_hash: &str,
    ) -> Result<Option<SessionToken>, AppError> {
        let db = db::get().await?;
        create_login_session_with_db(db, user_id, verified_password_hash).await
    }

    /// Verrouille `user_creds` `FOR SHARE` puis crée la session dans la même
    /// transaction : un reset concurrent attend puis supprime la session, ou
    /// s'il a déjà eu lieu, le hash/drapeau ne correspondent plus et aucune
    /// session n'est créée.
    pub(crate) async fn create_login_session_with_db(
        db: &DatabaseConnection,
        user_id: Uuid,
        verified_password_hash: &str,
    ) -> Result<Option<SessionToken>, AppError> {
        let transaction = db.begin().await.map_err(db::db_err)?;
        let outcome =
            create_login_session_in_tx(&transaction, user_id, verified_password_hash).await;

        match outcome {
            Ok(Some(session_token)) => {
                transaction.commit().await.map_err(db::db_err)?;
                Ok(Some(session_token))
            }
            Ok(None) => {
                transaction.rollback().await.map_err(db::db_err)?;
                Ok(None)
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    warn!(
                        operation = "auth::create_login_session",
                        cause = %crate::server::error::describe_db_error(&rollback_error),
                        "AUTH : échec du rollback de la création de session"
                    );
                }
                Err(error)
            }
        }
    }

    async fn create_login_session_in_tx(
        transaction: &DatabaseTransaction,
        user_id: Uuid,
        verified_password_hash: &str,
    ) -> Result<Option<SessionToken>, AppError> {
        let Some(cred) = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .lock_shared()
            .one(transaction)
            .await
            .map_err(db::db_err)?
        else {
            return Ok(None);
        };

        if cred.must_change_password || cred.password_hash.as_str() != verified_password_hash {
            return Ok(None);
        }

        let session_token = session::create_with_conn(transaction, user_id).await?;
        Ok(Some(session_token))
    }

    /// Finalise un mot de passe temporaire et crée la session normale.
    ///
    /// La ligne `user_creds` est verrouillée `FOR UPDATE` pendant toute la
    /// rotation pour qu'une seule requête concurrente puisse réussir.
    pub async fn complete_password_change(
        email: &str,
        temporary_password: &str,
        new_password: &str,
    ) -> Result<SessionToken, CompletePasswordChangeError> {
        let db = db::get().await?;
        complete_password_change_with_db(db, email, temporary_password, new_password).await
    }

    pub(crate) async fn complete_password_change_with_db(
        db: &DatabaseConnection,
        email: &str,
        temporary_password: &str,
        new_password: &str,
    ) -> Result<SessionToken, CompletePasswordChangeError> {
        if temporary_password.chars().count() > PASSWORD_MAX_CHARS {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        }

        let email = normalize_email(email);

        // Les lectures et les deux opérations Argon2 restent hors transaction
        // et hors verrou de ligne.
        let Some(user) = user::Entity::find()
            .filter(user::Column::Email.eq(email.as_str()))
            .one(db)
            .await
            .map_err(db::db_err)?
        else {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        };

        let Some(cred) = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user.id))
            .one(db)
            .await
            .map_err(db::db_err)?
        else {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        };

        if !cred.must_change_password {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        }

        let verified_password_hash = cred.password_hash;
        let temporary_password_valid =
            verify_password_hash(&verified_password_hash, temporary_password).await?;
        if !temporary_password_valid {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        }

        if let Err(message) = validate_password(new_password) {
            return Err(CompletePasswordChangeError::InvalidNewPassword(message));
        }

        if temporary_password == new_password {
            return Err(CompletePasswordChangeError::ReuseTemporaryPassword);
        }

        let new_password_hash = create_hash(new_password).await?;

        let transaction = db.begin().await.map_err(db::db_err)?;
        let outcome = complete_password_change_in_tx(
            &transaction,
            &email,
            &verified_password_hash,
            &new_password_hash,
        )
        .await;

        match outcome {
            Ok(session_token) => {
                transaction.commit().await.map_err(db::db_err)?;
                Ok(session_token)
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    warn!(
                        operation = "auth::complete_password_change",
                        cause = %crate::server::error::describe_db_error(&rollback_error),
                        "AUTH : échec du rollback de la rotation de mot de passe"
                    );
                }
                Err(error)
            }
        }
    }

    async fn complete_password_change_in_tx(
        transaction: &DatabaseTransaction,
        email: &str,
        verified_password_hash: &str,
        new_password_hash: &str,
    ) -> Result<SessionToken, CompletePasswordChangeError> {
        // `FOR NO KEY UPDATE` sérialise les changements d'état du compte tout en
        // restant compatible avec le `FOR KEY SHARE` pris par les clés étrangères
        // (`audit_logs`) d'une réinitialisation concurrente, évitant un interblocage.
        let Some(user) = user::Entity::find()
            .filter(user::Column::Email.eq(email))
            .lock(LockType::NoKeyUpdate)
            .one(transaction)
            .await
            .map_err(db::db_err)?
        else {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        };

        let user = match access::prepare_login_user_with_conn(transaction, user).await {
            Ok(user) => user,
            Err(AppError::Forbidden { message }) => {
                return Err(CompletePasswordChangeError::Forbidden(message));
            }
            Err(error) => return Err(error.into()),
        };

        let Some(cred) = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user.id))
            .lock_exclusive()
            .one(transaction)
            .await
            .map_err(db::db_err)?
        else {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        };

        if !cred.must_change_password || cred.password_hash.as_str() != verified_password_hash {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        }

        let updated = user_cred::Entity::update_many()
            .col_expr(
                user_cred::Column::PasswordHash,
                sea_orm::sea_query::Expr::value(new_password_hash.to_string()),
            )
            .col_expr(
                user_cred::Column::MustChangePassword,
                sea_orm::sea_query::Expr::value(false),
            )
            .filter(user_cred::Column::Id.eq(cred.id))
            .filter(user_cred::Column::MustChangePassword.eq(true))
            .filter(user_cred::Column::PasswordHash.eq(verified_password_hash))
            .exec(transaction)
            .await
            .map_err(db::db_err)?;

        if updated.rows_affected != 1 {
            return Err(CompletePasswordChangeError::InvalidTemporaryPassword);
        }

        session_entity::Entity::delete_many()
            .filter(session_entity::Column::UserId.eq(user.id))
            .exec(transaction)
            .await
            .map_err(db::db_err)?;

        let session_token = session::create_with_conn(transaction, user.id).await?;

        audit::log_activity(
            transaction,
            user.id,
            "password_changed",
            "Mot de passe défini après réinitialisation temporaire".to_string(),
        )
        .await?;
        audit::log_activity(
            transaction,
            user.id,
            "login",
            "Connexion réussie".to_string(),
        )
        .await?;

        Ok(session_token)
    }

    /// Change le mot de passe et révoque les autres sessions de l'utilisateur.
    pub async fn change_password(
        user_id: Uuid,
        current_session_id: Uuid,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), AppError> {
        let db = db::get().await?;
        change_password_with_db(db, user_id, current_session_id, old_password, new_password).await
    }

    pub(crate) async fn change_password_with_db(
        db: &DatabaseConnection,
        user_id: Uuid,
        current_session_id: Uuid,
        old_password: &str,
        new_password: &str,
    ) -> Result<(), AppError> {
        let PasswordVerification::Success {
            password_hash: verified_password_hash,
            ..
        } = verify_password_with_conn(db, user_id, old_password).await?
        else {
            return Err(AppError::InvalidCredentials {
                message: "Mot de passe incorrect".to_string(),
            });
        };

        if let Err(message) = validate_password(new_password) {
            return Err(AppError::Validation {
                field: Some("new_password".to_string()),
                message,
            });
        }

        let new_password_hash = create_hash(new_password).await?;

        apply_password_change_with_db(
            db,
            user_id,
            current_session_id,
            &verified_password_hash,
            &new_password_hash,
        )
        .await
    }

    /// Applique le changement de mot de passe dans une transaction : la ligne
    /// `user_creds` est verrouillée `FOR UPDATE` puis le hash vérifié et le
    /// drapeau de changement forcé sont recontrôlés avant toute mise à jour et
    /// révocation des autres sessions.
    pub(crate) async fn apply_password_change_with_db(
        db: &DatabaseConnection,
        user_id: Uuid,
        current_session_id: Uuid,
        verified_password_hash: &str,
        new_password_hash: &str,
    ) -> Result<(), AppError> {
        let transaction = db.begin().await.map_err(db::db_err)?;
        let outcome = apply_password_change_in_tx(
            &transaction,
            user_id,
            current_session_id,
            verified_password_hash,
            new_password_hash,
        )
        .await;

        match outcome {
            Ok(()) => {
                transaction.commit().await.map_err(db::db_err)?;
                Ok(())
            }
            Err(error) => {
                if let Err(rollback_error) = transaction.rollback().await {
                    warn!(
                        operation = "auth::change_password",
                        cause = %crate::server::error::describe_db_error(&rollback_error),
                        "AUTH : échec du rollback du changement de mot de passe"
                    );
                }
                Err(error)
            }
        }
    }

    async fn apply_password_change_in_tx(
        transaction: &DatabaseTransaction,
        user_id: Uuid,
        current_session_id: Uuid,
        verified_password_hash: &str,
        new_password_hash: &str,
    ) -> Result<(), AppError> {
        let Some(cred) = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .lock_exclusive()
            .one(transaction)
            .await
            .map_err(db::db_err)?
        else {
            return Err(log_internal_error(
                "auth::change_password",
                "identifiants absents pour un utilisateur connecté",
            ));
        };

        if cred.must_change_password || cred.password_hash.as_str() != verified_password_hash {
            return Err(AppError::Conflict {
                message: PASSWORD_CHANGE_CONFLICT.to_string(),
            });
        }

        let result = user_cred::Entity::update_many()
            .col_expr(
                user_cred::Column::PasswordHash,
                sea_orm::sea_query::Expr::value(new_password_hash.to_string()),
            )
            .filter(user_cred::Column::Id.eq(cred.id))
            .filter(user_cred::Column::MustChangePassword.eq(false))
            .filter(user_cred::Column::PasswordHash.eq(verified_password_hash))
            .exec(transaction)
            .await
            .map_err(db::db_err)?;

        if result.rows_affected != 1 {
            return Err(AppError::Conflict {
                message: PASSWORD_CHANGE_CONFLICT.to_string(),
            });
        }

        session_entity::Entity::delete_many()
            .filter(session_entity::Column::UserId.eq(user_id))
            .filter(session_entity::Column::Id.ne(current_session_id))
            .exec(transaction)
            .await
            .map_err(db::db_err)?;

        audit::log_activity(
            transaction,
            user_id,
            "password_changed",
            "Mot de passe modifié".to_string(),
        )
        .await?;

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::str::FromStr;

    use dioxus::server::axum::http::{
        header::{COOKIE, HOST, ORIGIN},
        HeaderMap, HeaderValue, Method,
    };
    use sea_orm::PaginatorTrait;
    use sea_orm::{ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set};
    use uuid::Uuid;

    use crate::{
        api::{
            error::AppError,
            types::{UserRole, UserStatus},
        },
        client::route::Route,
        server::{
            access,
            config::{AdminEmailsConfig, DevProxyHost, OriginConfig},
            entities::{activity_log, session as session_entity, user, user_cred},
            helloasso::PayerInfo,
            moderation::reset_password_with_db,
            test_support::TestDatabase,
        },
    };

    use super::{
        account::{self, generate_username},
        credentials,
        middleware::{
            check_origin_host, forbidden_json, is_api_path, is_static_asset, OriginCheckError,
        },
        session, Argon2, CompletePasswordChangeError, PasswordHash, PasswordVerifier, SessionToken,
        UserAuthTry,
    };

    fn cookie_headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_str(value).expect("cookie valide"));
        headers
    }

    fn request_headers(origin: &str, host: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            ORIGIN,
            HeaderValue::from_str(origin).expect("Origin valide"),
        );
        headers.insert(HOST, HeaderValue::from_str(host).expect("Host valide"));
        headers
    }

    async fn setup_database() -> Option<TestDatabase> {
        TestDatabase::create_migrated().await
    }

    async fn seed_user_account(
        database: &TestDatabase,
        username: &str,
        password: &str,
        must_change_password: bool,
    ) -> (Uuid, String) {
        let user_id = Uuid::now_v7();
        let email = format!("test-{}@example.com", user_id.simple());
        user::ActiveModel {
            id: Set(user_id),
            email: Set(email.clone()),
            username: Set(username.to_string()),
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

        let password_hash = credentials::create_hash(password)
            .await
            .expect("hash de test impossible");
        user_cred::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            password_hash: Set(password_hash),
            must_change_password: Set(must_change_password),
        }
        .insert(&database.connection)
        .await
        .expect("insertion identifiants de test impossible");

        (user_id, email)
    }

    async fn seed_user(database: &TestDatabase, username: &str, password: &str) -> Uuid {
        seed_user_account(database, username, password, false)
            .await
            .0
    }

    async fn insert_session(database: &TestDatabase, user_id: Uuid) -> Uuid {
        let session_id = Uuid::now_v7();
        session_entity::ActiveModel {
            id: Set(session_id),
            user_id: Set(user_id),
            expires_at: Set(4_000_000_000),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session de test impossible");
        session_id
    }

    async fn seed_reset_actor(database: &TestDatabase) -> user::Model {
        let (actor_id, _) =
            seed_user_account(database, "reset-actor", "admin-password", false).await;
        user::ActiveModel {
            id: Set(actor_id),
            role: Set(UserRole::Admin),
            ..Default::default()
        }
        .update(&database.connection)
        .await
        .expect("promotion de l'acteur de test impossible");
        user::Entity::find_by_id(actor_id)
            .one(&database.connection)
            .await
            .expect("lecture de l'acteur impossible")
            .expect("acteur introuvable")
    }

    async fn set_user_sanction(
        database: &TestDatabase,
        user_id: Uuid,
        status: UserStatus,
        suspended_until: Option<i64>,
        status_reason: Option<&str>,
    ) {
        user::ActiveModel {
            id: Set(user_id),
            status: Set(status),
            suspended_until: Set(suspended_until),
            status_reason: Set(status_reason.map(str::to_string)),
            ..Default::default()
        }
        .update(&database.connection)
        .await
        .expect("mise à jour de la sanction de test impossible");
    }

    #[test]
    fn parse_session_cookie_returns_token() {
        let token = SessionToken::new_v7();
        let headers = cookie_headers(&format!("session_token={token}"));
        assert_eq!(session::parse_token_from_cookie(&headers), Some(token));
    }

    #[test]
    fn parse_session_cookie_extracts_token_among_other_cookies() {
        let token = SessionToken::new_v7();
        let headers = cookie_headers(&format!(
            "theme=dark;  session_token={token} ; autre=valeur"
        ));
        assert_eq!(session::parse_token_from_cookie(&headers), Some(token));
    }

    #[test]
    fn parse_session_cookie_rejects_missing_or_invalid_cookie() {
        assert_eq!(session::parse_token_from_cookie(&HeaderMap::new()), None);
        assert_eq!(
            session::parse_token_from_cookie(&cookie_headers("theme=dark")),
            None
        );
        assert_eq!(
            session::parse_token_from_cookie(&cookie_headers("session_token=pas-un-uuid")),
            None
        );

        let token = SessionToken::new_v7();
        assert_eq!(
            session::parse_token_from_cookie(&cookie_headers(&format!("Session_Token={token}"))),
            None
        );
    }

    #[test]
    fn parse_session_cookie_skips_malformed_pairs() {
        let token = SessionToken::new_v7();
        let headers = cookie_headers(&format!("malformed; =; session_token={token}"));
        assert_eq!(session::parse_token_from_cookie(&headers), Some(token));
    }

    #[test]
    fn parse_session_cookie_ignores_non_utf8_header() {
        let mut headers = HeaderMap::new();
        headers.insert(
            COOKIE,
            HeaderValue::from_bytes(b"session_token=\xff").expect("valeur d'en-tête opaque"),
        );
        assert_eq!(session::parse_token_from_cookie(&headers), None);
    }

    #[tokio::test]
    async fn argon2_hash_roundtrip() {
        let password = "Mot de passe très sûr !";
        let hash = credentials::create_hash(password)
            .await
            .expect("le hash doit réussir");
        assert!(hash.starts_with("$argon2id$v=19$"));

        let parsed = PasswordHash::new(&hash).expect("le hash doit être au format PHC");
        assert!(Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .is_ok());
        assert!(Argon2::default()
            .verify_password(b"mauvais mot de passe", &parsed)
            .is_err());
    }

    #[test]
    fn argon2_verify_legacy_hash_format() {
        // Hash au format produit par argon2 0.5 (sel `0123456789abcdef`, m=19456, t=2, p=1) :
        // garantit que les mots de passe déjà enregistrés en base restent valides après la 0.6.
        let legacy_hash =
            "$argon2id$v=19$m=19456,t=2,p=1$MDEyMzQ1Njc4OWFiY2RlZg$zVNMeK+3T/Gwgg5l5a5+f++3YOORUqAxBHjP12z6mx0";
        let parsed = PasswordHash::new(legacy_hash).expect("hash PHC valide");
        assert!(Argon2::default()
            .verify_password(b"MotDePasseClub2026!", &parsed)
            .is_ok());
        assert!(Argon2::default()
            .verify_password(b"MotDePasseClub2025!", &parsed)
            .is_err());
    }

    #[test]
    fn complete_password_change_error_maps_to_app_error_variants() {
        assert_eq!(
            AppError::from(CompletePasswordChangeError::InvalidTemporaryPassword),
            AppError::InvalidCredentials {
                message: "Mot de passe temporaire invalide ou expiré.".to_string(),
            }
        );
        assert_eq!(
            AppError::from(CompletePasswordChangeError::ReuseTemporaryPassword),
            AppError::Validation {
                field: Some("new_password".to_string()),
                message: "Le nouveau mot de passe doit être différent du mot de passe temporaire."
                    .to_string(),
            }
        );
        assert_eq!(
            AppError::from(CompletePasswordChangeError::InvalidNewPassword(
                "Mot de passe trop court".to_string()
            )),
            AppError::Validation {
                field: Some("new_password".to_string()),
                message: "Mot de passe trop court".to_string(),
            }
        );
        assert_eq!(
            AppError::from(CompletePasswordChangeError::Forbidden(
                "Compte bloqué".to_string()
            )),
            AppError::Forbidden {
                message: "Compte bloqué".to_string(),
            }
        );
    }

    #[tokio::test]
    async fn verify_with_conn_rejects_passwords_longer_than_max_before_argon2() {
        let Some(database) = setup_database().await else {
            return;
        };

        let boundary_password = "a".repeat(128);
        let oversized_password = "a".repeat(129);

        // Hash direct d'un mot de passe hors limite : sans plafond préalable,
        // Argon2 l'accepterait ; la vérification doit le refuser avant le hachage.
        let oversized_user = seed_user(&database, "oversized-password", &oversized_password).await;
        assert!(matches!(
            credentials::verify_with_conn(
                &database.connection,
                oversized_user,
                &oversized_password
            )
            .await
            .expect("vérification impossible"),
            super::UserAuthTry::WrongPassword
        ));

        let boundary_user = seed_user(&database, "boundary-password", &boundary_password).await;
        assert!(matches!(
            credentials::verify_with_conn(&database.connection, boundary_user, &boundary_password)
                .await
                .expect("vérification impossible"),
            super::UserAuthTry::Success(_)
        ));

        database.cleanup().await;
    }

    #[test]
    fn generated_username_respects_database_length_constraints() {
        assert_eq!(
            generate_username(None, None, "abcd1234"),
            "Anonyme abcd1234"
        );
        assert_eq!(
            generate_username(Some("Jo"), None, "abcd1234"),
            "Anonyme abcd1234"
        );
        assert_eq!(
            generate_username(Some("Élise"), Some("Dupont"), "abcd1234"),
            "Élise Dupont"
        );

        let long = generate_username(Some(&"a".repeat(40)), None, "abcd1234");
        assert!((3..=32).contains(&long.chars().count()));

        let symbols = generate_username(Some("@@@"), None, "abcd1234");
        assert!((3..=32).contains(&symbols.chars().count()));
    }

    #[test]
    fn origin_check_accepts_same_origin_state_changing_requests() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");
        let headers = request_headers("https://leaderboule.example.com", "leaderboule.example.com");

        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert_eq!(check_origin_host(&method, &headers, &config, None), Ok(()));
        }
    }

    #[test]
    fn origin_check_normalizes_default_ports() {
        let config = OriginConfig::parse("https://leaderboule.example.com:443,http://localhost")
            .expect("config valide");

        let https_headers = request_headers(
            "https://leaderboule.example.com",
            "leaderboule.example.com:443",
        );
        assert!(check_origin_host(&Method::POST, &https_headers, &config, None).is_ok());

        let http_headers = request_headers("http://localhost:80", "localhost");
        assert!(check_origin_host(&Method::POST, &http_headers, &config, None).is_ok());
    }

    #[test]
    fn origin_check_rejects_missing_or_mismatched_origin() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");

        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static("leaderboule.example.com"));
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::MissingOrigin)
        );

        let headers = request_headers("https://evil.example.com", "leaderboule.example.com");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::OriginNotAllowed)
        );

        let headers = request_headers("null", "leaderboule.example.com");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::InvalidOrigin)
        );
    }

    #[test]
    fn origin_check_rejects_mismatched_or_invalid_host() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");

        let headers = request_headers("https://leaderboule.example.com", "evil.example.com");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::HostMismatch)
        );

        let headers = request_headers(
            "https://leaderboule.example.com",
            "leaderboule.example.com:8443",
        );
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::HostMismatch)
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            ORIGIN,
            HeaderValue::from_static("https://leaderboule.example.com"),
        );
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::MissingHost)
        );

        let headers = request_headers("https://leaderboule.example.com", "host invalide");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::InvalidHost)
        );
    }

    #[test]
    fn origin_check_accepts_dioxus_dev_proxy_host() {
        let config = OriginConfig::parse("http://localhost:8080").expect("config valide");
        let dev_proxy = DevProxyHost {
            host: "127.0.0.1".to_string(),
            port: 35675,
        };
        let headers = request_headers("http://localhost:8080", "127.0.0.1:35675");

        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, Some(&dev_proxy)),
            Ok(())
        );
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::HostMismatch)
        );
        assert_eq!(
            check_origin_host(
                &Method::POST,
                &request_headers("http://evil.example.com", "127.0.0.1:35675"),
                &config,
                Some(&dev_proxy)
            ),
            Err(OriginCheckError::OriginNotAllowed)
        );

        let wrong_host = request_headers("http://localhost:8080", "127.0.0.1:35676");
        assert_eq!(
            check_origin_host(&Method::POST, &wrong_host, &config, Some(&dev_proxy)),
            Err(OriginCheckError::HostMismatch)
        );
    }

    #[test]
    fn origin_check_leaves_safe_methods_unaffected() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");
        let empty = HeaderMap::new();

        assert!(check_origin_host(&Method::GET, &empty, &config, None).is_ok());
        assert!(check_origin_host(&Method::HEAD, &empty, &config, None).is_ok());
        assert!(check_origin_host(&Method::OPTIONS, &empty, &config, None).is_ok());
    }

    #[test]
    fn origin_check_ignores_forwarded_headers() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");

        let mut headers =
            request_headers("https://leaderboule.example.com", "leaderboule.example.com");
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("evil.example.com"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("http"));
        assert!(check_origin_host(&Method::POST, &headers, &config, None).is_ok());

        let mut headers = request_headers("https://evil.example.com", "leaderboule.example.com");
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("leaderboule.example.com"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::OriginNotAllowed)
        );
    }

    #[test]
    fn origin_check_rejects_multiple_origin_headers() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");
        let mut headers =
            request_headers("https://leaderboule.example.com", "leaderboule.example.com");
        headers.append(ORIGIN, HeaderValue::from_static("https://evil.example.com"));

        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config, None),
            Err(OriginCheckError::InvalidOrigin)
        );
    }

    #[test]
    fn api_path_detection_matches_server_functions_only() {
        assert!(is_api_path("/api"));
        assert!(is_api_path("/api/login123"));
        assert!(!is_api_path("/"));
        assert!(!is_api_path("/assets/main.css"));
        assert!(!is_api_path("/moderation"));
    }

    #[test]
    fn static_asset_detection_keeps_dotted_profile_pages_guarded() {
        assert!(!is_static_asset("/user/jean.dupont"));
        assert!(!is_static_asset("/user/jean.css"));

        let profile = Route::from_str("/user/jean.dupont").expect("route profil valide");
        assert_eq!(
            profile,
            Route::UserPage {
                username: "jean.dupont".to_string()
            }
        );
        assert!(!profile.is_public());

        assert!(is_static_asset("/assets/main.css"));
        assert!(is_static_asset("/wasm/app.wasm"));
        assert!(is_static_asset("/_dioxus/chunk.js"));
        assert!(is_static_asset("/public/style.css"));
        assert!(is_static_asset("/fonts/ubuntu-400.woff2"));
        assert!(is_static_asset("/theme-init.js"));
        assert!(is_static_asset("/manifest.json"));
    }

    #[tokio::test]
    async fn forbidden_json_uses_dioxus_error_payload_shape() {
        use crate::api::error::AppError;
        use dioxus::fullstack::encoding::{Encoding, JsonEncoding};
        use dioxus::fullstack::ErrorPayload;
        use dioxus::server::axum::body::to_bytes;

        for message in [
            "Accès réservé aux administrateurs",
            "Origine ou hôte de la requête non autorisé",
        ] {
            let response = forbidden_json(message);
            assert_eq!(
                response.status(),
                dioxus::server::axum::http::StatusCode::FORBIDDEN
            );
            let body = to_bytes(response.into_body(), usize::MAX)
                .await
                .expect("lecture du corps impossible");
            let payload: ErrorPayload<AppError> =
                JsonEncoding::decode(body).expect("ErrorPayload Dioxus attendu");
            let json = serde_json::to_value(payload).expect("sérialisation ErrorPayload");
            assert_eq!(json["code"].as_u64(), Some(403));
            assert_eq!(json["message"].as_str(), Some(message));
            assert!(json.get("data").is_none());
        }
    }

    #[tokio::test]
    async fn self_service_password_change_revokes_other_sessions_and_keeps_current() {
        let Some(database) = setup_database().await else {
            return;
        };
        let user_id = seed_user(&database, "user-sessions", "ancien-mot-de-passe").await;
        let current_session = insert_session(&database, user_id).await;
        let other_session = insert_session(&database, user_id).await;

        credentials::change_password_with_db(
            &database.connection,
            user_id,
            current_session,
            "ancien-mot-de-passe",
            "nouveau-mot-de-passe",
        )
        .await
        .expect("changement de mot de passe impossible");

        let remaining = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, current_session);
        assert_ne!(remaining[0].id, other_session);

        assert!(matches!(
            credentials::verify_with_conn(&database.connection, user_id, "nouveau-mot-de-passe")
                .await
                .expect("vérification du nouveau mot de passe impossible"),
            super::UserAuthTry::Success(_)
        ));
        assert!(matches!(
            credentials::verify_with_conn(&database.connection, user_id, "ancien-mot-de-passe")
                .await
                .expect("vérification de l'ancien mot de passe impossible"),
            super::UserAuthTry::WrongPassword
        ));

        let logs = activity_log::Entity::find()
            .filter(activity_log::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture du journal d'activité impossible");
        assert_eq!(
            logs.iter()
                .filter(|log| log.kind == "password_changed")
                .count(),
            1
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn username_validation_sanitizes_and_rejects_duplicates_in_db() {
        let Some(database) = setup_database().await else {
            return;
        };
        let _first_user = seed_user(&database, "Jean Dupont", "motdepasse-test").await;
        let second_user = seed_user(&database, "second-user", "motdepasse-test").await;

        let duplicate = super::account::check_username_validity_with_conn(
            &database.connection,
            "  Jean@@Dupont  ",
            second_user,
        )
        .await;
        assert!(matches!(
            duplicate,
            Err(AppError::Conflict { message })
                if message == "Ce nom d'utilisateur est déjà utilisé"
        ));

        let sanitized = super::account::check_username_validity_with_conn(
            &database.connection,
            "  Élise@@Dupont ",
            second_user,
        )
        .await
        .expect("validation impossible");
        assert_eq!(sanitized, "Élise Dupont");

        database.cleanup().await;
    }

    #[tokio::test]
    async fn login_session_creation_uses_verified_credentials_and_rejects_stale_hash() {
        let Some(database) = setup_database().await else {
            return;
        };
        let password = "ancien-mot-de-passe";
        let (user_id, email) = seed_user_account(&database, "login-session", password, false).await;

        let account::LoginCheck::Success {
            user_id: checked_user_id,
            password_hash,
        } = account::check_login_with_conn(&database.connection, &email, password)
            .await
            .expect("vérification de connexion impossible")
        else {
            panic!("connexion valide attendue");
        };
        assert_eq!(checked_user_id, user_id);

        let token = credentials::create_login_session_with_db(
            &database.connection,
            user_id,
            &password_hash,
        )
        .await
        .expect("création de session impossible")
        .expect("session attendue");
        let stored = session_entity::Entity::find_by_id(token.0)
            .one(&database.connection)
            .await
            .expect("lecture de la session impossible");
        assert!(stored.is_some());

        assert!(credentials::create_login_session_with_db(
            &database.connection,
            user_id,
            "hash-d-un-autre-mot-de-passe",
        )
        .await
        .expect("création de session impossible")
        .is_none());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn login_session_creation_rejects_credentials_verified_before_admin_reset() {
        let Some(database) = setup_database().await else {
            return;
        };
        let old_password = "ancien-mot-de-passe";
        let (user_id, email) =
            seed_user_account(&database, "stale-login", old_password, false).await;
        let actor = seed_reset_actor(&database).await;

        let account::LoginCheck::Success {
            user_id: verified_user_id,
            password_hash,
        } = account::check_login_with_conn(&database.connection, &email, old_password)
            .await
            .expect("vérification initiale impossible")
        else {
            panic!("connexion initiale attendue");
        };
        assert_eq!(verified_user_id, user_id);

        let issued = reset_password_with_db(&database.connection, &actor, user_id.to_string())
            .await
            .expect("réinitialisation impossible");

        assert!(credentials::create_login_session_with_db(
            &database.connection,
            user_id,
            &password_hash,
        )
        .await
        .expect("création de session impossible")
        .is_none());

        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                user_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admin_reset_and_login_race_never_leaves_session() {
        let Some(database) = setup_database().await else {
            return;
        };
        let old_password = "ancien-mot-de-passe";
        let (user_id, email) =
            seed_user_account(&database, "reset-login-race", old_password, false).await;
        let actor = seed_reset_actor(&database).await;

        let login = async {
            match account::check_login_with_conn(&database.connection, &email, old_password)
                .await
                .expect("vérification de connexion impossible")
            {
                account::LoginCheck::Success {
                    user_id,
                    password_hash,
                } => credentials::create_login_session_with_db(
                    &database.connection,
                    user_id,
                    &password_hash,
                )
                .await
                .expect("création de session impossible")
                .is_some(),
                _ => false,
            }
        };
        let reset = reset_password_with_db(&database.connection, &actor, user_id.to_string());
        let (session_created, reset_result) = tokio::join!(login, reset);
        let issued = reset_result.expect("réinitialisation impossible");
        let _ = session_created;

        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, old_password)
                .await
                .expect("vérification de l'ancien mot de passe impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                user_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn self_service_password_change_rejects_stale_hash_after_admin_reset() {
        let Some(database) = setup_database().await else {
            return;
        };
        let old_password = "ancien-mot-de-passe";
        let chosen_password = "mot-de-passe-choisi";
        let (user_id, _) = seed_user_account(&database, "stale-change", old_password, false).await;
        let actor = seed_reset_actor(&database).await;
        let current_session = insert_session(&database, user_id).await;
        let other_session = insert_session(&database, user_id).await;
        assert_ne!(current_session, other_session);

        let credentials::PasswordVerification::Success {
            password_hash: verified_hash,
            ..
        } = credentials::verify_password_with_conn(&database.connection, user_id, old_password)
            .await
            .expect("vérification initiale impossible")
        else {
            panic!("mot de passe initial valide attendu");
        };

        let issued = reset_password_with_db(&database.connection, &actor, user_id.to_string())
            .await
            .expect("réinitialisation impossible");

        let new_password_hash = credentials::create_hash(chosen_password)
            .await
            .expect("hachage impossible");
        let result = credentials::apply_password_change_with_db(
            &database.connection,
            user_id,
            current_session,
            &verified_hash,
            &new_password_hash,
        )
        .await;
        assert!(matches!(
            result,
            Err(AppError::Conflict { message })
                if message == credentials::PASSWORD_CHANGE_CONFLICT
        ));

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);
        assert_ne!(credential.password_hash, new_password_hash);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, chosen_password)
                .await
                .expect("vérification du mot de passe choisi impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                user_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );
        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admin_reset_and_self_service_change_race_never_bypasses_forced_rotation() {
        let Some(database) = setup_database().await else {
            return;
        };
        let old_password = "ancien-mot-de-passe";
        let chosen_password = "mot-de-passe-choisi";
        let (user_id, _) =
            seed_user_account(&database, "reset-change-race", old_password, false).await;
        let actor = seed_reset_actor(&database).await;
        let current_session = insert_session(&database, user_id).await;
        let _other_session = insert_session(&database, user_id).await;

        let change = credentials::change_password_with_db(
            &database.connection,
            user_id,
            current_session,
            old_password,
            chosen_password,
        );
        let reset = reset_password_with_db(&database.connection, &actor, user_id.to_string());
        let (change_result, reset_result) = tokio::join!(change, reset);
        let issued = reset_result.expect("réinitialisation impossible");
        if let Err(error) = change_result {
            assert!(
                matches!(error, AppError::InvalidCredentials { .. })
                    || matches!(&error, AppError::Conflict { message } if message == credentials::PASSWORD_CHANGE_CONFLICT)
            );
        }

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, old_password)
                .await
                .expect("vérification de l'ancien mot de passe impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, chosen_password)
                .await
                .expect("vérification du mot de passe choisi impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                user_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );
        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn temporary_password_requires_change_without_session_and_passwordless_is_rejected() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "a".repeat(64);
        let (user_id, email) =
            seed_user_account(&database, "temp-user", &temporary_password, true).await;

        assert_eq!(
            account::check_login_with_conn(&database.connection, &email, &temporary_password)
                .await
                .expect("vérification du mot de passe temporaire impossible"),
            account::LoginCheck::PasswordChangeRequired(user_id)
        );
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, &temporary_password)
                .await
                .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );
        let session_count = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .count(&database.connection)
            .await
            .expect("comptage des sessions impossible");
        assert_eq!(session_count, 0);

        // Un compte sans identifiants (ancienne réinitialisation) ne peut pas
        // revendiquer un mot de passe : la connexion échoue.
        user_cred::Entity::delete_many()
            .filter(user_cred::Column::UserId.eq(user_id))
            .exec(&database.connection)
            .await
            .expect("suppression des identifiants impossible");
        assert_eq!(
            account::check_login_with_conn(
                &database.connection,
                &email,
                "nimporte-quel-mot-de-passe"
            )
            .await
            .expect("vérification du compte sans mot de passe impossible"),
            account::LoginCheck::WrongPassword
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn complete_password_change_rotates_credentials_revokes_sessions_and_logs() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "b".repeat(64);
        let (user_id, email) =
            seed_user_account(&database, "rotation-user", &temporary_password, true).await;
        let first_session = insert_session(&database, user_id).await;
        let second_session = insert_session(&database, user_id).await;

        let token = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &temporary_password,
            "nouveau-mot-de-passe",
        )
        .await
        .expect("le mot de passe temporaire doit être accepté");

        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, token.0);
        assert_ne!(sessions[0].id, first_session);
        assert_ne!(sessions[0].id, second_session);

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(!credential.must_change_password);

        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, &temporary_password)
                .await
                .expect("vérification de l'ancien mot de passe temporaire impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, "nouveau-mot-de-passe")
                .await
                .expect("vérification du nouveau mot de passe impossible"),
            UserAuthTry::Success(user_id)
        );

        let logs = activity_log::Entity::find()
            .filter(activity_log::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture du journal d'activité impossible");
        assert!(logs.iter().any(|log| log.kind == "password_changed"));
        assert!(logs.iter().any(|log| log.kind == "login"));

        let replay = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &temporary_password,
            "encore-un-autre-mot-de-passe",
        )
        .await;
        assert!(matches!(
            replay,
            Err(CompletePasswordChangeError::InvalidTemporaryPassword)
        ));

        database.cleanup().await;
    }

    #[tokio::test]
    async fn complete_password_change_rejects_reuse_and_invalid_new_passwords() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "c".repeat(64);
        let (user_id, email) =
            seed_user_account(&database, "rotation-policy", &temporary_password, true).await;
        let existing_session = insert_session(&database, user_id).await;

        assert!(matches!(
            credentials::complete_password_change_with_db(
                &database.connection,
                &email,
                &temporary_password,
                &temporary_password,
            )
            .await,
            Err(CompletePasswordChangeError::ReuseTemporaryPassword)
        ));

        assert!(matches!(
            credentials::complete_password_change_with_db(
                &database.connection,
                &email,
                &temporary_password,
                "court",
            )
            .await,
            Err(CompletePasswordChangeError::InvalidNewPassword(message))
                if message == "Mot de passe trop court"
        ));

        assert!(matches!(
            credentials::complete_password_change_with_db(
                &database.connection,
                &email,
                &temporary_password,
                &"d".repeat(129),
            )
            .await,
            Err(CompletePasswordChangeError::InvalidNewPassword(message))
                if message == "Mot de passe trop long"
        ));

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, &temporary_password)
                .await
                .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );
        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, existing_session);

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn complete_password_change_is_serialized_by_row_lock() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "e".repeat(64);
        let (user_id, email) =
            seed_user_account(&database, "rotation-concurrent", &temporary_password, true).await;

        let first = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &temporary_password,
            "premier-nouveau-mot-de-passe",
        );
        let second = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &temporary_password,
            "second-nouveau-mot-de-passe",
        );
        let (first, second) = tokio::join!(first, second);
        let outcomes = [first, second];

        assert_eq!(outcomes.iter().filter(|outcome| outcome.is_ok()).count(), 1);
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| matches!(
                    outcome,
                    Err(CompletePasswordChangeError::InvalidTemporaryPassword)
                ))
                .count(),
            1
        );

        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert_eq!(sessions.len(), 1);

        let logs = activity_log::Entity::find()
            .filter(activity_log::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture du journal d'activité impossible");
        assert_eq!(
            logs.iter()
                .filter(|log| log.kind == "password_changed")
                .count(),
            1
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn complete_password_change_rejects_wrong_temporary_password() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "f".repeat(64);
        let (user_id, email) =
            seed_user_account(&database, "rotation-wrong-temp", &temporary_password, true).await;
        let existing_session = insert_session(&database, user_id).await;

        let outcome = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &"0".repeat(64),
            "nouveau-mot-de-passe",
        )
        .await;
        assert!(matches!(
            outcome,
            Err(CompletePasswordChangeError::InvalidTemporaryPassword)
        ));

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, &temporary_password)
                .await
                .expect("vérification du mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, "nouveau-mot-de-passe")
                .await
                .expect("vérification du nouveau mot de passe impossible"),
            UserAuthTry::WrongPassword
        );
        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, existing_session);
        let logs = activity_log::Entity::find()
            .filter(activity_log::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture du journal d'activité impossible");
        assert!(logs.is_empty());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn complete_password_change_forbids_banned_and_suspended_accounts() {
        let Some(database) = setup_database().await else {
            return;
        };
        let cases = [
            ("rotation-banned", UserStatus::Banned, None, "banni", 1u8),
            (
                "rotation-active-suspension",
                UserStatus::Suspended,
                Some(4_000_000_000),
                "suspendu",
                2u8,
            ),
            (
                "rotation-indefinite-suspension",
                UserStatus::Suspended,
                None,
                "suspendu",
                3u8,
            ),
        ];

        for (username, status, suspended_until, expected_fragment, seed) in cases {
            let temporary_password = seed.to_string().repeat(64);
            let (user_id, email) =
                seed_user_account(&database, username, &temporary_password, true).await;
            let existing_session = insert_session(&database, user_id).await;
            set_user_sanction(
                &database,
                user_id,
                status,
                suspended_until,
                Some("motif de test"),
            )
            .await;

            let outcome = credentials::complete_password_change_with_db(
                &database.connection,
                &email,
                &temporary_password,
                "nouveau-mot-de-passe",
            )
            .await;
            match outcome {
                Err(CompletePasswordChangeError::Forbidden(message)) => {
                    assert!(
                        message.contains(expected_fragment),
                        "message de refus inattendu : {message}"
                    );
                }
                other => panic!("refus attendu, obtenu : {other:?}"),
            }

            let credential = user_cred::Entity::find()
                .filter(user_cred::Column::UserId.eq(user_id))
                .one(&database.connection)
                .await
                .expect("lecture des identifiants impossible")
                .expect("identifiants introuvables");
            assert!(credential.must_change_password);
            assert_eq!(
                credentials::verify_with_conn(&database.connection, user_id, &temporary_password)
                    .await
                    .expect("vérification du mot de passe temporaire impossible"),
                UserAuthTry::PasswordChangeRequired(user_id)
            );
            let sessions = session_entity::Entity::find()
                .filter(session_entity::Column::UserId.eq(user_id))
                .all(&database.connection)
                .await
                .expect("lecture des sessions impossible");
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].id, existing_session);
            let logs = activity_log::Entity::find()
                .filter(activity_log::Column::UserId.eq(user_id))
                .all(&database.connection)
                .await
                .expect("lecture du journal d'activité impossible");
            assert!(logs.is_empty());
        }

        database.cleanup().await;
    }

    #[tokio::test]
    async fn complete_password_change_reactivates_expired_suspension() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "4".repeat(64);
        let (user_id, email) = seed_user_account(
            &database,
            "rotation-expired-suspension",
            &temporary_password,
            true,
        )
        .await;
        set_user_sanction(
            &database,
            user_id,
            UserStatus::Suspended,
            Some(1),
            Some("suspension expirée"),
        )
        .await;
        insert_session(&database, user_id).await;

        let token = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &temporary_password,
            "nouveau-mot-de-passe",
        )
        .await
        .expect("la suspension expirée doit être réactivée");

        let user = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur introuvable");
        assert_eq!(user.status, UserStatus::Active);
        assert_eq!(user.suspended_until, None);
        assert_eq!(user.status_reason, None);

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(!credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, "nouveau-mot-de-passe")
                .await
                .expect("vérification du nouveau mot de passe impossible"),
            UserAuthTry::Success(user_id)
        );
        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, token.0);
        let logs = activity_log::Entity::find()
            .filter(activity_log::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture du journal d'activité impossible");
        assert!(logs.iter().any(|log| log.kind == "password_changed"));
        assert!(logs.iter().any(|log| log.kind == "login"));

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn admin_reset_and_completion_race_never_accepts_stale_temporary_password() {
        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "5".repeat(64);
        let chosen_password = "nouveau-mot-de-passe";
        let (user_id, email) = seed_user_account(
            &database,
            "reset-completion-race",
            &temporary_password,
            true,
        )
        .await;
        let actor = seed_reset_actor(&database).await;

        let complete = credentials::complete_password_change_with_db(
            &database.connection,
            &email,
            &temporary_password,
            chosen_password,
        );
        let reset = reset_password_with_db(&database.connection, &actor, user_id.to_string());
        let (complete_result, reset_result) = tokio::join!(complete, reset);
        let issued = reset_result.expect("réinitialisation impossible");

        match complete_result {
            Ok(token) => {
                let stored_session = session_entity::Entity::find_by_id(token.0)
                    .one(&database.connection)
                    .await
                    .expect("lecture de la session impossible");
                assert!(
                    stored_session.is_none(),
                    "la session de la rotation doit être révoquée par le reset"
                );
            }
            Err(error) => {
                assert_eq!(error, CompletePasswordChangeError::InvalidTemporaryPassword);
            }
        }

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture des identifiants impossible")
            .expect("identifiants introuvables");
        assert!(credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, &temporary_password)
                .await
                .expect("vérification de l'ancien mot de passe temporaire impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, chosen_password)
                .await
                .expect("vérification du mot de passe choisi impossible"),
            UserAuthTry::WrongPassword
        );
        assert_eq!(
            credentials::verify_with_conn(
                &database.connection,
                user_id,
                &issued.temporary_password
            )
            .await
            .expect("vérification du nouveau mot de passe temporaire impossible"),
            UserAuthTry::PasswordChangeRequired(user_id)
        );
        let sessions = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture des sessions impossible");
        assert!(sessions.is_empty());

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn completion_lock_is_compatible_with_concurrent_reset_audit_fk() {
        use sea_orm::{DbBackend, Statement, TransactionTrait};

        let Some(database) = setup_database().await else {
            return;
        };
        let temporary_password = "6".repeat(64);
        let (user_id, email) = seed_user_account(
            &database,
            "reset-completion-lock-order",
            &temporary_password,
            true,
        )
        .await;
        let actor = seed_reset_actor(&database).await;
        let replacement_hash = credentials::create_hash("mot-de-passe-reinitialise")
            .await
            .expect("hachage impossible");

        // Reproduit l'ordre d'une réinitialisation concurrente : elle verrouille
        // d'abord `user_creds`, puis insère son audit (clé étrangère vers `users`
        // => `FOR KEY SHARE`).
        let reset_transaction = database
            .connection
            .begin()
            .await
            .expect("transaction de reset impossible");
        reset_transaction
            .execute_raw(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE user_creds SET password_hash = $1, must_change_password = TRUE WHERE user_id = $2",
                [replacement_hash.into(), user_id.into()],
            ))
            .await
            .expect("verrouillage des identifiants impossible");

        let completion_db = database.connection.clone();
        let completion_email = email.clone();
        let completion_temporary_password = temporary_password.clone();
        let completion = tokio::spawn(async move {
            credentials::complete_password_change_with_db(
                &completion_db,
                &completion_email,
                &completion_temporary_password,
                "nouveau-mot-de-passe",
            )
            .await
        });

        let mut waiting_on_credentials = false;
        for _ in 0..600 {
            let row = reset_transaction
                .query_one_raw(Statement::from_string(
                    DbBackend::Postgres,
                    r#"
                    SELECT EXISTS (
                        SELECT 1
                        FROM pg_locks
                        WHERE locktype = 'transactionid'
                          AND NOT granted
                          AND transactionid = pg_current_xact_id()::text::xid
                    ) AS waiting
                    "#,
                ))
                .await
                .expect("lecture des verrous impossible")
                .expect("une ligne attendue");
            waiting_on_credentials = row.try_get::<bool>("", "waiting").expect("booléen attendu");
            if waiting_on_credentials {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert!(
            waiting_on_credentials,
            "la rotation doit attendre le verrou user_creds"
        );

        // Avec `FOR UPDATE` sur `users`, cette insertion bloquerait en attendant
        // `FOR KEY SHARE` et provoquerait un interblocage avec la rotation.
        crate::server::audit::record_audit(
            &reset_transaction,
            &actor,
            "reset_password",
            Some(user_id),
            Some("reset-completion-lock-order".to_string()),
            None,
            "Réinitialisation concurrente".to_string(),
        )
        .await
        .expect("l'audit de réinitialisation ne doit pas être bloqué");
        reset_transaction
            .commit()
            .await
            .expect("validation du reset impossible");

        let outcome = completion.await.expect("tâche de rotation impossible");
        assert!(matches!(
            outcome,
            Err(CompletePasswordChangeError::InvalidTemporaryPassword)
        ));

        database.cleanup().await;
    }

    #[tokio::test]
    async fn new_user_creation_persists_user_role_even_for_env_admin_email() {
        let Some(database) = setup_database().await else {
            return;
        };
        let listed = AdminEmailsConfig::parse("new-env-admin@example.com")
            .expect("liste ADMIN_EMAILS valide");

        let user_id = account::create_user_record_in_db_with_conn(
            &database.connection,
            PayerInfo {
                first_name: Some("Admin".to_string()),
                last_name: Some("Env".to_string()),
                email: Some("NEW-ENV-ADMIN@example.com".to_string()),
            },
        )
        .await
        .expect("création utilisateur impossible");

        let created = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur introuvable");
        assert_eq!(created.role, UserRole::User);
        assert_eq!(created.email, "new-env-admin@example.com");
        assert!(access::is_admin_with_env_admins(&created, Some(&listed)));
        assert!(access::is_env_admin_with(Some(&listed), &created.email));

        database.cleanup().await;
    }

    #[tokio::test]
    async fn login_and_password_rotation_accept_mixed_case_and_padded_email() {
        let Some(database) = setup_database().await else {
            return;
        };
        let conn = &database.connection;

        let normal_password = "motdepasse-normal-123";
        let (normal_id, normal_email) =
            seed_user_account(&database, "d6-login-normal", normal_password, false).await;
        for input in [
            normal_email.clone(),
            normal_email.to_uppercase(),
            format!("  {}\t", normal_email.to_uppercase()),
        ] {
            let result = account::check_login_with_conn(conn, &input, normal_password)
                .await
                .expect("vérification de connexion impossible");
            assert!(
                matches!(result, account::LoginCheck::Success { user_id, .. } if user_id == normal_id),
                "connexion attendue pour une variante de casse/espaces"
            );
        }

        let temp_password = "7".repeat(64);
        let new_password = "nouveau-mdp-definitif-456";
        let (temp_id, temp_email) =
            seed_user_account(&database, "d6-login-temp", &temp_password, true).await;
        let padded_temp_email = format!(" \t{} ", temp_email.to_uppercase());

        let check = account::check_login_with_conn(conn, &padded_temp_email, &temp_password)
            .await
            .expect("vérification temporaire impossible");
        assert!(matches!(
            check,
            account::LoginCheck::PasswordChangeRequired(user_id) if user_id == temp_id
        ));

        // La rotation utilise email en entrée non normalisée hors transaction et dans la tx.
        credentials::complete_password_change_with_db(
            &database.connection,
            &padded_temp_email,
            &temp_password,
            new_password,
        )
        .await
        .expect("rotation réussie attendue");

        let after = account::check_login_with_conn(conn, &temp_email.to_uppercase(), new_password)
            .await
            .expect("connexion après rotation impossible");
        assert!(matches!(
            after,
            account::LoginCheck::Success { user_id, .. } if user_id == temp_id
        ));

        database.cleanup().await;
    }

    #[tokio::test]
    async fn account_creation_inserts_user_and_credentials_atomically() {
        let Some(database) = setup_database().await else {
            return;
        };
        let password = "mot-de-passe-solide";
        let password_hash = credentials::create_hash(password)
            .await
            .expect("hachage impossible");
        let payer = PayerInfo {
            first_name: Some("Trans".to_string()),
            last_name: Some("Action".to_string()),
            email: Some("TRANS-ACTION@Example.com".to_string()),
        };
        let user_id = account::create_account_with_db(&database.connection, payer, &password_hash)
            .await
            .expect("création de compte impossible");
        let created = user::Entity::find_by_id(user_id)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur présent");
        assert_eq!(created.email, "trans-action@example.com");
        assert_eq!(created.role, UserRole::User);

        let credential = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(&database.connection)
            .await
            .expect("lecture identifiants impossible")
            .expect("identifiants présents");
        assert_eq!(credential.password_hash, password_hash);
        assert!(!credential.must_change_password);
        assert_eq!(
            credentials::verify_with_conn(&database.connection, user_id, password)
                .await
                .expect("vérification impossible"),
            UserAuthTry::Success(user_id)
        );

        let failing_payer = PayerInfo {
            first_name: Some("Rollback".to_string()),
            last_name: None,
            email: Some("rollback-account@example.com".to_string()),
        };
        let error = account::create_account_with_db(
            &database.connection,
            failing_payer,
            "pas-un-hash-argon2",
        )
        .await;
        assert!(error.is_err(), "un hash invalide doit échouer");
        let remaining = user::Entity::find()
            .filter(user::Column::Email.eq("rollback-account@example.com"))
            .count(&database.connection)
            .await
            .expect("comptage impossible");
        assert_eq!(
            remaining, 0,
            "l'échec des identifiants doit annuler l'insertion de l'utilisateur"
        );

        database.cleanup().await;
    }

    #[tokio::test]
    async fn expired_session_cleanup_removes_only_expired_sessions() {
        let Some(database) = setup_database().await else {
            return;
        };
        let user_id = seed_user(&database, "cleanup-user", "motdepasse-test").await;
        let expired_id = Uuid::now_v7();
        session_entity::ActiveModel {
            id: Set(expired_id),
            user_id: Set(user_id),
            expires_at: Set(1),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session expirée impossible");
        let valid_id = insert_session(&database, user_id).await;

        let deleted = session::delete_expired_with_conn(&database.connection)
            .await
            .expect("nettoyage des sessions impossible");
        assert_eq!(deleted, 1);

        let remaining = session_entity::Entity::find()
            .filter(session_entity::Column::UserId.eq(user_id))
            .all(&database.connection)
            .await
            .expect("lecture sessions impossible");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, valid_id);
        assert_ne!(remaining[0].id, expired_id);

        database.cleanup().await;
    }

    #[tokio::test]
    async fn self_service_username_change_reports_duplicate_and_sanitizes() {
        let Some(database) = setup_database().await else {
            return;
        };
        let _first = seed_user(&database, "Jean Dupont", "motdepasse-test").await;
        let second = seed_user(&database, "second-user", "motdepasse-test").await;

        let duplicate = account::change_username_with_db(
            &database.connection,
            second,
            "  Jean@@Dupont  ",
            "motdepasse-test",
        )
        .await;
        assert!(matches!(
            duplicate,
            Err(AppError::Conflict { message })
                if message == "Ce nom d'utilisateur est déjà utilisé"
        ));

        account::change_username_with_db(
            &database.connection,
            second,
            "  Élise@@Dupont ",
            "motdepasse-test",
        )
        .await
        .expect("changement de nom impossible");
        let stored = user::Entity::find_by_id(second)
            .one(&database.connection)
            .await
            .expect("lecture utilisateur impossible")
            .expect("utilisateur présent");
        assert_eq!(stored.username, "Élise Dupont");

        let logs = activity_log::Entity::find()
            .filter(activity_log::Column::UserId.eq(second))
            .all(&database.connection)
            .await
            .expect("lecture du journal d'activité impossible");
        assert!(logs.iter().any(|log| log.kind == "username_changed"));

        database.cleanup().await;
    }

    #[tokio::test]
    async fn self_service_changes_reject_wrong_password_duplicate_and_invalid_values() {
        let Some(database) = setup_database().await else {
            return;
        };
        let _existing = seed_user(&database, "Duplicate Name", "motdepasse-test").await;
        let user_id = seed_user(&database, "change-errors", "motdepasse-test").await;
        let session = insert_session(&database, user_id).await;

        let wrong_username = account::change_username_with_db(
            &database.connection,
            user_id,
            "Nouveau Nom",
            "mauvais-mot-de-passe",
        )
        .await;
        assert!(matches!(
            wrong_username,
            Err(AppError::InvalidCredentials { .. })
        ));

        let wrong_password = credentials::change_password_with_db(
            &database.connection,
            user_id,
            session,
            "mauvais-mot-de-passe",
            "nouveau-mot-de-passe",
        )
        .await;
        assert!(matches!(
            wrong_password,
            Err(AppError::InvalidCredentials { .. })
        ));

        let invalid_password = credentials::change_password_with_db(
            &database.connection,
            user_id,
            session,
            "motdepasse-test",
            "court",
        )
        .await;
        assert!(matches!(
            invalid_password,
            Err(AppError::Validation { field: Some(field), message })
                if field == "new_password" && message == "Mot de passe trop court"
        ));

        let invalid_username = account::change_username_with_db(
            &database.connection,
            user_id,
            "ab",
            "motdepasse-test",
        )
        .await;
        assert!(matches!(
            invalid_username,
            Err(AppError::Validation { field: Some(field), .. }) if field == "username"
        ));

        let duplicate_username = account::change_username_with_db(
            &database.connection,
            user_id,
            "Duplicate Name",
            "motdepasse-test",
        )
        .await;
        assert!(matches!(
            duplicate_username,
            Err(AppError::Conflict { message })
                if message == "Ce nom d'utilisateur est déjà utilisé"
        ));

        database.cleanup().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn self_service_username_change_reports_update_time_unique_conflict() {
        use sea_orm::{QuerySelect, TransactionTrait};

        let Some(database) = setup_database().await else {
            return;
        };
        let target = seed_user(&database, "race-rename-target", "motdepasse-test").await;

        // Bloque la mise à jour de la cible après le pré-contrôle de disponibilité,
        // puis insère un concurrent avec le nom demandé.
        let monitor = database
            .connection
            .begin()
            .await
            .expect("transaction témoin");
        user::Entity::find_by_id(target)
            .lock_exclusive()
            .one(&monitor)
            .await
            .expect("verrouillage témoin impossible")
            .expect("utilisateur témoin présent");
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let change_db = database.connection.clone();
        let change_barrier = barrier.clone();
        let change = tokio::spawn(async move {
            change_barrier.wait().await;
            account::change_username_with_db(&change_db, target, "Course Cible", "motdepasse-test")
                .await
        });
        barrier.wait().await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        let _competitor = seed_user(&database, "Course Cible", "motdepasse-test").await;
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

    #[tokio::test]
    async fn session_get_from_db_returns_valid_session_and_user() {
        let Some(database) = setup_database().await else {
            return;
        };
        let user_id = seed_user(&database, "session-valid", "motdepasse-test").await;
        let session_id = insert_session(&database, user_id).await;

        let (session_model, user_model) =
            session::get_from_db_with_conn(&database.connection, &SessionToken(session_id))
                .await
                .expect("session valide attendue");
        assert_eq!(session_model.id, session_id);
        assert_eq!(session_model.user_id, user_id);
        assert_eq!(user_model.id, user_id);
        assert_eq!(user_model.username, "session-valid");

        database.cleanup().await;
    }

    #[tokio::test]
    async fn session_get_from_db_deletes_expired_session() {
        let Some(database) = setup_database().await else {
            return;
        };
        let user_id = seed_user(&database, "session-expired", "motdepasse-test").await;
        let session_id = Uuid::now_v7();
        session_entity::ActiveModel {
            id: Set(session_id),
            user_id: Set(user_id),
            expires_at: Set(1),
        }
        .insert(&database.connection)
        .await
        .expect("insertion session expirée impossible");

        let result =
            session::get_from_db_with_conn(&database.connection, &SessionToken(session_id)).await;
        assert!(result.is_none());
        let stored = session_entity::Entity::find_by_id(session_id)
            .one(&database.connection)
            .await
            .expect("lecture session impossible");
        assert!(stored.is_none());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn session_get_from_db_deletes_sessions_of_blocked_accounts() {
        let Some(database) = setup_database().await else {
            return;
        };
        let cases = [
            ("session-banned", UserStatus::Banned, None),
            (
                "session-suspended",
                UserStatus::Suspended,
                Some(4_000_000_000),
            ),
        ];
        for (username, status, suspended_until) in cases {
            let user_id = seed_user(&database, username, "motdepasse-test").await;
            let session_id = insert_session(&database, user_id).await;
            set_user_sanction(
                &database,
                user_id,
                status,
                suspended_until,
                Some("motif de test"),
            )
            .await;

            let result =
                session::get_from_db_with_conn(&database.connection, &SessionToken(session_id))
                    .await;
            assert!(result.is_none(), "la session {username} doit être refusée");
            let stored = session_entity::Entity::find_by_id(session_id)
                .one(&database.connection)
                .await
                .expect("lecture session impossible");
            assert!(
                stored.is_none(),
                "la session {username} doit être supprimée"
            );
        }

        database.cleanup().await;
    }

    #[tokio::test]
    async fn session_get_from_db_deletes_session_when_password_change_required() {
        let Some(database) = setup_database().await else {
            return;
        };
        let (user_id, _) =
            seed_user_account(&database, "session-must-change", "motdepasse-test", true).await;
        let session_id = insert_session(&database, user_id).await;

        let result =
            session::get_from_db_with_conn(&database.connection, &SessionToken(session_id)).await;
        assert!(result.is_none());
        let stored = session_entity::Entity::find_by_id(session_id)
            .one(&database.connection)
            .await
            .expect("lecture session impossible");
        assert!(stored.is_none());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn session_get_from_db_deletes_session_without_credentials() {
        let Some(database) = setup_database().await else {
            return;
        };
        let user_id = seed_user(&database, "session-no-creds", "motdepasse-test").await;
        user_cred::Entity::delete_many()
            .filter(user_cred::Column::UserId.eq(user_id))
            .exec(&database.connection)
            .await
            .expect("suppression des identifiants impossible");
        let session_id = insert_session(&database, user_id).await;

        let result =
            session::get_from_db_with_conn(&database.connection, &SessionToken(session_id)).await;
        assert!(result.is_none());
        let stored = session_entity::Entity::find_by_id(session_id)
            .one(&database.connection)
            .await
            .expect("lecture session impossible");
        assert!(stored.is_none());

        database.cleanup().await;
    }

    #[tokio::test]
    async fn session_get_from_db_transient_error_keeps_session() {
        let Some(database) = setup_database().await else {
            return;
        };
        let user_id = seed_user(&database, "session-transient", "motdepasse-test").await;
        let session_id = insert_session(&database, user_id).await;

        // Connexion secondaire fermée : toute requête échoue comme une panne
        // transitoire de la base.
        let mut options = sea_orm::ConnectOptions::new(database.database_url().to_string());
        options.set_schema_search_path(database.schema_name());
        let failing = sea_orm::Database::connect(options)
            .await
            .expect("connexion secondaire de test impossible");
        let _ = failing.close_by_ref().await;

        let result = session::get_from_db_with_conn(&failing, &SessionToken(session_id)).await;
        assert!(result.is_none());
        let stored = session_entity::Entity::find_by_id(session_id)
            .one(&database.connection)
            .await
            .expect("lecture session impossible");
        assert!(
            stored.is_some(),
            "une erreur transitoire ne doit pas supprimer la session"
        );

        database.cleanup().await;
    }
}
