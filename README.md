# Leaderboule

Classement et système d'Elo pour le club de pétanque de l'INSA de Lyon
Écrit en Rust avec Dioxus, PostgreSQL et SeaORM.

## Comment exécuter

Les variables d'environnement suivantes doivent être accessibles

Soit présentes dans un `.env` soit setup depuis la CI/CD pipeline

```bash
# Pour la base de données
DATABASE_URL="postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule"
POSTGRES_USER="leaderboule"
POSTGRES_PASSWORD="leaderboule"
POSTGRES_DB="leaderboule"
# Pour l'intégration avec Helloasso (remplacez le placeholder par le slug du
# formulaire d'adhésion en cours, visible dans l'URL Helloasso)
HELLOASSO_CLIENT_ID="..."
HELLOASSO_CLIENT_SECRET="..."
HELLOASSO_SLUG="petanqu-insa-club"
HELLOASSO_FORM_SLUG="<slug-du-formulaire-adhesion>"
# Emails séparés par des virgules, override admin runtime lu au démarrage
ADMIN_EMAILS="admin1@example.com,admin2@example.com"
# Origine publique autorisée sur les requêtes mutantes /api/* (obligatoire en production,
# en debug : http://localhost:8080 par défaut si absent)
PUBLIC_ORIGIN="https://leaderboule.example.com"
```

Un modèle complet est disponible dans `.env.example`.

Le schéma est géré par des migrations SQL versionnées dans `migrations/`
(le bootstrap runtime `src/init.sql` est supprimé), embarquées dans le binaire
par `src/server/migrations.rs` et exécutées au démarrage avant toute requête
(D1/D2). Toute évolution ultérieure du schéma est une migration additive en
avant (`0003+`), jamais une modification d'une migration déjà appliquée ni une
réinitialisation de la base. Elles sont suivies dans la table
`schema_migrations (version, name, checksum, applied_at)` avec empreintes
SHA-256, sous un verrou consultatif PostgreSQL de session (`pg_advisory_lock`)
pour empêcher deux instances de migrer en même temps. Chaque migration est
appliquée dans sa propre transaction avec son enregistrement dans
`schema_migrations` ; les checksums des migrations déjà appliquées sont revérifiés
et toute divergence (ou version inconnue/trou dans la séquence) bloque le démarrage.

- **Base neuve :** `0001_baseline.sql` est appliquée transactionnellement, puis
  les migrations suivantes (`0002_integrity_and_indexes.sql`, …).
- **Base existante déjà peuplée (sans `schema_migrations`) :** en une seule
  transaction, le serveur ajoute de façon idempotente
  `user_creds.must_change_password` si absente (bases pré-phase 2 comme
  post-phase 2), vérifie que le schéma baseline est conforme (tables, colonnes,
  types, colonnes générées `games_lost`/`win_ratio`, défaut de
  `must_change_password` et déclencheur `users_sync_best_elo`), puis marque
  `0001_baseline` comme appliquée **sans rejouer son DDL** et sans jamais réinitialiser
  la base. Les migrations en attente (`0002`, …) sont ensuite appliquées normalement.
- **`0002_integrity_and_indexes.sql` (D6 et index) :** vérifie d'abord qu'il
  n'existe aucune collision de `lower(btrim(email))` (les données historiques
  sont confirmées sans doublon de casse ; sinon exception et rollback complet
  de `0002` sans fusion ni suppression de compte, à corriger manuellement puis
  redémarrer), normalise les emails existants en minuscules sans espaces de
  bord en conservant les identifiants et relations, crée l'index unique
  `users_email_lower_unique_idx` sur `(lower(email))` (en conservant
  `users_email_unique`) ainsi que les index d'ordre `users(member_since DESC, username ASC)`
  et `games(played_at DESC, id DESC)`.
- **Règles opérateur :** ne jamais modifier un fichier de migration déjà appliqué :
  ajouter une nouvelle migration `NNNN_description.sql` et l'enregistrer dans
  `MIGRATIONS` (`src/server/migrations.rs`). Avant le premier déploiement de D1 en
  production, prendre et vérifier un `pg_dump` de production et répéter le
  marquage baseline sur un clone du schéma de production. Les migrations D1
  utilisent une connexion dédiée (`max_connections(1)`, sans `statement_timeout`)
  refermée à la fin du passage, qui libère le verrou de session même en cas d'erreur.

