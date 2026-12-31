use crate::{
    api::{
        moderation::sanitize_username,
        types::{UserRole, UserStatus},
    },
    client::route::Route,
    server::{
        access, audit, config, db, elo,
        entities::{session as session_entity, user, user_cred},
        helloasso, utils,
    },
};
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier};
use dioxus::{
    fullstack::{response::IntoResponse, FullstackContext, Redirect},
    prelude::*,
    server::{
        axum::{
            self,
            extract::Request,
            http::{
                header::{HOST, ORIGIN, SET_COOKIE},
                HeaderValue,
            },
            middleware::Next,
            response::Response,
        },
        ServerFnError,
    },
};
use reqwest::{
    header::{HeaderMap, ACCEPT},
    Method,
};
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, QueryFilter,
    QuerySelect, Set, TransactionTrait,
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
pub enum UserAuthTry {
    Success(Uuid),
    NonexistentCredentials(Uuid),
    WrongPassword,
    NonexistentAccount,
}

/// Gère la session de l'utilisateur.
///
/// - L'utilisateur se connecte et un `session_token` est créé.
/// - Le token est enregistré en base, associé à l'utilisateur.
/// - Le token est stocké dans un cookie.
/// - À chaque requête le middleware vérifie le cookie et retrouve la session.
pub mod session {
    use super::*;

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
    pub async fn delete() -> Result<(), ServerFnError> {
        let Some(session_record) = get_from_extension() else {
            return Ok(());
        };

        session_entity::Entity::delete_by_id(session_record.id)
            .exec(db::get().await?)
            .await
            .map_err(db::db_err)?;

        Ok(())
    }

    /// Récupère la session depuis la base de données.
    ///
    /// Une erreur base transitoire est traitée comme une absence de session
    /// sans supprimer la session : seule une session expirée ou rattachée à un
    /// compte bloqué/introuvable est retirée.
    pub async fn get_from_db(session_token: &SessionToken) -> Option<session_entity::Model> {
        let db = match db::get().await {
            Ok(db) => db,
            Err(_) => {
                warn!("AUTH : base de données indisponible pour vérifier la session");
                return None;
            }
        };

        let session_match = match session_entity::Entity::find_by_id(session_token.0)
            .one(db)
            .await
        {
            Ok(Some(session)) => session,
            Ok(None) => return None,
            Err(_) => {
                warn!("AUTH : erreur de lecture de la session en base");
                return None;
            }
        };

        if session_match.expires_at <= utils::current_time_secs() as i64 {
            debug!("AUTH : session expirée");
            if session_entity::Entity::delete_by_id(session_match.id)
                .exec(db)
                .await
                .is_err()
            {
                warn!("AUTH : impossible de supprimer une session expirée");
            }
            return None;
        }

        // Une session ne doit pas survivre à un bannissement ou à une
        // suspension. Une suspension expirée est réactivée au passage.
        let user = match db::get_user(session_match.user_id).await {
            Ok(Some(user)) => user,
            Ok(None) => {
                debug!("AUTH : session rattachée à un compte introuvable, suppression");
                if session_entity::Entity::delete_by_id(session_match.id)
                    .exec(db)
                    .await
                    .is_err()
                {
                    warn!("AUTH : impossible de supprimer une session orpheline");
                }
                return None;
            }
            Err(_) => {
                warn!("AUTH : erreur de lecture du compte lié à la session");
                return None;
            }
        };

        let user = match access::ensure_env_admin_role(user).await {
            Ok(user) => user,
            Err(_) => {
                warn!("AUTH : erreur lors de la vérification du rôle administrateur");
                return None;
            }
        };

        let active_user = match access::refresh_sanction_state(user).await {
            Ok(user) => user,
            Err(_) => {
                warn!("AUTH : erreur lors de la vérification de l'état du compte");
                return None;
            }
        };

        if active_user.is_some() {
            debug!("AUTH : session valide");
            Some(session_match)
        } else {
            debug!("AUTH : session rattachée à un compte bloqué, suppression");
            if session_entity::Entity::delete_by_id(session_match.id)
                .exec(db)
                .await
                .is_err()
            {
                warn!("AUTH : impossible de supprimer une session bloquée");
            }
            None
        }
    }

