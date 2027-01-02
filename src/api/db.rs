use dioxus::prelude::*;
use serde::{Deserialize, Serialize};

/// Accéder aux données de l'utilisateur
pub mod current_user {

    use super::*;
    use crate::api::{
        db::global::PlayerGameLog,
        error::AppError,
        pagination::Page,
        types::{UserRole, UserStatus},
    };

    /// Nombre de parties affichées par page dans l'historique.
    #[cfg_attr(not(feature = "server"), allow(dead_code))]
    pub const GAME_HISTORY_PAGE_SIZE: u64 = 5;

    /// Structure contenant des données sur l'utilisateur
    /// pour être afficher sur le page Mon Compte de l'utilisateur
    #[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
    pub struct UserProfile {
        pub email: String,
        pub username: String,
        pub member_since: u64,
        pub elo: u64,
        pub best_elo: u64, // maintenu par un trigger PostgreSQL
        pub games_played: u64,
        pub games_won: u64,
        pub games_lost: u64,         // colonne générée par PostgreSQL
        pub win_ratio: f32,          // colonne générée par PostgreSQL
        pub rank: Option<u64>,       // calculé à la volée
        pub show_game_history: bool, // visibilité de l'historique pour les autres joueurs
    }

    /// Informations d'accès utilisées par la navigation et les gardes de route.
    #[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
    pub struct AccessInfo {
        pub username: String,
        pub role: UserRole,
        pub status: UserStatus,
        pub is_admin: bool,
    }

    /// Récupère le rôle effectif de l'utilisateur courant.
    #[server]
    pub async fn get_access() -> Result<AccessInfo, AppError> {
        use crate::server::{access, auth};
        let user = auth::session::require_user().await?;
        let is_admin = access::is_admin(&user);
        Ok(AccessInfo {
            username: user.username,
            role: if is_admin {
                UserRole::Admin
            } else {
                UserRole::User
            },
            status: user.status,
            is_admin,
        })
    }

    /// Récupère le nom d'utilisateur de l'utilisateur dans la database
    #[server]
    pub async fn get_username() -> Result<String, AppError> {
        use crate::server::auth;
        let user = auth::session::require_user().await?;
        Ok(user.username)
    }

    /// Récupère le profile de l'utilisateur dans la databse
    #[server]
    pub async fn get_profile() -> Result<UserProfile, AppError> {
        use crate::server::{auth, db};
        let user = auth::session::require_user().await?;
        db::profile_for_user(user).await
    }

    /// Active ou masque la visibilité des parties de l'utilisateur pour les autres joueurs.
    #[server]
    pub async fn set_game_history_visibility(visible: bool) -> Result<(), AppError> {
        use crate::server::{auth, db};
        let session_record = auth::session::require_from_extension()?;
        db::set_game_history_visibility(session_record.user_id, visible).await
    }

    /// Structure décrivant une partie,
    /// Pour être afficher sur l'historique
    #[derive(Serialize, Deserialize, Clone, PartialEq)]
    pub struct GameSearchItem {
        pub elo_change: i64,
        pub won_score: u64,
        pub lost_score: u64,
        pub won_players: Vec<PlayerGameLog>,
        pub lost_players: Vec<PlayerGameLog>,
        pub played_at: u64,
    }

    /// Méthodes de tri de l'historique des parties.
    #[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
    pub enum GameHistorySortMethod {
        MostRecent,
        MostAncient,
        MostEloGained,
        LeastEloGained,
    }

    /// Récupère les parties de l'utilisateur depuis la databse
    #[server]
    pub async fn get_game_history(
        search_query: String,
        sort_method: GameHistorySortMethod,
        current_page: u64,
    ) -> Result<Page<GameSearchItem>, AppError> {
        use crate::api::validation::validate_search_query;
        use crate::server::{auth, db};
        let session_record = auth::session::require_from_extension()?;
        validate_search_query(&search_query)?;
        db::get_game_history(
            session_record.user_id,
            search_query,
            sort_method,
            current_page,
        )
        .await
    }
}

/// Accéder à des données globales
pub mod global {

    use super::*;
    use crate::api::{error::AppError, pagination::Page};

    /// Nombre de joueurs affichés par page dans le classement.
    #[cfg_attr(not(feature = "server"), allow(dead_code))]
    pub const LEADERBOARD_PAGE_SIZE: u64 = 8;

    /// Structure contenant les informations sur un utilisateur
    /// Pour être afficher sur la page Classement
    #[derive(Serialize, Deserialize, PartialEq, Clone)]
    pub struct LeaderboardUserCard {
        pub username: String, // maybe later use the Rc<str> thing ?
        pub elo: u64,
        pub best_elo: u64,
        pub games_played: u64,
        pub games_won: u64,
        pub games_lost: u64,
        pub win_ratio: f32,
        pub rank: Option<u64>,
    }