`DATABASE_URL` est obligatoire : si elle manque, si PostgreSQL est injoignable ou
si une vérification/migration échoue, le serveur s'arrête avec un code de sortie
non nul et un message clair avant de servir la moindre requête. Il n'y a ni
initialisation paresseuse à la première requête ni boucle de retry interne : la
politique de redémarrage du conteneur et le healthcheck PostgreSQL de Compose
assurent la reprise. Le pool applicatif
se configure via `DB_MAX_CONNECTIONS` (10), `DB_MIN_CONNECTIONS` (1),
`DB_CONNECT_TIMEOUT_SECS` (10), `DB_ACQUIRE_TIMEOUT_SECS` (10),
`DB_IDLE_TIMEOUT_SECS` (300), `DB_MAX_LIFETIME_SECS` (1800) et
`DB_STATEMENT_TIMEOUT_SECS` (30) — voir `.env.example` ; une valeur invalide bloque
le démarrage en citant uniquement le nom de la variable. Les variables Helloasso
sont optionnelles au démarrage : si elles manquent, un avertissement est journalisé
et la connexion d'un email inconnu échoue proprement (503) sans faire planter le
serveur.

`ADMIN_EMAILS` est un override d'administration à l'exécution : la liste est
lue, validée et normalisée une seule fois au démarrage du serveur (un
redémarrage est nécessaire pour prendre en compte une modification). Le rôle
effectif vaut `users.role = 'admin'` **ou** appartenance à `ADMIN_EMAILS`, sans
jamais recopier la liste dans `users.role` au démarrage, à la connexion ou à la
création d'un compte. Retirer un email de la variable révoque donc l'override
aux requêtes suivantes sans écriture en base : un compte qui n'était admin que
par la variable redevient un utilisateur ordinaire, tandis qu'un compte avec
`role = 'admin'` persisté (promotion manuelle ou ancienne synchronisation)
reste administrateur jusqu'à sa rétrogradation explicite. Tant qu'un email est
listé, l'interface et le serveur refusent sa rétrogradation et sa sanction ;
une fois retiré, cette protection disparaît et les règles ordinaires
s'appliquent (y compris rétrogradation puis sanction d'un admin persisté).
Une entrée malformée bloque le démarrage (code de sortie non nul) sans
journaliser la valeur brute ; les entrées vides (virgules consécutives ou
finale) sont ignorées. Conservez au moins un administrateur persisté
(`users.role = 'admin'`) avant de retirer les emails de `ADMIN_EMAILS` : un
admin uniquement issu de la variable peut rétrograder le dernier admin
persisté, ce qui exigerait une récupération manuelle en base après
redémarrage.

### Sécurité et exploitation

- **Pas de limitation de débit intégrée (D7) :** l'application n'ajoute ni
  limiteur par IP/compte, ni verrouillage après échecs, ni blocage/backoff, ni
  limitation Traefik dans ce dépôt, et n'expose aucune configuration de
  limitation. La connexion, le changement de mot de passe, la réinitialisation
  administrateur et la rotation forcée du premier mot de passe, le changement
  de nom d'utilisateur et les appels Helloasso pour les emails inconnus restent
  donc non limités côté application : c'est un risque résiduel accepté pour ce
  déploiement à instance unique derrière Traefik. Contrôles compensatoires :
  Argon2 dans `spawn_blocking`, longueur maximale du mot de passe avant hachage,
  mot de passe temporaire à forte entropie à usage unique (D4), override admin
  (D5) et emails canoniques (D6). En cas d'abus concret, ajoutez une limitation
  de débit en amont (Traefik/edge) sans modifier le schéma ni le contrat
  applicatif.
- **Topologie à instance unique :** un seul conteneur derrière Traefik qui
  termine TLS ; aucun état partagé (limiteur, sessions collantes, coordination
  multi-réplicas) n'est requis. Les en-têtes `X-Forwarded-*` ne sont jamais
  utilisés pour les décisions de sécurité : la validation s'appuie sur les
  en-têtes publics `Host` et `Origin` conservés par Traefik.
- **Validation `Origin`/`Host` (D7) :** `PUBLIC_ORIGIN` contient une ou
  plusieurs origines autorisées séparées par des virgules, normalisées en
  `(schéma, hôte, port effectif)` avec ports 80/443 par défaut. Toute requête
  mutante (`POST`/`PUT`/`PATCH`/`DELETE`) vers `/api/*` est refusée en 403
  avant toute lecture de session ou de base si `Origin` est absent, invalide ou
  hors liste, ou si `Host` ne correspond pas à la même autorité hôte:port. En
  production, `PUBLIC_ORIGIN` est requis au démarrage (dans
  `compose-infra.yaml`, il vaut `https://${HOST}`). En développement (build
  debug), il vaut `http://localhost:8080` par défaut s'il est absent et
  `docker-compose.yml` le dérive automatiquement de `APP_PORT` ; si vous
  lancez l'application hors Compose sur un autre port, définissez par exemple
  `PUBLIC_ORIGIN=http://localhost:8081`. Sous `dx serve`, le proxy de la CLI
  Dioxus réécrit l'en-tête `Host` vers l'adresse interne du serveur (`IP:PORT`) ;
  l'application accepte cette autorité uniquement lorsque `DIOXUS_CLI_ENABLED=true`
  et `DIOXUS_DEVSERVER_PORT` sont définis, sans jamais assouplir la validation de
  production ni l'allowlist `PUBLIC_ORIGIN` (qui reste l'origine du navigateur).
  Les requêtes `GET` et les assets statiques ne sont pas concernés ; aucun
  en-tête CORS n'est ajouté et le cookie de session reste `SameSite=Lax`.
