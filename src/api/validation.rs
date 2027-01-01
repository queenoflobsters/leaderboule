//! Validateurs et normaliseurs partagés client/serveur.
//!
//! Fonctions pures uniquement : aucune dépendance serveur (SeaORM, tokio, reqwest).
//! Le serveur reste toujours autoritaire ; le client peut les réutiliser pour l'UX.

// En attendant que les écrans client consomment ces validateurs, le build web
// ne référence encore qu'une partie du module.
#![cfg_attr(not(feature = "server"), allow(dead_code))]

use std::collections::HashSet;

use crate::api::{db::global::GameSendItem, error::AppError};

pub const PASSWORD_MIN_CHARS: usize = 8;
pub const PASSWORD_MAX_CHARS: usize = 128;
pub const SEARCH_QUERY_MAX_CHARS: usize = 100;
pub const MAX_PAGE: u64 = 10_000;
pub const USERNAME_MIN_CHARS: usize = 3;
pub const USERNAME_MAX_CHARS: usize = 32;
pub const MAX_GAME_SCORE: u64 = 13;
pub const MIN_WINNING_SCORE: u64 = 3;
pub const MAX_TEAM_SIZE: usize = 6;

fn validation_error(field: Option<&str>, message: impl Into<String>) -> AppError {
    AppError::Validation {
        field: field.map(str::to_string),
        message: message.into(),
    }
}

/// Normalise une adresse email de façon canonique : espaces de bord retirés et minuscules.
///
/// C'est la forme stockée dans `users.email` et comparée partout (base, Helloasso,
/// `ADMIN_EMAILS`). La migration `0002` normalise l'historique avec
/// `lower(btrim(email))` (D6) : PostgreSQL `btrim`/`lower` peuvent différer de
/// `trim`/`to_lowercase` sur des espaces Unicode ou des variantes de casse non ASCII.
/// La porte de production 3a vérifie que les données historiques n'en contiennent pas
/// et documente l'hypothèse de collation/locale.
pub fn normalize_email(raw: &str) -> String {
    raw.trim().to_lowercase()
}

/// Vérifie la syntaxe d'une adresse email déjà normalisée.
///
/// Alignée sur la contrainte `users_email_format` : un seul `@`, parties locale
/// et domaine non vides, point dans le domaine, aucun espace ni caractère de
/// contrôle. Les parties locales non ASCII et les apostrophes sont acceptées ;
/// les labels de domaine restent ASCII (alphanumériques ou tirets).
pub fn is_valid_email(email: &str) -> bool {
    if email
        .chars()
        .any(|character| character.is_whitespace() || character.is_control())
    {
        return false;
    }
    let Some((local, domain)) = email.split_once('@') else {
        return false;
    };
    if local.is_empty() || domain.is_empty() || domain.contains('@') {
        return false;
    }
    let valid_local = local.chars().all(|character| {
        character.is_alphanumeric() || matches!(character, '.' | '_' | '+' | '-' | '\'' | '’')
    }) && !local.starts_with('.')
        && !local.ends_with('.')
        && !local.contains("..");
    valid_local && is_valid_email_domain(domain)
}

fn is_valid_email_domain(domain: &str) -> bool {
    domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
        && domain.split('.').all(|label| {
            !label.is_empty()
                && label
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '-')
        })
}

/// Normalise puis valide une adresse email, en renvoyant la forme canonique.
pub fn validate_email(raw: &str) -> Result<String, AppError> {
    let email = normalize_email(raw);
    if !is_valid_email(&email) {
        return Err(validation_error(Some("email"), "Email invalide"));
    }
    Ok(email)
}

/// Nettoie un nom d'utilisateur : espaces multiples, caractères de contrôle
/// et symboles exotiques sont retirés, tout en conservant les accents.
pub fn sanitize_username(raw: &str) -> String {
    let mut output = String::new();
    let mut last_was_space = false;

    for character in raw.trim().chars() {
        if character.is_control() {
            continue;
        }

        if character.is_whitespace() {
            if !last_was_space && !output.is_empty() {
                output.push(' ');
                last_was_space = true;
            }
            continue;
        }

        let allowed =
            character.is_alphanumeric() || matches!(character, '_' | '-' | '.' | '\'' | '’' | '‘');
        if allowed {
            output.push(character);
            last_was_space = false;
        } else if !last_was_space && !output.is_empty() {
            output.push(' ');
            last_was_space = true;
        }
    }

    let output = output.trim().to_string();
    output.chars().take(USERNAME_MAX_CHARS).collect()
}

