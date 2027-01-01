// COMMENT ÇA FONCTIONNE
//     Pour faire un call à l'API Helloasso, il faut un `access_token`
//     Pour avoir un `access_token` il faut un Client ID et un Client Secret, qui peuvent être récupérés sur le site d'Helloasso
//     La requête avec le user_id et user_secret retourne un `access_token` EEEETT un `refresh_token`
//     Pourquoi ? Parce que l'`access_token` n'est valable que pour 30 minutes, après il faut en redemander un
//     MAIS tu peux pas en redemander un simplement avec ton user_id et ton user_secret (enfin si mais c'est pas recommander)
//     Il faut faire un requête pour un NOUVEAU `access_token` avec le `refresh_token` qui lui est valable 30 jours
//     Sauf que quand tu fais un requête pour un nouveau `access_token` ça te donne AUSSI un nouveau `refresh_token`
//     Donc ils sont rafraichis en même temps en fait
// VOILÀ

use dioxus::{
    fullstack::encoding::{Encoding, JsonEncoding},
    logger::tracing,
    prelude::*,
    server::axum::body::Bytes,
};
use serde::{de::DeserializeOwned, Deserialize};
use std::{
    fmt,
    sync::{Arc, OnceLock},
    time::Duration,
};
use tokio::{
    sync::{Mutex, RwLock},
    time::Instant,
};

use crate::{
    api::validation::normalize_email,
    server::config::{self, HelloassoConfig},
};

const HELLOASSO_OAUTH_TOKEN_URL: &str = "https://api.helloasso.com/oauth2/token";
const HELLOASSO_API_URL: &str = "https://api.helloasso.com/v5";
const MAX_HELLOASSO_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_TOKEN_LIFETIME_SECS: u64 = 24 * 60 * 60;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

static HELLOASSO_CLIENT: OnceLock<Result<HelloassoClient, HelloassoError>> = OnceLock::new();

/// Erreur Helloasso sans détail sensible (ni URL, ni e-mail, ni secret).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HelloassoError {
    NotConfigured,
    ClientBuild,
    Request(&'static str),
    HttpStatus(u16),
    ResponseTooLarge,
    InvalidResponse,
}

impl fmt::Display for HelloassoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HelloassoError::NotConfigured => write!(f, "configuration Helloasso absente"),
            HelloassoError::ClientBuild => write!(f, "client HTTP indisponible"),
            HelloassoError::Request(reason) => write!(f, "requête impossible ({reason})"),
            HelloassoError::HttpStatus(status) => write!(f, "statut HTTP {status}"),
            HelloassoError::ResponseTooLarge => write!(f, "réponse trop volumineuse"),
            HelloassoError::InvalidResponse => write!(f, "réponse invalide"),
        }
    }
}

fn service_unavailable() -> ServerFnError {
    ServerFnError::ServerError {
        message: "Le service Helloasso est temporairement indisponible. Réessayez plus tard."
            .to_string(),
        code: 503,
        details: None,
    }
}

fn request_error_label(error: &reqwest::Error) -> &'static str {
    if error.is_timeout() {
        "délai dépassé"
    } else if error.is_connect() {
        "connexion impossible"
    } else if error.is_decode() {
        "décodage impossible"
    } else {
        "erreur réseau"
    }
}

async fn parse_json_response<T: DeserializeOwned>(
    response: reqwest::Response,
) -> Result<T, HelloassoError> {
    let status = response.status();
    let mut response = response
        .error_for_status()
        .map_err(|_| HelloassoError::HttpStatus(status.as_u16()))?;
    if let Some(length) = response.content_length() {
        if length > MAX_HELLOASSO_RESPONSE_BYTES {
            return Err(HelloassoError::ResponseTooLarge);
        }
    }

    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|error| HelloassoError::Request(request_error_label(&error)))?
    {
        if body.len() as u64 + chunk.len() as u64 > MAX_HELLOASSO_RESPONSE_BYTES {
            return Err(HelloassoError::ResponseTooLarge);
        }
        body.extend_from_slice(&chunk);
    }

    JsonEncoding::decode::<T>(Bytes::from(body)).ok_or(HelloassoError::InvalidResponse)
}

