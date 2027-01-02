use crate::client::{
    account::Account,
    history::History,
    leaderboard::Leaderboard,
    login::Login,
    logout::Logout,
    moderation::{
        Moderation, ModerationGamePage as ModerationGame, ModerationGames, ModerationHistory,
        ModerationLayout, ModerationUser, ModerationUsers,
    },
    navbar::Navbar,
    new_game::NewGame,
    page_not_found::PageNotFound,
    theme::{self, ThemeMode},
    user::UserPage,
};
use dioxus::prelude::*;

const MAIN_CSS: Asset = asset!("/assets/style/main.css");

#[derive(Routable, Clone, Debug, PartialEq)]
pub enum Route {
    #[route("/login")]
    Login,
    #[route("/:..segments")]
    PageNotFound { segments: Vec<String> },

    #[layout(Navbar)]
    #[route("/leaderboard")]
    Leaderboard,
    #[route("/logout")]
    Logout,
    #[route("/account")]
    Account,
    #[route("/newgame")]
    NewGame,
    #[route("/history")]
    History, // TODO make page not found
    #[route("/user/:username")]
    UserPage { username: String },
    #[layout(ModerationLayout)]
    #[route("/moderation")]
    Moderation,
    #[route("/moderation/users")]
    ModerationUsers,
    #[route("/moderation/history")]
    ModerationHistory,
    #[route("/moderation/users/:user_id")]
    ModerationUser { user_id: String },
    #[route("/moderation/games")]
    ModerationGames,
    #[route("/moderation/games/:game_id")]
    ModerationGame { game_id: String },
}

impl Route {
    pub fn title(&self) -> &'static str {
        match self {
            Route::Leaderboard => "Classement",
            Route::UserPage { .. } => "Profil joueur",
            Route::Login => "Connexion",
            Route::Logout => "Déconnexion",
            Route::Account => "Mon compte",
            Route::PageNotFound { .. } => "Page non trouvée",
            Route::NewGame => "Nouvelle partie",
            Route::History => "Historique",
            Route::Moderation => "Modération",
            Route::ModerationUsers => "Liste des utilisateurs",
            Route::ModerationHistory => "Historique de modération",
            Route::ModerationUser { .. } => "Inspecteur utilisateur",
            Route::ModerationGames => "Parties",
            Route::ModerationGame { .. } => "Édition de partie",
        }
    }

    #[cfg(feature = "server")]
    #[allow(clippy::match_like_matches_macro)] // Je n'aime pas matches!
    pub fn is_public(&self) -> bool {
        // I know about matches! I just don't like it
        match self {
            Route::Login => true,
            Route::PageNotFound { .. } => true,
            _ => false,
        }
    }

    #[cfg(feature = "server")]
    #[allow(clippy::match_like_matches_macro)] // Cohérent avec `is_public`
    pub fn is_admin_only(&self) -> bool {
        matches!(
            self,
            Route::Moderation
                | Route::ModerationUsers
                | Route::ModerationHistory
                | Route::ModerationUser { .. }
                | Route::ModerationGames
                | Route::ModerationGame { .. }
        )
    }
}

#[cfg(all(test, feature = "server"))]
mod tests {
    use super::Route;
    use std::str::FromStr;

    #[test]
    fn moderation_routes_parse_roundtrip_and_are_admin_only() {
        let static_routes = [
            ("/moderation", Route::Moderation, "Modération"),
            (
                "/moderation/users",
                Route::ModerationUsers,
                "Liste des utilisateurs",
            ),
            (
                "/moderation/history",
                Route::ModerationHistory,
                "Historique de modération",
            ),
            ("/moderation/games", Route::ModerationGames, "Parties"),
        ];
        for (path, expected, title) in static_routes {
            let route = Route::from_str(path).expect("route de modération valide");
            assert_eq!(route, expected);
            assert_eq!(route.to_string(), path);
            assert_eq!(route.title(), title);
            assert!(route.is_admin_only());
        }

        let user = Route::from_str("/moderation/users/abc").expect("route inspecteur valide");
        assert_eq!(
            user,
            Route::ModerationUser {
                user_id: "abc".to_string()
            }
        );
        assert_eq!(user.to_string(), "/moderation/users/abc");
        assert!(user.is_admin_only());

        let game = Route::from_str("/moderation/games/def").expect("route édition valide");
        assert_eq!(
            game,
            Route::ModerationGame {
                game_id: "def".to_string()
            }
        );
        assert_eq!(game.to_string(), "/moderation/games/def");
        assert!(game.is_admin_only());

        let profile = Route::from_str("/user/alice").expect("route joueur valide");
        assert_eq!(
            profile,
            Route::UserPage {
                username: "alice".to_string()
            }
        );
        assert_eq!(profile.to_string(), "/user/alice");
        assert_eq!(profile.title(), "Profil joueur");
        assert!(!profile.is_public());
        assert!(!profile.is_admin_only());

        let accented_profile = Route::UserPage {
            username: "Élodie Martin".to_string(),
        };
        assert_eq!(
            Route::from_str(&accented_profile.to_string())
                .expect("route joueur avec espace valide"),
            accented_profile
        );

        assert!(!Route::Leaderboard.is_admin_only());
        assert!(!Route::History.is_admin_only());
        assert!(!Route::ModerationUsers.is_public());
    }
}

pub fn app() -> Element {
    // Démarre toujours sur `System` pendant le SSR et le premier rendu client
    // (pour éviter tout mismatch d'hydratation), puis recharge `localStorage`
    // côté navigateur dans `use_effect`.
    let theme = use_context_provider(|| Signal::new(ThemeMode::default()));
    let theme_listener = use_hook(theme::ThemeListener::new);
    let listener_for_init = theme_listener.clone();

    // Effet unique : chargement du choix stocké + installation du listener système.
    // `init_theme` ne lit pas le signal de thème, donc cet effet ne se réexécute pas.
    use_effect(move || {
        theme::init_theme(theme, &listener_for_init);
    });

    // Effet réactif dédié à l'application du thème courant au DOM.
    use_effect(move || {
        theme::apply_theme(theme());
    });

    use_drop(move || {
        theme_listener.clear();
    });

    rsx! {
        document::Stylesheet { href : MAIN_CSS }
        Router::<Route> { }
    }
}