/// Valide puis assainit un nom d'utilisateur (3 à 32 caractères après nettoyage).
pub fn validate_username(raw: &str) -> Result<String, AppError> {
    if raw.chars().any(char::is_control) {
        return Err(validation_error(
            Some("username"),
            "Le nom d'utilisateur contient des caractères de contrôle",
        ));
    }

    let raw_length = raw.trim().chars().count();
    if raw_length < USERNAME_MIN_CHARS {
        return Err(validation_error(
            Some("username"),
            "Nom d'utilisateur trop court",
        ));
    }
    if raw_length > USERNAME_MAX_CHARS {
        return Err(validation_error(
            Some("username"),
            "Nom d'utilisateur trop long",
        ));
    }

    let sanitized = sanitize_username(raw);
    let length = sanitized.chars().count();
    if length < USERNAME_MIN_CHARS {
        return Err(validation_error(
            Some("username"),
            "Nom d'utilisateur trop court",
        ));
    }
    if length > USERNAME_MAX_CHARS {
        return Err(validation_error(
            Some("username"),
            "Nom d'utilisateur trop long",
        ));
    }

    Ok(sanitized)
}

/// Vérifie la conformité d'un mot de passe (8 à 128 caractères).
pub fn validate_password(password: &str) -> Result<(), String> {
    let length = password.chars().count();
    if length < PASSWORD_MIN_CHARS {
        return Err("Mot de passe trop court".to_string());
    }
    if length > PASSWORD_MAX_CHARS {
        return Err("Mot de passe trop long".to_string());
    }
    Ok(())
}

/// Refuse une recherche trop longue pour éviter les requêtes démesurées.
pub fn validate_search_query(search_query: &str) -> Result<(), AppError> {
    if search_query.chars().count() > SEARCH_QUERY_MAX_CHARS {
        return Err(validation_error(
            Some("search"),
            format!("Recherche trop longue ({SEARCH_QUERY_MAX_CHARS} caractères maximum)"),
        ));
    }
    Ok(())
}

/// Borne le numéro de page pour éviter les offsets négatifs ou démesurés.
pub fn validate_page(page: u64) -> Result<(), AppError> {
    if page > MAX_PAGE {
        return Err(validation_error(Some("page"), "Page invalide"));
    }
    Ok(())
}

fn game_validation_error(message: impl Into<String>) -> AppError {
    AppError::Validation {
        field: None,
        message: message.into(),
    }
}

/// Vérifie qu'une partie respecte les règles du jeu.
pub fn verify_game(game_item: &GameSendItem) -> Result<(), AppError> {
    if game_item.left_score > MAX_GAME_SCORE || game_item.right_score > MAX_GAME_SCORE {
        return Err(game_validation_error("Le score maximum est de 13."));
    }

    if game_item.left_score == game_item.right_score {
        return Err(game_validation_error(
            "Les deux équipes doivent avoir un score différent",
        ));
    }

    if game_item.left_score.max(game_item.right_score) < MIN_WINNING_SCORE {
        return Err(game_validation_error(
            "Le score minimum pour gagner est de 3",
        ));
    }

    let mut seen = HashSet::new();
    let has_duplicates = game_item
        .left_team
        .iter()
        .chain(game_item.right_team.iter())
        .any(|item| !seen.insert(item));
    if has_duplicates {
        return Err(game_validation_error(
            "Un joueur ne peut pas apparaître deux fois dans une partie",
        ));
    }

    if game_item.left_team.is_empty() || game_item.right_team.is_empty() {
        return Err(game_validation_error(
            "Les deux équipes doivent contenir au moins un joueur",
        ));
    }

    if game_item.left_team.len() > MAX_TEAM_SIZE || game_item.right_team.len() > MAX_TEAM_SIZE {
        return Err(game_validation_error(
            "La taille maximum d'une équipe est de six personnes",
        ));
    }

    Ok(())
}