/// Retourne le client Helloasso configuré au démarrage.
pub fn get() -> Result<&'static HelloassoClient, ServerFnError> {
    let config = config::helloasso().ok_or_else(|| {
        warn!(
            operation = "helloasso::get",
            cause = %HelloassoError::NotConfigured,
            "Helloasso indisponible"
        );
        service_unavailable()
    })?;
    match HELLOASSO_CLIENT
        .get_or_init(|| HelloassoClient::new(config).map_err(|_| HelloassoError::ClientBuild))
    {
        Ok(client) => Ok(client),
        Err(error) => Err({
            warn!(
                operation = "helloasso::get",
                cause = %error,
                "Helloasso indisponible"
            );
            service_unavailable()
        }),
    }
}

/// Communication avec l'API Helloasso
/// Réponse à une demande de nouveaux Token
#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: String,
    expires_in: u64,
}

/// Les tokens Helloasso
#[derive(Clone)]
struct HelloassoTokens {
    access_token: String,
    refresh_token: String,
    expires_at: Instant,
}

/// Singleton correspondant à une connexion avec Helloasso
#[derive(Clone)]
pub struct HelloassoClient {
    client: reqwest::Client,
    client_id: String,
    client_secret: String,
    asso_slug: String,
    asso_form_slug: String,
    token_url: String,
    api_base_url: String,
    tokens: Arc<RwLock<Option<HelloassoTokens>>>,
    refresh_lock: Arc<Mutex<()>>,
}

/// Retourne les information d'un utilisateur si il est présent dans la base de donnée
pub async fn get_adherent(email: &str) -> Result<Option<PayerInfo>, ServerFnError> {
    // TODO for faster login time, implement a helloasso hook to listen to new memberships
    // store them in a new database table a create a new account for them at every adhesion
    get()?.get_adherent(email).await
}

impl HelloassoClient {
    async fn get_adherent(&self, email: &str) -> Result<Option<PayerInfo>, ServerFnError> {
        let email = normalize_email(email);
        let access_token = self.get_access_token().await.map_err(|error| {
            tracing::warn!(
                operation = "helloasso::get_adherent",
                cause = %error,
                "Helloasso : impossible d'obtenir un jeton d'accès"
            );
            service_unavailable()
        })?;

        debug!("HA : requesting payers list from Helloasso");

        let response = self
            .client
            .get(self.get_api_url())
            .bearer_auth(&access_token)
            .query(&[
                ("userSearchKey", email.as_str()),
                ("withDetails", "false"),
                ("itemStates", "Processed"),
            ])
            .send()
            .await
            .map_err(|error| {
                let error = HelloassoError::Request(request_error_label(&error));
                tracing::warn!(
                    operation = "helloasso::get_adherent",
                    cause = %error,
                    "Helloasso : échec de la requête de la liste des adhérents"
                );
                service_unavailable()
            })?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            self.invalidate_access_token(&access_token).await;
            tracing::warn!(
                operation = "helloasso::get_adherent",
                cause = "statut HTTP 401",
                "Helloasso : jeton d'accès refusé par l'API"
            );
            return Err(service_unavailable());
        }
        let response: HelloassoResponse = parse_json_response(response).await.map_err(|error| {
            tracing::warn!(
                operation = "helloasso::get_adherent",
                cause = %error,
                "Helloasso : réponse de la liste des adhérents invalide"
            );
            service_unavailable()
        })?;