    /// Récupère le `SessionRecord` depuis l'extension axum,
    /// qui a été populée par le middleware.
    pub fn get_from_extension() -> Option<session_entity::Model> {
        let ctx = FullstackContext::current()?;
        ctx.extension::<session_entity::Model>()
    }

    /// Génère une session et la range dans la base de données.
    pub async fn create(user_id: Uuid) -> Result<SessionToken, ServerFnError> {
        let session_token = SessionToken::new_v7();
        let expires_at = (utils::current_time_secs() + utils::THIRTY_DAYS_IN_SECS) as i64;

        session_entity::ActiveModel {
            id: Set(session_token.0),
            user_id: Set(user_id),
            expires_at: Set(expires_at),
        }
        .insert(db::get().await?)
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
    pub fn create_in_response(session_token: SessionToken) -> Result<(), ServerFnError> {
        let cookie_str = format!(
            "session_token={}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age={}",
            session_token.0,
            utils::THIRTY_DAYS_IN_SECS
        );

        let ctx = FullstackContext::current()
            .ok_or_else(|| ServerFnError::new("Unable to get FullstackContext"))?;
        let header_val =
            HeaderValue::from_str(&cookie_str).map_err(|e| ServerFnError::new(e.to_string()))?;
        ctx.add_response_header(SET_COOKIE, header_val);

        debug!("AUTH : cookie de session ajouté à la réponse");

        Ok(())
    }

    /// Péremption un cookie en générant un nouveau vide.
    pub fn clear_from_response() -> Result<(), ServerFnError> {
        let clear_cookie = "session_token=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0";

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
    /// la même autorité hôte:port (ports 80/443 normalisés). Les en-têtes
    /// `X-Forwarded-*` ne sont jamais consultés.
    pub(crate) fn check_origin_host(
        method: &Method,
        headers: &HeaderMap,
        origin_config: &config::OriginConfig,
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
        if host != origin.host || effective_port != origin.port {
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
                error!("GUARD : configuration des origines indisponible");
                return origin_forbidden_response();
            };
            if let Err(rejection) = check_origin_host(req.method(), req.headers(), origin_config) {
                debug!("GUARD : requête API refusée (Origin/Host invalide : {rejection:?})");
                return origin_forbidden_response();
            }
        }

        if is_static_asset(&path) {
            debug!("GUARD : static asset, forwarding request");
            return next.run(req).await;
        }

        debug!("GUARD : checking for auth");
        let session_record =
            if let Some(session_token) = session::parse_token_from_cookie(req.headers()) {
                debug!("GUARD : cookie de session trouvé");
                session::get_from_db(&session_token).await
            } else {
                None
            };

        if let Some(session_record) = &session_record {
            debug!("GUARD : session_record found in db, inserting axum extension");
            req.extensions_mut().insert(session_record.clone());
        }

        // Deuxième barrière, au niveau HTTP, pour toutes les server functions
        // de modération. Les fonctions elles-mêmes revérifient le rôle et
        // renvoient aussi un 403, mais ce garde couvre les appels directs.
        if path.starts_with("/api/moderation") {
            let allowed = match &session_record {
                Some(record) => access::is_admin_user_id(record.user_id)
                    .await
                    .unwrap_or(false),
                None => false,
            };
            if !allowed {
                debug!("GUARD : moderation API call refused for non-admin");
                return forbidden_response();
            }
        }

        let is_nav = is_page_navigation(req.headers(), req.method());
        let route = Route::from_str(&path).unwrap_or(Route::PageNotFound { segments: vec![] });

        if is_nav && !route.is_public() {
            let Some(record) = &session_record else {
                return Redirect::to(&Route::Login.to_string()).into_response();
            };

            if route.is_admin_only() {
                let allowed = access::is_admin_user_id(record.user_id)
                    .await
                    .unwrap_or(false);
                if !allowed {
                    debug!("GUARD : moderation page refused for non-admin");
                    return Redirect::to(&Route::Leaderboard.to_string()).into_response();
                }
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
    fn is_static_asset(path: &str) -> bool {
        if path.starts_with("/public")
            || path.starts_with("/_dioxus")
            || path.starts_with("/assets")
            || path.starts_with("/wasm")
        {
            return true;
        }

        // Tout chemin terminé par une extension de fichier est un asset.
        path.rsplit('/')
            .next()
            .is_some_and(|filename| filename.contains('.'))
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

    /// Vérifie si l'utilisateur existe et si le mot de passe est le bon.
    pub async fn exists(email: &str, password: &str) -> Result<UserAuthTry, ServerFnError> {
        debug!("AUTH : recherche de l'utilisateur en base");

        let Some(user_record) = db::get_user_by_email(email).await? else {
            debug!("AUTH : utilisateur introuvable en base");
            return Ok(UserAuthTry::NonexistentAccount);
        };

        debug!("AUTH : utilisateur trouvé en base");
        credentials::verify(user_record.id, password).await
    }

    /// Appelle Helloasso pour vérifier si l'utilisateur est un adhérent.
    /// Si oui, crée le `UserRecord` et son mot de passe.
    pub async fn try_create(
        email: &str,
        password: &str,
    ) -> Result<Result<Uuid, String>, ServerFnError> {
        debug!("AUTH : vérification de l'adhésion auprès de Helloasso");
        let helloasso_payer = helloasso::get_adherent(email).await?;

        match helloasso_payer {
            None => {
                debug!("AUTH : aucun adhérent Helloasso correspondant, connexion refusée");
                Ok(Err(
                    "Cet email n'est pas enregistré chez Helloasso".to_string()
                ))
            }
            Some(payer) => {
                debug!("AUTH : adhérent Helloasso trouvé");
                if let Err(e) = credentials::verify_password_validity(password) {
                    return Ok(Err(e));
                }

                let user_id = create_user_record_in_db(payer).await?;
                if let Err(error) = credentials::create(user_id, password).await? {
                    return Ok(Err(error));
                }

                Ok(Ok(user_id))
            }
        }
    }

    /// Crée le `UserRecord` grâce aux données de Helloasso.
    async fn create_user_record_in_db(payer: helloasso::PayerInfo) -> Result<Uuid, ServerFnError> {
        let email = payer
            .email
            .ok_or_else(|| ServerFnError::new("Empty E-Mail field in helloasso answer"))?;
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
        let role = if access::is_env_admin(&email) {
            UserRole::Admin
        } else {
            UserRole::User
        };
        user::ActiveModel {
            id: Set(user_id),
            email: Set(email),
            username: Set(username),
            member_since: Set(utils::current_time_secs() as i64),
            elo: Set(elo::DEFAULT_ELO as i64),
            best_elo: Set(elo::DEFAULT_ELO as i64),
            games_played: Set(0),
            games_won: Set(0),
            role: Set(role),
            status: Set(UserStatus::Active),
            suspended_until: Set(None),
            status_reason: Set(None),
            moderated_at: Set(None),
            moderated_by: Set(None),
        }
        .insert(db::get().await?)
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
    ) -> Result<Result<(), String>, ServerFnError> {
        let UserAuthTry::Success(_) = credentials::verify(user_id, password).await? else {
            return Ok(Err("Mot de passe incorrect".to_string()));
        };

        let username = match check_username_validity(new_username, user_id).await? {
            Ok(username) => username,
            Err(error) => return Ok(Err(error)),
        };

        let updated = user::ActiveModel {
            id: Set(user_id),
            username: Set(username.clone()),
            ..Default::default()
        }
        .update(db::get().await?)
        .await;

        if let Err(error) = updated {
            if error.to_string().contains("users_username_unique") {
                return Ok(Err("Ce nom d'utilisateur est déjà utilisé".to_string()));
            }
            return Err(db::db_err(error));
        }

        debug!("AUTH : nom d'utilisateur modifié pour l'utilisateur {user_id}");

        audit::log_activity_best_effort(
            user_id,
            "username_changed",
            format!("Nom d'utilisateur changé en « {username} »"),
        )
        .await;

        Ok(Ok(()))
    }

    /// Valide la syntaxe, assainit le nom d'utilisateur puis vérifie qu'il est libre.
    pub(crate) async fn check_username_validity(
        username: &str,
        user_id: Uuid,
    ) -> Result<Result<String, String>, ServerFnError> {
        let db = db::get().await?;
        check_username_validity_with_conn(db, username, user_id).await
    }

    pub(crate) async fn check_username_validity_with_conn(
        conn: &impl ConnectionTrait,
        username: &str,
        user_id: Uuid,
    ) -> Result<Result<String, String>, ServerFnError> {
        let sanitized = match validate_and_sanitize_username(username) {
            Ok(username) => username,
            Err(error) => return Ok(Err(error)),
        };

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
            return Ok(Err("Ce nom d'utilisateur est déjà utilisé".to_string()));
        }

        Ok(Ok(sanitized))
    }

    /// Valide et assainit un nom d'utilisateur sans accès à la base.
    pub(super) fn validate_and_sanitize_username(raw: &str) -> Result<String, String> {
        if raw.chars().any(char::is_control) {
            return Err("Le nom d'utilisateur contient des caractères de contrôle".to_string());
        }

        let raw_length = raw.trim().chars().count();
        if raw_length < 3 {
            return Err("Nom d'utilisateur trop court".to_string());
        }
        if raw_length > 32 {
            return Err("Nom d'utilisateur trop long".to_string());
        }

        let sanitized = sanitize_username(raw);
        let length = sanitized.chars().count();
        if length < 3 {
            return Err("Nom d'utilisateur trop court".to_string());
        }
        if length > 32 {
            return Err("Nom d'utilisateur trop long".to_string());
        }

        Ok(sanitized)
    }
}

pub mod credentials {
    use super::*;

    const MAX_PASSWORD_CHARS: usize = 128;

    /// Crée un hash à partir d'un mot de passe.
    ///
    /// Argon2 est volontairement exécuté sur un thread bloquant pour ne pas
    /// ralentir le runtime asynchrone.
    pub async fn create_hash(password: &str) -> Result<String, ServerFnError> {
        let password = password.to_owned();

        tokio::task::spawn_blocking(move || {
            // Depuis argon2 0.6 (password-hash 0.6), le sel aléatoire de 16 octets
            // est généré automatiquement via `getrandom` par `hash_password`.
            Argon2::default()
                .hash_password(password.as_bytes())
                .map(|hash| hash.to_string())
                .map_err(|e| e.to_string())
        })
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .map_err(ServerFnError::new)
    }

    /// Vérifie si le mot de passe est bien celui de l'utilisateur.
    pub async fn verify(user_id: Uuid, password: &str) -> Result<UserAuthTry, ServerFnError> {
        let db = db::get().await?;
        verify_with_conn(db, user_id, password).await
    }

    pub(crate) async fn verify_with_conn(
        conn: &impl ConnectionTrait,
        user_id: Uuid,
        password: &str,
    ) -> Result<UserAuthTry, ServerFnError> {
        if password.chars().count() > MAX_PASSWORD_CHARS {
            return Ok(UserAuthTry::WrongPassword);
        }

        let user_cred_record = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(conn)
            .await
            .map_err(db::db_err)?;

        let Some(user_cred_record) = user_cred_record else {
            return Ok(UserAuthTry::NonexistentCredentials(user_id));
        };

        let password_hash = user_cred_record.password_hash;
        let password = password.to_owned();

        let is_valid = tokio::task::spawn_blocking(move || {
            let parsed_hash = PasswordHash::new(&password_hash).map_err(|e| e.to_string())?;
            Ok::<bool, String>(
                Argon2::default()
                    .verify_password(password.as_bytes(), &parsed_hash)
                    .is_ok(),
            )
        })
        .await
        .map_err(|e| ServerFnError::new(e.to_string()))?
        .map_err(|e| ServerFnError::new(format!("Hash de mot de passe invalide : {e}")))?;

        if is_valid {
            Ok(UserAuthTry::Success(user_id))
        } else {
            Ok(UserAuthTry::WrongPassword)
        }
    }

    /// Vérifie la conformité d'un mot de passe.
    pub fn verify_password_validity(password: &str) -> Result<(), String> {
        let length = password.chars().count();
        if length < 8 {
            return Err("Mot de passe trop court".to_string());
        }
        if length > MAX_PASSWORD_CHARS {
            return Err("Mot de passe trop long".to_string());
        }
        Ok(())
    }

    /// Crée un mot de passe et le range dans la base de données.
    pub async fn create(
        user_id: Uuid,
        password: &str,
    ) -> Result<Result<(), String>, ServerFnError> {
        if let Err(e) = verify_password_validity(password) {
            return Ok(Err(e));
        }

        let password_hash = create_hash(password).await?;

        user_cred::ActiveModel {
            id: Set(Uuid::now_v7()),
            user_id: Set(user_id),
            password_hash: Set(password_hash),
        }
        .insert(db::get().await?)
        .await
        .map_err(db::db_err)?;

        Ok(Ok(()))
    }

    /// Change le mot de passe et révoque les autres sessions de l'utilisateur.
    pub async fn change_password(
        user_id: Uuid,
        current_session_id: Uuid,
        old_password: &str,
        new_password: &str,
    ) -> Result<Result<(), String>, ServerFnError> {
        let db = db::get().await?;
        change_password_with_db(db, user_id, current_session_id, old_password, new_password).await
    }

    pub(crate) async fn change_password_with_db(
        db: &DatabaseConnection,
        user_id: Uuid,
        current_session_id: Uuid,
        old_password: &str,
        new_password: &str,
    ) -> Result<Result<(), String>, ServerFnError> {
        let UserAuthTry::Success(_) = verify_with_conn(db, user_id, old_password).await? else {
            return Ok(Err("Mot de passe incorrect".to_string()));
        };

        if let Err(e) = verify_password_validity(new_password) {
            return Ok(Err(e));
        }

        let new_password_hash = create_hash(new_password).await?;

        let transaction = db.begin().await.map_err(db::db_err)?;

        let result = user_cred::Entity::update_many()
            .col_expr(
                user_cred::Column::PasswordHash,
                sea_orm::sea_query::Expr::value(new_password_hash),
            )
            .filter(user_cred::Column::UserId.eq(user_id))
            .exec(&transaction)
            .await
            .map_err(db::db_err)?;

        if result.rows_affected == 0 {
            return Err(ServerFnError::new(
                "Cet utilisateur n'a aucun mot de passe enregistré. Absolument anormal",
            ));
        }

        session_entity::Entity::delete_many()
            .filter(session_entity::Column::UserId.eq(user_id))
            .filter(session_entity::Column::Id.ne(current_session_id))
            .exec(&transaction)
            .await
            .map_err(db::db_err)?;

        transaction.commit().await.map_err(db::db_err)?;

        audit::log_activity_best_effort(
            user_id,
            "password_changed",
            "Mot de passe modifié".to_string(),
        )
        .await;

        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use dioxus::server::axum::http::{
        header::{COOKIE, HOST, ORIGIN},
        HeaderMap, HeaderValue, Method,
    };
    use sea_orm::{ActiveModelTrait, ColumnTrait, ConnectionTrait, EntityTrait, QueryFilter, Set};
    use uuid::Uuid;

    use crate::{
        api::types::{UserRole, UserStatus},
        server::{
            config::OriginConfig,
            entities::{session as session_entity, user, user_cred},
            test_support::TestDatabase,
        },
    };

    use super::{
        account::{generate_username, validate_and_sanitize_username},
        credentials,
        middleware::{check_origin_host, forbidden_json, is_api_path, OriginCheckError},
        session, Argon2, PasswordHash, PasswordVerifier, SessionToken,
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
        let database = TestDatabase::create().await?;
        database
            .connection
            .execute_unprepared(include_str!("../init.sql"))
            .await
            .expect("création du schéma de test impossible");
        Some(database)
    }

    async fn seed_user(database: &TestDatabase, username: &str, password: &str) -> Uuid {
        let user_id = Uuid::now_v7();
        user::ActiveModel {
            id: Set(user_id),
            email: Set(format!("test-{}@example.com", user_id.simple())),
            username: Set(username.to_string()),
            member_since: Set(0),
            elo: Set(400),
            best_elo: Set(400),
            games_played: Set(0),
            games_won: Set(0),
            role: Set(UserRole::User),
            status: Set(UserStatus::Active),
            suspended_until: Set(None),
            status_reason: Set(None),
            moderated_at: Set(None),
            moderated_by: Set(None),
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
        }
        .insert(&database.connection)
        .await
        .expect("insertion identifiants de test impossible");

        user_id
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
    fn password_validity_enforces_min_and_max_length() {
        assert!(credentials::verify_password_validity("1234567").is_err());
        assert!(credentials::verify_password_validity("12345678").is_ok());
        assert!(credentials::verify_password_validity(&"a".repeat(128)).is_ok());
        assert!(credentials::verify_password_validity(&"a".repeat(129)).is_err());
        assert!(credentials::verify_password_validity(&"é".repeat(128)).is_ok());
        assert!(credentials::verify_password_validity(&"é".repeat(129)).is_err());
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
    fn username_validation_sanitizes_and_rejects_invalid_input() {
        assert_eq!(
            validate_and_sanitize_username("  Jean@@Dupont  "),
            Ok("Jean Dupont".to_string())
        );
        assert_eq!(
            validate_and_sanitize_username("Élise-O'Neil_dit."),
            Ok("Élise-O'Neil_dit.".to_string())
        );
        assert!(validate_and_sanitize_username("ab").is_err());
        assert!(validate_and_sanitize_username(&"a".repeat(33)).is_err());
        assert!(validate_and_sanitize_username("Jean\nDupont").is_err());
        assert!(validate_and_sanitize_username("@@@").is_err());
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
            assert_eq!(check_origin_host(&method, &headers, &config), Ok(()));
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
        assert!(check_origin_host(&Method::POST, &https_headers, &config).is_ok());

        let http_headers = request_headers("http://localhost:80", "localhost");
        assert!(check_origin_host(&Method::POST, &http_headers, &config).is_ok());
    }

    #[test]
    fn origin_check_rejects_missing_or_mismatched_origin() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");

        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static("leaderboule.example.com"));
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::MissingOrigin)
        );

        let headers = request_headers("https://evil.example.com", "leaderboule.example.com");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::OriginNotAllowed)
        );

        let headers = request_headers("null", "leaderboule.example.com");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::InvalidOrigin)
        );
    }

    #[test]
    fn origin_check_rejects_mismatched_or_invalid_host() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");

        let headers = request_headers("https://leaderboule.example.com", "evil.example.com");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::HostMismatch)
        );

        let headers = request_headers(
            "https://leaderboule.example.com",
            "leaderboule.example.com:8443",
        );
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::HostMismatch)
        );

        let mut headers = HeaderMap::new();
        headers.insert(
            ORIGIN,
            HeaderValue::from_static("https://leaderboule.example.com"),
        );
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::MissingHost)
        );

        let headers = request_headers("https://leaderboule.example.com", "host invalide");
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
            Err(OriginCheckError::InvalidHost)
        );
    }

    #[test]
    fn origin_check_leaves_safe_methods_unaffected() {
        let config = OriginConfig::parse("https://leaderboule.example.com").expect("config valide");
        let empty = HeaderMap::new();

        assert!(check_origin_host(&Method::GET, &empty, &config).is_ok());
        assert!(check_origin_host(&Method::HEAD, &empty, &config).is_ok());
        assert!(check_origin_host(&Method::OPTIONS, &empty, &config).is_ok());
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
        assert!(check_origin_host(&Method::POST, &headers, &config).is_ok());

        let mut headers = request_headers("https://evil.example.com", "leaderboule.example.com");
        headers.insert(
            "x-forwarded-host",
            HeaderValue::from_static("leaderboule.example.com"),
        );
        headers.insert("x-forwarded-proto", HeaderValue::from_static("https"));
        assert_eq!(
            check_origin_host(&Method::POST, &headers, &config),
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
            check_origin_host(&Method::POST, &headers, &config),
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

        let result = credentials::change_password_with_db(
            &database.connection,
            user_id,
            current_session,
            "ancien-mot-de-passe",
            "nouveau-mot-de-passe",
        )
        .await
        .expect("changement de mot de passe impossible");
        assert!(result.is_ok());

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
        .await
        .expect("validation impossible");
        assert_eq!(
            duplicate,
            Err("Ce nom d'utilisateur est déjà utilisé".to_string())
        );

        let sanitized = super::account::check_username_validity_with_conn(
            &database.connection,
            "  Élise@@Dupont ",
            second_user,
        )
        .await
        .expect("validation impossible");
        assert_eq!(sanitized, Ok("Élise Dupont".to_string()));

        database.cleanup().await;
    }
}
