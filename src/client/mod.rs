//! Le code de l'application côté navigateur.
//!
//! Les composants ne seront pas documentés car c'est suffisamment auto-descriptif.
//! Puis franchement j'ai trop la flemme.

/// Les composants
pub mod components;

/// Hooks partagés (recherche débouncée, etc.)
pub mod hooks;

/// Gêrant le routing
pub mod route;

/// Thème clair / sombre / système
pub mod theme;

/// Contexte partagé des informations d'accès utilisateur
pub mod access;

/// Composant de la page du compte
pub mod account;

/// Page publique d'un joueur
pub mod user;

/// Composant du classement
pub mod leaderboard;

/// Composant pour la connexion
pub mod login;

/// Blank page qui déconnecte simplement
pub mod logout;

/// Barre latérale de navigation
pub mod navbar;

/// 404: Je me sens terriblement seul
pub mod page_not_found;

/// Composant pour rentrer une nouvelle partie
pub mod new_game;

/// Composant pour l'historique des parties
pub mod history;

/// Interface de modération (admin uniquement)
pub mod moderation;