        Ok(response.aggregate_payers(&email))
    }

    fn new(config: &HelloassoConfig) -> Result<Self, reqwest::Error> {
        let client = reqwest::Client::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(REQUEST_TIMEOUT)
            .build()?;

        Ok(Self {
            client,
            client_id: config.client_id.clone(),
            client_secret: config.client_secret.clone(),
            asso_slug: config.asso_slug.clone(),
            asso_form_slug: config.form_slug.clone(),
            token_url: HELLOASSO_OAUTH_TOKEN_URL.to_string(),
            api_base_url: HELLOASSO_API_URL.to_string(),
            tokens: Arc::new(RwLock::new(None)),
            refresh_lock: Arc::new(Mutex::new(())),
        })
    }

    fn get_api_url(&self) -> String {
        format!(
            "{}/organizations/{}/forms/Membership/{}/items",
            self.api_base_url, self.asso_slug, self.asso_form_slug
        )
    }

    async fn invalidate_access_token(&self, rejected_access_token: &str) {
        let mut tokens = self.tokens.write().await;
        if tokens
            .as_ref()
            .is_some_and(|tokens| tokens.access_token == rejected_access_token)
        {
            *tokens = None;
        }
    }

    /// Retourne le token d'accès à l'API.
    ///
    /// Le rafraîchissement est sérialisé par `refresh_lock` : le
    /// `refresh_token` tourne à chaque rafraîchissement et deux requêtes
    /// concurrentes ne doivent jamais l'utiliser en parallèle.
    async fn get_access_token(&self) -> Result<String, HelloassoError> {
        debug!("HA : trying to read access_token");

        {
            let tokens = self.tokens.read().await;
            if let Some(tokens) = tokens.as_ref() {
                if tokens.expires_at > Instant::now() + Duration::from_secs(60) {
                    debug!("HA : found access_token, returning");
                    return Ok(tokens.access_token.clone());
                }
            }
        }

        let _refresh_guard = self.refresh_lock.lock().await;

        // Un autre appel a pu rafraîchir pendant l'attente du verrou.
        let refresh_token = {
            let tokens = self.tokens.read().await;
            match tokens.as_ref() {
                Some(tokens) if tokens.expires_at > Instant::now() + Duration::from_secs(60) => {
                    debug!("HA : access_token déjà rafraîchi par une autre requête");
                    return Ok(tokens.access_token.clone());
                }
                Some(tokens) => {
                    debug!("HA : access_token expired, requesting token refresh");
                    Some(tokens.refresh_token.clone())
                }
                None => {
                    debug!("HA : no access_token, requesting full access_token and refresh_token");
                    None
                }
            }
        };

        let response = match refresh_token {
            Some(refresh_token) => match self.request_token_refresh(&refresh_token).await {
                Ok(response) => response,
                Err(error) => {
                    tracing::warn!(
                        operation = "helloasso::get_access_token",
                        cause = %error,
                        "Helloasso : échec du rafraîchissement des jetons, nouvelle demande d'un jeton"
                    );
                    *self.tokens.write().await = None;
                    self.request_access_token().await?
                }
            },
            None => self.request_access_token().await?,
        };
        let access_token = response.access_token.clone();
        let expires_at =
            Instant::now() + Duration::from_secs(response.expires_in.min(MAX_TOKEN_LIFETIME_SECS));

        let mut tokens = self.tokens.write().await;
        *tokens = Some(HelloassoTokens {
            access_token: response.access_token,
            refresh_token: response.refresh_token,
            expires_at,
        });

        Ok(access_token)
    }

    /// Fais une requête pour rafraîchir les tokens
    async fn request_token_refresh(
        &self,
        refresh_token: &str,
    ) -> Result<TokenResponse, HelloassoError> {
        let response = self
            .client
            .post(&self.token_url)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh_token),
            ])
            .send()
            .await
            .map_err(|error| HelloassoError::Request(request_error_label(&error)))?;

        let response: TokenResponse = parse_json_response(response).await?;
        debug!("HA : successfully refreshed tokens");
        Ok(response)
    }

    /// Fais une requête pour le token d'accès
    async fn request_access_token(&self) -> Result<TokenResponse, HelloassoError> {
        let response = self
            .client
            .post(&self.token_url)
            .form(&[
                ("grant_type", "client_credentials"),
                ("client_id", &self.client_id),
                ("client_secret", &self.client_secret),
            ])
            .send()
            .await
            .map_err(|error| HelloassoError::Request(request_error_label(&error)))?;

        let response: TokenResponse = parse_json_response(response).await?;
        debug!("HA : successfully acquired access and refresh tokens");
        Ok(response)
    }
}

