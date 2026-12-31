use crate::{
    api::types::{UserRole, UserStatus},
    client::route::Route,
    server::{
        access, audit, db, elo,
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
            http::{header::SET_COOKIE, HeaderValue},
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
use sea_orm::{ActiveModelTrait, ColumnTrait, EntityTrait, QueryFilter, QuerySelect, Set};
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

    /// Supprime la session courante de la base de données.
    pub async fn delete() -> Result<(), ServerFnError> {
        let session_record = get_from_extension()
            .ok_or_else(|| ServerFnError::new("Unable to get SessionRecord from FullstackCtx"))?;

        session_entity::Entity::delete_by_id(session_record.id)
            .exec(db::get().await?)
            .await
            .map_err(db::db_err)?;

        Ok(())
    }

    /// Récupère la session depuis la base de données.
    pub async fn get_from_db(session_token: &SessionToken) -> Option<session_entity::Model> {
        let db = match db::get().await {
            Ok(db) => db,
            Err(error) => {
                warn!("AUTH : base de données indisponible pour vérifier la session : {error}");
                return None;
            }
        };

        let session_match = session_entity::Entity::find_by_id(session_token.0)
            .one(db)
            .await
            .ok()
            .flatten()?;

        if session_match.expires_at > utils::current_time_secs() as i64 {
            // Une session ne doit pas survivre à un bannissement ou à une
            // suspension. Une suspension expirée est réactivée au passage.
            let active_user = match db::get_user(session_match.user_id).await {
                Ok(Some(user)) => match access::ensure_env_admin_role(user).await {
                    Ok(user) => access::refresh_sanction_state(user).await.ok().flatten(),
                    Err(_) => None,
                },
                _ => None,
            };

            if active_user.is_some() {
                debug!("AUTH : found valid session_record");
                Some(session_match)
            } else {
                debug!("AUTH : session belongs to a blocked account, removing it");
                let _ = session_entity::Entity::delete_by_id(session_match.id)
                    .exec(db)
                    .await;
                None
            }
        } else {
            debug!("AUTH : session_record is expired");
            let _ = session_entity::Entity::delete_by_id(session_match.id)
                .exec(db)
                .await;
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

        debug!("AUTH : created session record : {:?}", session_token);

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

        debug!(
            "AUTH : put session_token inside cookie : {:?}",
            session_token
        );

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

    /// Axum Middleware : remplit la session si le cookie est valide.
    ///
    /// - Les assets statiques sont servis sans vérification.
    /// - Si le cookie correspond à une session valide, la session est ajoutée
    ///   aux extensions de la requête.
    /// - Une navigation vers une page privée non authentifiée redirige vers le
    ///   login. Les appels d'API passent et décideront eux-mêmes quoi faire.
    pub async fn server_auth_guard(mut req: Request, next: Next) -> Response {
        let path = req.uri().path().to_string();
        debug!("GUARD : request to path : {}", path);

        if is_static_asset(&path) {
            debug!("GUARD : static asset, forwarding request");
            return next.run(req).await;
        }

        debug!("GUARD : checking for auth");
        let session_record =
            if let Some(session_token) = session::parse_token_from_cookie(req.headers()) {
                debug!(
                    "GUARD : session_token found in cookie : {:?}",
                    &session_token
                );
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
        Response::builder()
            .status(axum::http::StatusCode::FORBIDDEN)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(
                r#"{"error":"Accès réservé aux administrateurs"}"#,
            ))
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

    /// Vérifie si l'utilisateur existe et si le mot de passe est le bon.
    pub async fn exists(email: &str, password: &str) -> Result<UserAuthTry, ServerFnError> {
        debug!("AUTH : searching inside db for user with email `{}`", email);

        let Some(user_record) = db::get_user_by_email(email).await? else {
            debug!("AUTH : user not found in db");
            return Ok(UserAuthTry::NonexistentAccount);
        };

        debug!("AUTH : user found in db");
        credentials::verify(user_record.id, password).await
    }

    /// Appelle Helloasso pour vérifier si l'utilisateur est un adhérent.
    /// Si oui, crée le `UserRecord` et son mot de passe.
    pub async fn try_create(
        email: &str,
        password: &str,
    ) -> Result<Result<Uuid, String>, ServerFnError> {
        debug!("AUTH : asking Helloasso if `{}` is an adherent", email);
        let helloasso_payer = helloasso::get_adherent(email).await?;

        match helloasso_payer {
            None => {
                debug!("AUTH : Helloasso has no adherent with this email, connexion refused");
                Ok(Err(
                    "Cet email n'est pas enregistré chez Helloasso".to_string()
                ))
            }
            Some(payer) => {
                debug!("AUTH : Helloasso has user with email `{}`", email);
                if let Err(e) = credentials::verify_password_validity(password) {
                    return Ok(Err(e));
                }

                let user_id = create_user_record_in_db(payer).await?;
                credentials::create(user_id, password)
                    .await?
                    .map_err(ServerFnError::new)?;

                Ok(Ok(user_id))
            }
        }
    }

    /// Crée le `UserRecord` grâce aux données de Helloasso.
    async fn create_user_record_in_db(payer: helloasso::PayerInfo) -> Result<Uuid, ServerFnError> {
        let email = payer
            .email
            .ok_or_else(|| ServerFnError::new("Empty E-Mail field in helloasso answer"))?;
        let username = {
            match (payer.first_name, payer.last_name) {
                (None, None) => {
                    let mut name_id = Uuid::new_v4().to_string();
                    name_id.truncate(8);
                    format!("Anonyme {name_id}")
                }
                (Some(first), None) => first,
                (None, Some(last)) => format!("Humain {last}"),
                (Some(first), Some(last)) => format!("{first} {last}"),
            }
        };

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

        let username_trimmed = new_username.trim();

        if let Err(e) = check_username_validity(username_trimmed, user_id).await? {
            return Ok(Err(e));
        }

        user::ActiveModel {
            id: Set(user_id),
            username: Set(username_trimmed.to_owned()),
            ..Default::default()
        }
        .update(db::get().await?)
        .await
        .map_err(|error| {
            if error.to_string().contains("users_username_unique") {
                ServerFnError::new("Ce nom d'utilisateur est déjà utilisé")
            } else {
                db::db_err(error)
            }
        })?;

        debug!(
            "AUTH : user `{:?}` changed username to `{}`",
            user_id, username_trimmed
        );

        audit::log_activity_best_effort(
            user_id,
            "username_changed",
            format!("Nom d'utilisateur changé en « {username_trimmed} »"),
        )
        .await;

        Ok(Ok(()))
    }

    /// Vérifie si le nom d'utilisateur est conforme.
    pub(crate) async fn check_username_validity(
        username: &str,
        user_id: Uuid,
    ) -> Result<Result<(), String>, ServerFnError> {
        let length = username.chars().count();

        if length < 3 {
            return Ok(Err("Nom d'utilisateur trop court".to_string()));
        }

        if length > 32 {
            return Ok(Err("Nom d'utilisateur trop long".to_string()));
        }

        let existing_user = user::Entity::find()
            .select_only()
            .column(user::Column::Id)
            .filter(user::Column::Username.eq(username))
            .filter(user::Column::Id.ne(user_id))
            .into_tuple::<Uuid>()
            .one(db::get().await?)
            .await
            .map_err(db::db_err)?;

        if existing_user.is_some() {
            return Ok(Err("Ce nom d'utilisateur est déjà utilisé".to_string()));
        }

        Ok(Ok(()))
    }
}

pub mod credentials {
    use super::*;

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
        let user_cred_record = user_cred::Entity::find()
            .filter(user_cred::Column::UserId.eq(user_id))
            .one(db::get().await?)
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
        if password.chars().count() < 8 {
            return Err("Mot de passe trop court".to_string());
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

    /// Change le mot de passe.
    pub async fn change_password(
        user_id: Uuid,
        old_password: &str,
        new_password: &str,
    ) -> Result<Result<(), String>, ServerFnError> {
        let UserAuthTry::Success(_) = verify(user_id, old_password).await? else {
            return Ok(Err("Mot de passe incorrect".to_string()));
        };

        if let Err(e) = verify_password_validity(new_password) {
            return Ok(Err(e));
        }

        let new_password_hash = create_hash(new_password).await?;

        let result = user_cred::Entity::update_many()
            .col_expr(
                user_cred::Column::PasswordHash,
                sea_orm::sea_query::Expr::value(new_password_hash),
            )
            .filter(user_cred::Column::UserId.eq(user_id))
            .exec(db::get().await?)
            .await
            .map_err(db::db_err)?;

        if result.rows_affected == 0 {
            return Err(ServerFnError::new(
                "Cet utilisateur n'a aucun mot de passe enregistré. Absolument anormal",
            ));
        }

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
    use dioxus::server::axum::http::{header::COOKIE, HeaderMap, HeaderValue};

    use super::{credentials, session, Argon2, PasswordHash, PasswordVerifier, SessionToken};

    fn cookie_headers(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(COOKIE, HeaderValue::from_str(value).expect("cookie valide"));
        headers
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
}