    /// Profil public d'un joueur, sans données privées comme son adresse e-mail.
    #[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
    pub struct PublicUserProfile {
        pub username: String,
        pub member_since: u64,
        pub elo: u64,
        pub best_elo: u64,
        pub games_played: u64,
        pub games_won: u64,
        pub games_lost: u64,
        pub win_ratio: f32,
        pub rank: Option<u64>,
        /// Vrai si l'appelant peut consulter l'historique de ce joueur.
        pub games_visible: bool,
    }

    /// Récupère le profil public d'un joueur à partir de son nom d'utilisateur.
    #[server]
    pub async fn get_public_profile(username: String) -> Result<PublicUserProfile, AppError> {
        use crate::server::{auth, db};
        let session_record = auth::session::require_from_extension()?;
        db::get_public_profile(session_record.user_id, &username).await
    }

    /// Récupère l'historique des parties d'un joueur à partir de son nom d'utilisateur.
    #[server]
    pub async fn get_public_game_history(
        username: String,
        current_page: u64,
    ) -> Result<Page<super::current_user::GameSearchItem>, AppError> {
        use crate::server::{auth, db};
        let session_record = auth::session::require_from_extension()?;
        db::get_public_game_history(session_record.user_id, &username, current_page).await
    }

    /// Différentes méthodes de trier les utilisateurs dans la database
    #[derive(Serialize, Deserialize, PartialEq, Clone)]
    pub enum LeaderboardSortMethod {
        Elo,
        GamesPlayed,
        GamesWon,
        WinRatio,
    }

    /// Récupère les données des utilisateurs afin qu'elles soient affichées sur le classement
    #[server]
    pub async fn get_leaderboard_cards(
        search_query: String,
        sort_method: LeaderboardSortMethod,
        page: u64,
    ) -> Result<Page<LeaderboardUserCard>, AppError> {
        use crate::api::validation::validate_search_query;
        use crate::server::{auth, db};
        auth::session::require_from_extension()?;
        validate_search_query(&search_query)?;
        db::get_leaderboard_cards(search_query, sort_method, page).await
    }

    /// Résultat de recherche d'un utilisateur dans le selecteur
    /// pour les nouvelles parties
    #[derive(Serialize, Deserialize, PartialEq, Clone, Debug)]
    pub struct UserSearchItem {
        pub username: String,
        pub elo: u64,
    }

    /// Structure représentant les performances d'un utilisateur durant une partie
    #[derive(Serialize, Deserialize, PartialEq, Clone, Debug)]
    pub struct PlayerGameLog {
        pub username: String,
        pub elo_change: i64,
    }

    /// Récupère une liste des utilisateurs qui correspondent à une recherche
    #[server]
    pub async fn search_user(search_query: String) -> Result<Vec<UserSearchItem>, AppError> {
        use crate::api::validation::validate_search_query;
        use crate::server::{auth, db};
        auth::session::require_from_extension()?;
        validate_search_query(&search_query)?;
        db::search_user(&search_query).await
    }

    /// Structure envoyée au serveur lors de la saisie d'une partie
    #[derive(Serialize, Deserialize, PartialEq, Clone)]
    pub struct GameSendItem {
        pub left_score: u64,
        pub right_score: u64,
        pub left_team: Vec<String>,
        pub right_team: Vec<String>,
    }

    impl GameSendItem {
        /// Construit un `GameSendItem` depuis les données récupérées de la database
        /// lors de la saisie d'une partie par l'utilisateur
        pub fn construct(
            left_score: u64,
            right_score: u64,
            left_team_members: &[UserSearchItem],
            right_team_members: &[UserSearchItem],
        ) -> Self {
            let left_team: Vec<String> = left_team_members
                .iter()
                .map(|item| item.username.clone())
                .collect();
            let right_team: Vec<String> = right_team_members
                .iter()
                .map(|item| item.username.clone())
                .collect();
            Self {
                left_score,
                right_score,
                left_team,
                right_team,
            }
        }
    }

    /// Enregistre une partie dans la database
    #[server]
    pub async fn register_game(game: GameSendItem) -> Result<(), AppError> {
        use crate::server::{audit, auth, db};
        let session_record = auth::session::require_from_extension()?;
        db::register_game(session_record.user_id, game).await?;
        audit::log_activity_best_effort(
            session_record.user_id,
            "game_recorded",
            "Partie enregistrée".to_string(),
        )
        .await;
        Ok(())
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::{
        current_user::set_game_history_visibility,
        global::{get_public_game_history, get_public_profile},
    };
    use crate::api::error::AppError;

    fn assert_unauthenticated<T>(result: Result<T, AppError>, endpoint: &str) {
        assert!(
            matches!(result, Err(AppError::Unauthenticated)),
            "l'endpoint {endpoint} doit refuser un appelant non authentifié"
        );
    }

    #[tokio::test]
    async fn public_profile_endpoints_reject_unauthenticated_callers() {
        assert_unauthenticated(
            set_game_history_visibility(false).await,
            "set_game_history_visibility",
        );
        assert_unauthenticated(
            get_public_profile("alice".to_string()).await,
            "get_public_profile",
        );
        assert_unauthenticated(
            get_public_game_history("alice".to_string(), 0).await,
            "get_public_game_history",
        );
    }
}
