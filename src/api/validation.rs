//! Validateurs et normaliseurs partagés client/serveur.
//!
//! Fonctions pures uniquement : aucune dépendance serveur (SeaORM, tokio, reqwest).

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

#[cfg(test)]
mod tests {
    use super::normalize_email;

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
}