/// Vérifie une partie éditée en modération : l'équipe gagnante doit avoir un
/// score strictement supérieur à celui de l'équipe perdante.
pub fn validate_edited_game(game_item: &GameSendItem) -> Result<(), AppError> {
    if game_item.left_score <= game_item.right_score {
        return Err(game_validation_error(
            "Le score de l'équipe gagnante doit être supérieur à celui de l'équipe perdante",
        ));
    }
    verify_game(game_item)
}

#[cfg(test)]
mod tests {
    use super::{
        is_valid_email, normalize_email, sanitize_username, validate_edited_game, validate_email,
        validate_page, validate_password, validate_search_query, validate_username, verify_game,
    };
    use crate::api::{db::global::GameSendItem, error::AppError};

    fn game(
        left_score: u64,
        right_score: u64,
        left_team: &[&str],
        right_team: &[&str],
    ) -> GameSendItem {
        GameSendItem {
            left_score,
            right_score,
            left_team: left_team.iter().map(|name| (*name).to_string()).collect(),
            right_team: right_team.iter().map(|name| (*name).to_string()).collect(),
        }
    }

    fn validation_message(error: AppError) -> (Option<String>, String) {
        match error {
            AppError::Validation { field, message } => (field, message),
            other => panic!("erreur de validation attendue, obtenu : {other:?}"),
        }
    }

    #[test]
    fn normalize_email_trims_and_lowercases() {
        assert_eq!(
            normalize_email("  Marie.Claire+Test@Example.COM  "),
            "marie.claire+test@example.com"
        );
        assert_eq!(normalize_email("\tBob@Example.org\n"), "bob@example.org");
        assert_eq!(
            normalize_email("déjà.minuscule@example.fr"),
            "déjà.minuscule@example.fr"
        );
    }

    #[test]
    fn normalize_email_is_idempotent_and_preserves_empty() {
        assert_eq!(normalize_email(""), "");
        assert_eq!(normalize_email("   "), "");
        for input in ["", "  A@B.fr ", "a@b.fr", "ÉMILE@Example.COM"] {
            let once = normalize_email(input);
            assert_eq!(normalize_email(&once), once);
        }
    }

    #[test]
    fn email_format_validation_accepts_valid_and_rejects_invalid() {
        for valid in [
            "admin@example.com",
            "ops@example.org",
            "marie.claire+test@example.fr",
            "élise@example.fr",
            "o'neil@example.fr",
            "o’neil@example.fr",
        ] {
            assert!(is_valid_email(valid), "email valide refusé : {valid}");
        }

        for invalid in [
            "pas-un-email",
            "admin@example",
            "admin@",
            "@example.com",
            "admin@@example.com",
            "a@b@c.com",
            "admin @example.com",
            "admin@exa mple.com",
            "admin@example.com\n",
            "admin\u{0007}@example.com",
            "\"admin@example.com\"",
            ".admin@example.com",
            "admin.@example.com",
            "a..b@example.com",
            "admin!#@example.com",
            "a@<b>.com",
            "admin@exa_mple.com",
            "admin@exämple.com",
            "admin@example..com",
            "admin@.example.com",
            "admin@example.com.",
        ] {
            assert!(
                !is_valid_email(invalid),
                "email invalide accepté : {invalid}"
            );
        }
    }

    #[test]
    fn validate_email_normalizes_and_returns_typed_error() {
        assert_eq!(
            validate_email("  Alice@Example.COM "),
            Ok("alice@example.com".to_string())
        );
        assert_eq!(
            validate_email("  Élise.O'Neil@Example.FR "),
            Ok("élise.o'neil@example.fr".to_string())
        );
        let (field, message) =
            validation_message(validate_email("pas-un-email").expect_err("email invalide"));
        assert_eq!(field.as_deref(), Some("email"));
        assert_eq!(message, "Email invalide");
    }