- **Mots de passe et sessions :** longueur maximale de 128 caractères validée
  avant le hachage Argon2 ; le changement de mot de passe révoque les autres
  sessions de l'utilisateur tout en conservant la session courante ; la
  déconnexion efface le cookie même si la suppression de la session en base
  échoue ou si elle est absente ; les sessions expirées sont supprimées à leur
  présentation et par une tâche périodique lancée au démarrage (toutes les
  heures), sans faire échouer le serveur si la base est momentanément
  indisponible.
- **Réinitialisation et changement forcé (D4) :** une réinitialisation
  administrateur génère un mot de passe temporaire aléatoire à forte entropie
  (64 caractères hexadécimaux), remplace ou crée les identifiants avec
  `must_change_password = true`, révoque toutes les sessions de la cible et
  n'affiche le mot de passe en clair qu'une seule fois à l'administrateur.
  Ce mot de passe temporaire ne crée aucune session normale : la connexion
  renvoie un état « changement de mot de passe requis » et l'utilisateur doit
  définir un mot de passe définitif (différent du temporaire) avant d'obtenir
  sa session. Les comptes sans mot de passe ne peuvent pas s'en attribuer un
  eux-mêmes : seule une réinitialisation administrateur les débloque.
- **Risque résiduel de première connexion (D4) :** la correspondance d'email
  avec Helloasso lors de la première connexion (création de compte) n'est pas
  une preuve de possession de la boîte mail. Ce risque est accepté : aucune
  vérification d'email, aucun jeton de vérification et aucun mailer ne sont
  implémentés ; le parcours de récupération reste médié par un administrateur.
- **Emails canoniques (D6) :** les emails sont normalisés (`trim` + minuscules via
  le helper partagé `normalize_email` dans `src/api/validation.rs`) à toutes les
  frontières serveur (connexion, rotation de mot de passe, lookup `users`, création
  de compte, requête et comparaison Helloasso, `ADMIN_EMAILS`) et stockés sous cette
  forme dans `users.email`. La migration `0002` normalise les lignes historiques
  en place et pose un index unique sur `lower(email)` : la connexion avec des
  majuscules ou des espaces de bord fonctionne et deux variantes de casse d'une même
  adresse ne peuvent pas créer deux comptes. Le formulaire de connexion en miroir
  nettoie aussi l'email côté client pour l'ergonomie (le serveur reste autoritaire).

### Production et déploiement (D9)

L'image de production est publiée par la CI sous un tag immuable
`$CI_COMMIT_SHORT_SHA` (et un alias `latest` de commodité). `compose-infra.yaml`
exige la variable `IMAGE_TAG` (syntaxe `:?`) et ne référence jamais `:latest` :
un `IMAGE_TAG` absent ou vide fait échouer `docker compose config`. Le job CI
`deploy` de la branche par défaut synchronise `compose-infra.yaml` et
`scripts/deploy-infra.sh` sur l'hôte Traefik de l'école puis exécute le script
par SSH avec `IMAGE_TAG="$CI_COMMIT_SHORT_SHA"`. Le script refuse toute valeur
non hexadécimale de 7 à 40 caractères (`latest` inclus), puis lance
`docker compose -f compose-infra.yaml pull` et `up -d --force-recreate`. Le
rollback se fait en relançant le même script avec le SHA précédent. Variables
CI/CD protégées attendues : `DEPLOY_HOST`, `DEPLOY_USER`,
`DEPLOY_SSH_PRIVATE_KEY`, `DEPLOY_SSH_KNOWN_HOSTS` (empreinte d'hôte
épinglée, vérifiée avec `StrictHostKeyChecking=yes`) (et éventuellement
`DEPLOY_DIR`, défaut `/opt/leaderboule`). L'hôte fournit `HOST`, `POSTGRES_USER`,
`POSTGRES_PASSWORD`, `POSTGRES_DB`, `POSTGRES_HOST` (ainsi qu'éventuellement
`ADMIN_EMAILS`, `HELLOASSO_*` et `DB_*`) ; `compose-infra.yaml` en dérive
`PUBLIC_ORIGIN=https://${HOST}` et fixe `TZ=Europe/Paris`. Le job CI `deploy`
injecte `IMAGE_TAG="$CI_COMMIT_SHORT_SHA"` dans la commande distante. Les tags
SHA publiés ne doivent jamais être écrasés ni supprimés afin de garder les
rollbacks déterministes.