/// reqwest .json() deserialization
#[derive(Deserialize, Debug)]
struct HelloassoResponse {
    data: Vec<HelloassoResponseDataItem>,
}

/// reqwest .json() deserialization
#[derive(Deserialize, Debug)]
struct HelloassoResponseDataItem {
    payer: PayerInfo,
}

/// reqwest .json() deserialization
#[derive(Deserialize, Debug, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct PayerInfo {
    pub first_name: Option<String>,
    pub last_name: Option<String>,
    pub email: Option<String>,
}

impl HelloassoResponse {
    /// Consomme la réponse et la transforme en information sur le payeur
    ///
    /// Compare les emails après normalisation (trim + minuscules, D6) et place
    /// l'email canonique dans le `PayerInfo` retourné.
    fn aggregate_payers(self, email: &str) -> Option<PayerInfo> {
        let requested_email = normalize_email(email);
        let mut agg = PayerInfo::default();

        for HelloassoResponseDataItem { payer } in self.data {
            let Some(payer_email) = payer.email.as_deref() else {
                continue;
            };
            let canonical_email = normalize_email(payer_email);
            if canonical_email.is_empty() || canonical_email != requested_email {
                continue;
            }
            agg.email = Some(canonical_email);
            agg.first_name = agg.first_name.or(payer.first_name);
            agg.last_name = agg.last_name.or(payer.last_name);
        }

        if agg.email.is_some() {
            Some(agg)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as StdMutex;

    use dioxus::server::ServerFnError;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };

    use super::*;

    fn test_config() -> HelloassoConfig {
        HelloassoConfig {
            client_id: "id".to_string(),
            client_secret: "secret".to_string(),
            asso_slug: "petanqu-insa-club".to_string(),
            form_slug: "form".to_string(),
        }
    }

    async fn read_http_request(stream: &mut tokio::net::TcpStream) -> String {
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        let header_end = loop {
            let read = stream
                .read(&mut chunk)
                .await
                .expect("lecture HTTP mock impossible");
            if read == 0 {
                return String::new();
            }
            buffer.extend_from_slice(&chunk[..read]);
            if let Some(index) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
                break index + 4;
            }
        };
        let headers = String::from_utf8_lossy(&buffer[..header_end]);
        let content_length = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                if name.eq_ignore_ascii_case("content-length") {
                    value.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while buffer.len() < header_end + content_length {
            let read = stream
                .read(&mut chunk)
                .await
                .expect("lecture HTTP mock impossible");
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
        }
        String::from_utf8_lossy(&buffer).to_string()
    }

    async fn start_mock_server(
        respond: impl Fn(&str) -> (u16, &'static str) + Send + 'static,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("serveur mock impossible");
        let port = listener
            .local_addr()
            .expect("adresse du serveur mock introuvable")
            .port();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    return;
                };
                let request = read_http_request(&mut stream).await;
                let (status, body) = respond(&request);
                let reason = match status {
                    200 => "OK",
                    401 => "Unauthorized",
                    503 => "Service Unavailable",
                    _ => "Error",
                };
                let response = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(response.as_bytes()).await;
                let _ = stream.shutdown().await;
            }
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    #[test]
    fn missing_config_returns_user_safe_503() {
        let error = match super::get() {
            Ok(_) => panic!("la configuration Helloasso ne doit pas être disponible"),
            Err(error) => error,
        };
        match error {
            ServerFnError::ServerError {
                message,
                code,
                details,
            } => {
                assert_eq!(code, 503);
                assert!(details.is_none());
                assert!(message.contains("Helloasso"));
            }
            other => panic!("erreur inattendue : {other:?}"),
        }
    }

    #[tokio::test]
    async fn refresh_failure_clears_stale_token_and_falls_back_to_client_credentials() {
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let (base_url, _server) = start_mock_server(move |request| {
            recorded
                .lock()
                .expect("journal des requêtes mock")
                .push(request.to_string());
            if request.contains("grant_type=refresh_token") {
                (401, r#"{"error":"invalid_grant"}"#)
            } else if request.contains("grant_type=client_credentials") {
                (
                    200,
                    r#"{"access_token":"fresh-access","refresh_token":"fresh-refresh","expires_in":3600}"#,
                )
            } else {
                (404, r#"{"error":"not_found"}"#)
            }
        })
        .await;
        let mut client = HelloassoClient::new(&test_config()).expect("client de test");
        client.token_url = format!("{base_url}/oauth2/token");
        *client.tokens.write().await = Some(HelloassoTokens {
            access_token: "stale-access".to_string(),
            refresh_token: "dead-refresh".to_string(),
            expires_at: Instant::now() - Duration::from_secs(1),
        });

        let token = client
            .get_access_token()
            .await
            .expect("jeton de repli attendu");
        assert_eq!(token, "fresh-access");
        let tokens = client.tokens.read().await;
        let tokens = tokens.as_ref().expect("jetons remplacés");
        assert_eq!(tokens.access_token, "fresh-access");
        assert_eq!(tokens.refresh_token, "fresh-refresh");

        let requests = requests.lock().expect("journal des requêtes mock");
        assert!(requests
            .iter()
            .any(|request| request.contains("grant_type=refresh_token")));
        assert!(requests
            .iter()
            .any(|request| request.contains("grant_type=client_credentials")));
    }

    #[tokio::test]
    async fn refresh_failure_with_failed_fallback_clears_stale_tokens() {
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let (base_url, _server) = start_mock_server(move |request| {
            recorded
                .lock()
                .expect("journal des requêtes mock")
                .push(request.to_string());
            (401, r#"{"error":"invalid_grant"}"#)
        })
        .await;
        let mut client = HelloassoClient::new(&test_config()).expect("client de test");
        client.token_url = format!("{base_url}/oauth2/token");
        *client.tokens.write().await = Some(HelloassoTokens {
            access_token: "stale-access".to_string(),
            refresh_token: "dead-refresh".to_string(),
            expires_at: Instant::now() - Duration::from_secs(1),
        });

        assert!(client.get_access_token().await.is_err());
        assert!(client.tokens.read().await.is_none());
        let requests = requests.lock().expect("journal des requêtes mock");
        assert!(requests
            .iter()
            .any(|request| request.contains("grant_type=refresh_token")));
        assert!(requests
            .iter()
            .any(|request| request.contains("grant_type=client_credentials")));
    }

    #[tokio::test]
    async fn adherent_401_invalidates_cached_access_token() {
        let (base_url, _server) =
            start_mock_server(|_request| (401, r#"{"error":"invalid_token"}"#)).await;
        let mut client = HelloassoClient::new(&test_config()).expect("client de test");
        client.token_url = format!("{base_url}/oauth2/token");
        client.api_base_url = format!("{base_url}/v5");
        *client.tokens.write().await = Some(HelloassoTokens {
            access_token: "rejected-access".to_string(),
            refresh_token: "refresh".to_string(),
            expires_at: Instant::now() + Duration::from_secs(3600),
        });

        let result = client.get_adherent("inconnu@example.com").await;
        assert!(result.is_err());
        assert!(client.tokens.read().await.is_none());
    }

    #[test]
    fn aggregate_payers_compares_case_insensitively_and_returns_canonical_email() {
        let response: HelloassoResponse = serde_json::from_str(
            r#"{
                "data": [
                    { "payer": { "firstName": "Autre", "lastName": "Personne", "email": " other@example.com " } },
                    { "payer": { "firstName": "Jean", "lastName": null, "email": " Jean.Dupont@Example.COM " } },
                    { "payer": { "firstName": "Ignoré", "lastName": "Martin", "email": "jean.dupont@example.com" } }
                ]
            }"#,
        )
        .expect("JSON Helloasso valide");

        let payer = response
            .aggregate_payers("  JEAN.dupont@EXAMPLE.com\t")
            .expect("payeur trouvé malgré la casse et les espaces");
        assert_eq!(payer.email.as_deref(), Some("jean.dupont@example.com"));
        assert_eq!(payer.first_name.as_deref(), Some("Jean"));
        assert_eq!(payer.last_name.as_deref(), Some("Martin"));
    }

    #[test]
    fn aggregate_payers_ignores_email_less_and_empty_entries() {
        let response: HelloassoResponse = serde_json::from_str(
            r#"{
                "data": [
                    { "payer": { "firstName": "Intrus", "lastName": "SansEmail", "email": null } },
                    { "payer": { "firstName": "Vide", "lastName": "Vide", "email": "   " } },
                    { "payer": { "firstName": null, "lastName": "Dupont", "email": " Cible@Example.COM " } }
                ]
            }"#,
        )
        .expect("JSON Helloasso valide");

        let payer = response
            .aggregate_payers("cible@example.com")
            .expect("payeur correspondant trouvé");
        assert_eq!(payer.email.as_deref(), Some("cible@example.com"));
        assert_eq!(payer.first_name, None);
        assert_eq!(payer.last_name.as_deref(), Some("Dupont"));
    }

    #[test]
    fn aggregate_payers_returns_none_without_matching_email() {
        let response: HelloassoResponse = serde_json::from_str(
            r#"{
                "data": [
                    { "payer": { "firstName": "Sans", "lastName": "Email", "email": null } },
                    { "payer": { "firstName": "Autre", "lastName": "Email", "email": "autre@example.com" } }
                ]
            }"#,
        )
        .expect("JSON Helloasso valide");

        assert!(response.aggregate_payers("personne@example.com").is_none());
        let empty: HelloassoResponse = HelloassoResponse { data: Vec::new() };
        assert!(empty.aggregate_payers("personne@example.com").is_none());
    }

    #[tokio::test]
    async fn get_adherent_sends_normalized_query_and_returns_canonical_email_on_mock_server() {
        // Serveur mock strictement local (loopback) : aucun appel à l'API Helloasso réelle.
        let requests = Arc::new(StdMutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let (base_url, _server) = start_mock_server(move |request| {
            recorded
                .lock()
                .expect("journal des requêtes mock")
                .push(request.to_string());
            if request.starts_with("POST /oauth2/token") {
                (
                    200,
                    r#"{"access_token":"token-test","refresh_token":"refresh-test","expires_in":3600}"#,
                )
            } else {
                (
                    200,
                    r#"{"data":[{"payer":{"firstName":"Alice","lastName":"Martin","email":" Alice.Martin@Example.COM "}}]}"#,
                )
            }
        })
        .await;
        let mut client = HelloassoClient::new(&test_config()).expect("client de test");
        client.token_url = format!("{base_url}/oauth2/token");
        client.api_base_url = format!("{base_url}/v5");

        let payer = client
            .get_adherent("  ALICE.martin@example.com ")
            .await
            .expect("appel mock réussi")
            .expect("adhérent trouvé");
        assert_eq!(payer.email.as_deref(), Some("alice.martin@example.com"));
        assert_eq!(payer.first_name.as_deref(), Some("Alice"));

        let requests = requests.lock().expect("journal des requêtes mock");
        assert!(requests
            .iter()
            .any(|request| request.contains("userSearchKey=alice.martin%40example.com")));
    }
}