    #[test]
    fn sanitize_username_trims_and_collapses_spaces() {
        assert_eq!(sanitize_username("  Jean   Dupont  "), "Jean Dupont");
    }

    #[test]
    fn sanitize_username_removes_control_characters() {
        assert_eq!(sanitize_username("Jean\u{0007}Dupont"), "JeanDupont");
        assert_eq!(sanitize_username("Jean\nDupont"), "JeanDupont");
    }

    #[test]
    fn sanitize_username_keeps_accents_and_allowed_punctuation() {
        assert_eq!(
            sanitize_username("  Élise-O'Neil_dit. «Léo» "),
            "Élise-O'Neil_dit. Léo"
        );
        assert_eq!(sanitize_username("l’été"), "l’été");
    }

    #[test]
    fn sanitize_username_replaces_disallowed_runs_with_single_space() {
        assert_eq!(sanitize_username("Jean@@@Dupont!!!"), "Jean Dupont");
        assert_eq!(sanitize_username("@Début"), "Début");
        assert_eq!(sanitize_username("Fin@"), "Fin");
    }

    #[test]
    fn sanitize_username_truncates_to_32_chars() {
        let sanitized = sanitize_username(&"é".repeat(40));
        assert_eq!(sanitized.chars().count(), 32);
        assert_eq!(sanitized, "é".repeat(32));
    }

    #[test]
    fn sanitize_username_handles_empty_and_symbol_only_input() {
        assert_eq!(sanitize_username(""), "");
        assert_eq!(sanitize_username("   \n\t  "), "");
        assert_eq!(sanitize_username("!!!@@@###"), "");
    }

    #[test]
    fn username_validation_sanitizes_and_rejects_invalid_input() {
        assert_eq!(
            validate_username("  Jean@@Dupont  "),
            Ok("Jean Dupont".to_string())
        );
        assert_eq!(
            validate_username("Élise-O'Neil_dit."),
            Ok("Élise-O'Neil_dit.".to_string())
        );

        let (field, message) =
            validation_message(validate_username("ab").expect_err("nom trop court"));
        assert_eq!(field.as_deref(), Some("username"));
        assert_eq!(message, "Nom d'utilisateur trop court");

        let message =
            validation_message(validate_username(&"a".repeat(33)).expect_err("nom trop long")).1;
        assert_eq!(message, "Nom d'utilisateur trop long");

        let message =
            validation_message(validate_username("Jean\nDupont").expect_err("caractère contrôle"))
                .1;
        assert_eq!(
            message,
            "Le nom d'utilisateur contient des caractères de contrôle"
        );

        let message =
            validation_message(validate_username("@@@").expect_err("vide après nettoyage")).1;
        assert_eq!(message, "Nom d'utilisateur trop court");
    }

    #[test]
    fn password_validity_enforces_min_and_max_length() {
        assert!(validate_password("1234567").is_err());
        assert!(validate_password("12345678").is_ok());
        assert!(validate_password(&"a".repeat(128)).is_ok());
        assert!(validate_password(&"a".repeat(129)).is_err());
        assert!(validate_password(&"é".repeat(128)).is_ok());
        assert!(validate_password(&"é".repeat(129)).is_err());
    }

    #[test]
    fn search_query_length_is_bounded() {
        assert!(validate_search_query("").is_ok());
        assert!(validate_search_query(&"a".repeat(100)).is_ok());
        assert!(validate_search_query(&"é".repeat(100)).is_ok());

        let (field, message) = validation_message(
            validate_search_query(&"a".repeat(101)).expect_err("recherche trop longue"),
        );
        assert_eq!(field.as_deref(), Some("search"));
        assert_eq!(message, "Recherche trop longue (100 caractères maximum)");

        assert!(validate_search_query(&"é".repeat(101)).is_err());
    }

    #[test]
    fn page_number_is_bounded() {
        assert!(validate_page(0).is_ok());
        assert!(validate_page(10_000).is_ok());

        let (field, message) =
            validation_message(validate_page(10_001).expect_err("page trop haute"));
        assert_eq!(field.as_deref(), Some("page"));
        assert_eq!(message, "Page invalide");
        assert!(validate_page(u64::MAX).is_err());
    }