Le conteneur de production tourne en lecture seule (`read_only: true`),
`cap_drop: ALL`, `no-new-privileges:true`, avec limites CPU/mémoire et un
healthcheck `curl -fsS http://localhost:8080/healthz`. L'image runtime installe
`curl` et affirme la présence de `public/landing.html`, `public/style.css` et
`public/theme-init.js` ; les images de base et `cargo-binstall` sont épinglés
(by digest / version + SHA-256). HSTS (`Strict-Transport-Security`) doit être
configuré au niveau de Traefik, où TLS est terminé ; l'application ne l'émet
pas elle-même.

### Développement

- Installe le langage [Rust](https://rust-lang.org/tools/install/)
- Installe [Docker](https://docs.docker.com/engine/install/) ou Podman
- Installe [Dioxus](https://dioxuslabs.com/learn/0.7/getting_started/)

- Copie `.env.example` vers `.env` (Docker Compose exige `POSTGRES_PASSWORD`), puis lance PostgreSQL :
```bash
docker compose up -d postgres
# ou, avec Podman
podman-compose up -d postgres
```

- Lance l'application
```bash
dx serve
dx serve --addr 0.0.0.0 # Pour exposer sur le réseau local
dx serve --release # Pour maximum de perfs
```

Les données sont conservées dans le volume Docker `postgres_data`.

### Avec Docker / Podman

```bash
docker compose up --build
# ou
podman-compose up --build --force-recreate
```

L'application est disponible sur `http://localhost:8080` et PostgreSQL sur
`localhost:5432` (port lié à `127.0.0.1` uniquement). L'image expose un
`HEALTHCHECK` qui interroge `/healthz` (disponibilité de la base après
migrations) ; les en-têtes de sécurité (CSP compatible WASM, `nosniff`,
`Referrer-Policy`, `Permissions-Policy`, `frame-ancestors 'none'`) sont appliqués
à toutes les réponses, et le thème initial est chargé via `/theme-init.js`.

> `podman-compose` ne recrée pas un conteneur quand seule l'image est
> reconstruite : il compare la configuration du service, pas l'identifiant de
> l'image. Utilisez donc `--force-recreate` après une reconstruction, ou
> `podman-compose down` suivi de `podman-compose up --build`.

Les ports exposés sur la machine hôte sont configurables, ce qui est pratique
si `dx serve` ou une autre instance PostgreSQL tourne déjà :

```bash
APP_PORT=8081 POSTGRES_PORT=5433 podman-compose up --build
```

Il faut alors adapter `DATABASE_URL` pour `dx serve` :

```bash
DATABASE_URL="postgres://leaderboule:leaderboule@127.0.0.1:5433/leaderboule" dx serve
```

## Fonctionnalités
- [x] Documentation
- [x] Page de Classement
  - [x] Trier par différents critères
  - [x] Chercher un utilisateur
- [x] Enregistrer une partie
- [x] Historique des parties
- [x] Page de Compte
  - [x] Statistiques
  - [x] Déconnexion
  - [x] Changer le nom d'utilisateur
  - [x] Changer le mot de passe
- [x] Authentification
  - [x] Compte utilisateur
  - [x] Mot de passe (plutôt sécurisé)
  - [x] Sessions enregistrées sur le navigateur
  - [x] Intégration avec Helloasso
- [x] Système d'Elo custom pour la pétanque (voir [ELO_SYSTEM.md](ELO_SYSTEM.md))
  - [x] Prise en compte de l'écart au score et des parties terminées
  - [x] Gestion des équipes de 1 à 6 joueurs et de l'hétérogénéité
  - [x] Placement dynamique des nouveaux joueurs
- [x] Modération et administration
  - [x] Rôles `user` / `admin` (override runtime via `ADMIN_EMAILS`, jamais persisté)
  - [x] Recherche et inspection des comptes
  - [x] Édition de l'Elo et des compteurs avec validation
  - [x] Changement forcé / assainissement du nom d'utilisateur
  - [x] Réinitialisation du mot de passe d'un utilisateur (mot de passe temporaire à changement forcé)
  - [x] Suspension, bannissement, promotion / rétrogradation
  - [x] Journal d'audit et historique d'activité
  - [x] Correction et suppression de parties avec recalcul des effets

## Restant à faire
- [ ] Système de trophés
- [ ] Changer le logo

Compter le nombre de lignes de code (j'aime bien faire ça)

`wc -l src/client/* src/api/* src/server/* src/server/entities/* assets/style/* src/main.rs migrations/*.sql`
