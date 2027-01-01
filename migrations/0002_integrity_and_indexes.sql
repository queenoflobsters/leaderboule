-- Migration 0002 : normalisation canonique des emails (D6) et index d'intégrité/ordre.
--
-- Migration additive forward-only appliquée dans sa propre transaction par
-- src/server/migrations.rs. Ne jamais modifier ce fichier une fois appliqué :
-- toute évolution ultérieure passe par une nouvelle migration NNNN_*.sql.

-- Pré-vérification défensive : aborte si des collisions canoniques existent.
-- Aucun compte n'est fusionné ni supprimé ; l'exception annule toute la transaction 0002.
DO $$
DECLARE
    duplicate_groups BIGINT;
BEGIN
    SELECT COUNT(*) INTO duplicate_groups
    FROM (
        SELECT lower(btrim(email))
        FROM users
        GROUP BY lower(btrim(email))
        HAVING COUNT(*) > 1
    ) AS duplicate_emails;

    IF duplicate_groups > 0 THEN
        RAISE EXCEPTION
            'D6 preflight email : % groupe(s) de doublons sur lower(btrim(email)) ; aucune fusion ni suppression effectuée, corrigez les doublons manuellement',
            duplicate_groups;
    END IF;
END $$;

-- Normalise les lignes existantes en place (conserve id, sessions, FK et member_since).
UPDATE users
SET email = lower(btrim(email))
WHERE email <> lower(btrim(email));

-- Unicité insensible à la casse ; users_email_unique est conservée en défense en profondeur.
CREATE UNIQUE INDEX users_email_lower_unique_idx ON users (lower(email));

-- Index correspondant à l'ordre de la modération utilisateurs et des parties.
CREATE INDEX users_member_since_username_idx ON users (member_since DESC, username ASC);
CREATE INDEX games_played_at_id_idx ON games (played_at DESC, id DESC);