    #[test]
    fn verify_game_accepts_valid_games() {
        assert_eq!(verify_game(&game(13, 8, &["alice"], &["bob"])), Ok(()));
        assert_eq!(verify_game(&game(3, 0, &["alice"], &["bob"])), Ok(()));
        assert_eq!(
            verify_game(&game(
                10,
                3,
                &["a", "b", "c", "d", "e", "f"],
                &["g", "h", "i", "j", "k", "l"],
            )),
            Ok(())
        );
    }

    #[test]
    fn verify_game_rejects_scores_above_13() {
        let expected = "Le score maximum est de 13.";
        assert_eq!(
            validation_message(
                verify_game(&game(14, 8, &["alice"], &["bob"])).expect_err("score > 13")
            )
            .1,
            expected
        );
        assert_eq!(
            validation_message(
                verify_game(&game(8, 14, &["alice"], &["bob"])).expect_err("score > 13")
            )
            .1,
            expected
        );
    }

    #[test]
    fn verify_game_rejects_tied_scores() {
        assert_eq!(
            validation_message(
                verify_game(&game(8, 8, &["alice"], &["bob"])).expect_err("scores égaux")
            )
            .1,
            "Les deux équipes doivent avoir un score différent"
        );
    }

    #[test]
    fn verify_game_rejects_winner_below_3() {
        let expected = "Le score minimum pour gagner est de 3";
        assert_eq!(
            validation_message(
                verify_game(&game(2, 1, &["alice"], &["bob"])).expect_err("score < 3")
            )
            .1,
            expected
        );
        assert_eq!(
            validation_message(
                verify_game(&game(2, 0, &["alice"], &["bob"])).expect_err("score < 3")
            )
            .1,
            expected
        );
    }

    #[test]
    fn verify_game_rejects_duplicate_players() {
        let expected = "Un joueur ne peut pas apparaître deux fois dans une partie";
        assert_eq!(
            validation_message(
                verify_game(&game(13, 8, &["alice", "alice"], &["bob"])).expect_err("doublon")
            )
            .1,
            expected
        );
        assert_eq!(
            validation_message(
                verify_game(&game(13, 8, &["alice"], &["bob", "bob"])).expect_err("doublon")
            )
            .1,
            expected
        );
        assert_eq!(
            validation_message(
                verify_game(&game(13, 8, &["alice"], &["alice"])).expect_err("doublon")
            )
            .1,
            expected
        );
    }

    #[test]
    fn verify_game_rejects_empty_teams() {
        let expected = "Les deux équipes doivent contenir au moins un joueur";
        assert_eq!(
            validation_message(verify_game(&game(13, 8, &[], &["bob"])).expect_err("équipe vide"))
                .1,
            expected
        );
        assert_eq!(
            validation_message(
                verify_game(&game(13, 8, &["alice"], &[])).expect_err("équipe vide")
            )
            .1,
            expected
        );
    }

    #[test]
    fn verify_game_rejects_teams_larger_than_six() {
        let expected = "La taille maximum d'une équipe est de six personnes";
        let seven = ["a", "b", "c", "d", "e", "f", "g"];
        let one = ["h"];
        assert_eq!(
            validation_message(
                verify_game(&game(13, 8, &seven, &one)).expect_err("équipe trop grande")
            )
            .1,
            expected
        );
        assert_eq!(
            validation_message(
                verify_game(&game(13, 8, &one, &seven)).expect_err("équipe trop grande")
            )
            .1,
            expected
        );
    }

    #[test]
    fn validate_edited_game_requires_winning_score_above_losing_score() {
        let (_, message) = validation_message(
            validate_edited_game(&game(8, 13, &["alice"], &["bob"]))
                .expect_err("score gagnant inférieur"),
        );
        assert_eq!(
            message,
            "Le score de l'équipe gagnante doit être supérieur à celui de l'équipe perdante"
        );
        assert_eq!(
            validate_edited_game(&game(13, 8, &["alice"], &["bob"])),
            Ok(())
        );
    }
}
