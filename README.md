# Leaderboule (Petanqu'INSA)

Classement et système d'Elo pour le club de pétanque de l'INSA de Lyon.

Application web full-stack écrite en Rust avec **Dioxus 0.7**, **SeaORM 2** et
**PostgreSQL 17**.

## Table des matières

- [Fonctionnalités](#fonctionnalités)
- [Stack technique](#stack-technique)
- [Démarrage rapide](#démarrage-rapide)
- [Configuration](#configuration)
- [Développement](#développement)
- [Tests et CI](#tests-et-ci)
- [Base de données et migrations](#base-de-données-et-migrations)
- [Sécurité et exploitation](#sécurité-et-exploitation)
- [Déploiement en production](#déploiement-en-production)
- [Feuille de route](#feuille-de-route)
- [Documentation](#documentation)

## Fonctionnalités

- **Classement Elo** : classement triable et recherche de joueurs.
- **Profils publics** : page profil avec statistiques et historique des
  parties, option pour masquer son historique aux autres joueurs.
- **Parties** : enregistrement et historique des parties.
- **Compte utilisateur** : statistiques, visibilité de l'historique, changement
  de nom d'utilisateur et de mot de passe, déconnexion.
- **Authentification** : comptes utilisateurs, mots de passe Argon2, sessions
  navigateur et intégration Helloasso.
- **Modération et administration** :
  - rôles `user` / `admin` (avec override runtime via `ADMIN_EMAILS`) ;
  - recherche et inspection des comptes ;
  - édition de l'Elo et des compteurs avec validation ;
  - changement forcé / assainissement du nom d'utilisateur ;
  - réinitialisation d'un mot de passe (mot de passe temporaire à changement
    forcé) ;
  - suspension, bannissement, promotion et rétrogradation ;
  - journal d'audit et historique d'activité ;
  - correction et suppression de parties avec recalcul des effets.
- **Système d'Elo custom pour la pétanque** :
  - prise en compte de l'écart au score et des parties terminées ;
  - gestion des équipes de 1 à 6 joueurs et de l'hétérogénéité ;
  - placement dynamique des nouveaux joueurs.

  Voir [ELO_SYSTEM.md](ELO_SYSTEM.md) pour les détails.

## Stack technique

| Composant | Technologie |
|---|---|
| Langage | Rust |
| Framework full-stack | [Dioxus 0.7](https://dioxuslabs.com/) (serveur Axum + client WASM) |
| ORM | [SeaORM 2](https://www.sea-ql.org/SeaORM/) |
| Base de données | PostgreSQL 17 |
| Hachage des mots de passe | Argon2 |
| Déploiement | Docker, Docker Compose, Traefik |
| CI/CD | GitLab CI |

## Démarrage rapide

### Prérequis

- [Rust](https://rust-lang.org/tools/install/) et la cible WASM :
  ```bash
  rustup target add wasm32-unknown-unknown
  ```
- [Docker](https://docs.docker.com/engine/install/) ou Podman
- [Dioxus CLI 0.7.10](https://dioxuslabs.com/learn/0.7/getting_started/)

### Lancer en local

```bash
# 1. Créer la configuration locale
cp .env.example .env
# Docker Compose exige POSTGRES_PASSWORD ; adaptez aussi les autres valeurs si besoin.

# 2. Démarrer PostgreSQL
docker compose up -d postgres
# ou avec Podman :
podman-compose up -d postgres

# 3. Lancer l'application
dx serve
```

L'application est disponible sur <http://localhost:8080>. Les données sont
conservées dans le volume Docker `postgres_data`.

Options utiles :

```bash
dx serve --addr 0.0.0.0   # Exposer sur le réseau local
dx serve --release        # Meilleures performances
```

### Avec Docker Compose

```bash
docker compose up --build
# ou avec Podman :
podman-compose up --build --force-recreate
```

L'application est disponible sur <http://localhost:8080> et PostgreSQL sur
`localhost:5432` (lié à `127.0.0.1` uniquement).

> `podman-compose` ne recrée pas un conteneur lorsque seule l'image a été
> reconstruite : il compare la configuration du service, pas l'identifiant de
> l'image. Utilisez donc `--force-recreate` après une reconstruction, ou
> `podman-compose down` suivi de `podman-compose up --build`.

Les ports exposés sur la machine hôte sont configurables :

```bash
APP_PORT=8081 POSTGRES_PORT=5433 podman-compose up --build
```

Adaptez alors `DATABASE_URL` pour `dx serve` :

```bash
DATABASE_URL="postgres://leaderboule:leaderboule@127.0.0.1:5433/leaderboule" dx serve
```

## Configuration

Le modèle complet des variables est disponible dans
[`.env.example`](.env.example). Les variables peuvent être placées dans un
fichier `.env` (chargé par l'application) ou fournies par la CI/CD.

### Variables principales

| Variable | Requis | Défaut | Description |
|---|---|---|---|
| `DATABASE_URL` | Oui | — | URL PostgreSQL complète (`postgres://user:password@host:port/database`). |
| `POSTGRES_USER` | Compose | `leaderboule` | Utilisateur PostgreSQL pour Compose. |
| `POSTGRES_PASSWORD` | Compose | — | Mot de passe PostgreSQL, requis par `docker-compose.yml`. |
| `POSTGRES_DB` | Compose | `leaderboule` | Base PostgreSQL pour Compose. |
| `APP_PORT` | Non | `8080` | Port HTTP exposé en développement. |
| `POSTGRES_PORT` | Non | `5432` | Port PostgreSQL exposé en développement. |
| `PUBLIC_ORIGIN` | Oui en production | `http://localhost:8080` en debug | Origine(s) autorisée(s) pour les requêtes mutantes `/api/*`, séparées par des virgules. |
| `HELLOASSO_CLIENT_ID` | Non | vide | Identifiant client de l'API Helloasso. |
| `HELLOASSO_CLIENT_SECRET` | Non | vide | Secret client de l'API Helloasso. |
| `HELLOASSO_SLUG` | Non | vide | Slug de l'organisation Helloasso (ex. `petanqu-insa-club`). |
| `HELLOASSO_FORM_SLUG` | Non | vide | Slug du formulaire d'adhésion en cours (visible dans l'URL Helloasso). |
| `ADMIN_EMAILS` | Non | vide | Emails administrateurs séparés par des virgules, override lu au démarrage. |

### Pool PostgreSQL

Le pool applicatif se configure via les variables suivantes (voir
`.env.example`) :

| Variable | Défaut |
|---|---|
| `DB_MAX_CONNECTIONS` | `10` |
| `DB_MIN_CONNECTIONS` | `1` |
| `DB_CONNECT_TIMEOUT_SECS` | `10` |
| `DB_ACQUIRE_TIMEOUT_SECS` | `10` |
| `DB_IDLE_TIMEOUT_SECS` | `300` |
| `DB_MAX_LIFETIME_SECS` | `1800` |
| `DB_STATEMENT_TIMEOUT_SECS` | `30` |

Les contraintes sont `0 <= min <= max`, `max >= 1` et des délais strictement
positifs. Une valeur invalide bloque le démarrage en citant uniquement le nom
de la variable (jamais sa valeur).

### Comportement au démarrage

Le démarrage est **eager et fail-fast** : la configuration est validée, puis la
base est connectée et migrée avant de servir la moindre requête. Si
`DATABASE_URL` manque, si PostgreSQL est injoignable ou si une migration échoue,
le serveur s'arrête avec un code de sortie non nul et un message clair. Il n'y
a ni initialisation paresseuse à la première requête ni boucle de retry
interne : la politique de redémarrage du conteneur et le healthcheck PostgreSQL
de Compose assurent la reprise.

Les variables **Helloasso** sont optionnelles au démarrage : si elles manquent
ou sont invalides, un avertissement est journalisé (sans secret) et la
connexion d'un email inconnu renvoie une erreur 503 sans faire planter le
serveur.

### `PUBLIC_ORIGIN`

`PUBLIC_ORIGIN` contient une ou plusieurs origines autorisées séparées par des
virgules, normalisées en `(schéma, hôte, port effectif)` avec les ports 80/443
par défaut. Toute requête mutante (`POST`, `PUT`, `PATCH`, `DELETE`) vers
`/api/*` est refusée en 403 avant toute lecture de session ou de base si
`Origin` est absent, invalide ou hors liste, ou si `Host` ne correspond pas à
la même autorité hôte:port.

- **Production** : `PUBLIC_ORIGIN` est requis au démarrage (`compose-infra.yaml`
  le fixe à `https://${HOST}`).
- **Développement** : en build debug, la valeur par défaut est
  `http://localhost:8080` ; `docker-compose.yml` la dérive de `APP_PORT`. Hors
  Compose sur un autre port, définissez par exemple
  `PUBLIC_ORIGIN=http://localhost:8081`.
- **`dx serve`** : le proxy de la CLI Dioxus réécrit l'en-tête `Host` vers
  l'adresse interne du serveur (`IP:PORT`). L'application accepte cette autorité
  uniquement lorsque `DIOXUS_CLI_ENABLED=true` et `DIOXUS_DEVSERVER_PORT` sont
  définis, sans jamais assouplir la validation de production ni l'allowlist
  `PUBLIC_ORIGIN` (qui reste l'origine du navigateur).

Les requêtes `GET` et les assets statiques ne sont pas concernés. Aucun
en-tête CORS n'est ajouté et le cookie de session reste `SameSite=Lax`.

### `ADMIN_EMAILS`

`ADMIN_EMAILS` est un override d'administration **à l'exécution** : la liste
est lue, validée et normalisée une seule fois au démarrage (un redémarrage est
nécessaire pour prendre en compte une modification). Le rôle effectif vaut
`users.role = 'admin'` **ou** appartenance à `ADMIN_EMAILS`, sans jamais
recopier la liste dans `users.role` au démarrage, à la connexion ou à la
création d'un compte.

- Retirer un email révoque l'override aux requêtes suivantes sans écriture en
  base : un compte admin uniquement via la variable redevient un utilisateur
  ordinaire, tandis qu'un compte avec `role = 'admin'` persisté reste
  administrateur jusqu'à sa rétrogradation explicite.
- Tant qu'un email est listé, l'interface et le serveur refusent sa
  rétrogradation et sa sanction ; une fois retiré, les règles ordinaires
  s'appliquent.
- Une entrée malformée bloque le démarrage (code de sortie non nul) sans
  journaliser la valeur brute. Les entrées vides (virgules consécutives ou
  finale) sont ignorées.
- Conservez au moins un administrateur persisté (`users.role = 'admin'`) avant
  de retirer les emails de `ADMIN_EMAILS` : un admin uniquement issu de la
  variable peut rétrograder le dernier admin persisté, ce qui exigerait une
  récupération manuelle en base après redémarrage.

## Développement

### Commandes utiles

```bash
# Serveur de développement (charge .env)
dx serve

# Vérification rapide
cargo check --all-targets
cargo check --target wasm32-unknown-unknown --no-default-features --features web
cargo clippy --all-targets
cargo fmt --all -- --check
cargo test --no-default-features --features server
dx check --web

# Bundle web + serveur complet (valide aussi les assets et le CSS)
dx build --web --release
```

### Tests

Les tests unitaires et les tests d'intégration côté serveur s'exécutent avec :

```bash
cargo test --no-default-features --features server
```

Les tests PostgreSQL utilisent une base dédiée via `TEST_DATABASE_URL` et sont
ignorés proprement lorsqu'elle n'est pas définie. En local :

```bash
# Une seule fois : créer une base de test dédiée (ne jamais utiliser la base de dev)
docker compose exec postgres createdb -U leaderboule leaderboule_test

# Lancer les tests avec la base de test
TEST_DATABASE_URL="postgres://leaderboule:leaderboule@127.0.0.1:5432/leaderboule_test" \
  cargo test --no-default-features --features server
```

Définir `REQUIRE_DB_TESTS=1` fait échouer la suite si aucun test DB n'a été
exécuté (utilisé en CI). Les tests DB créent des schémas éphémères isolés et ne
touchent jamais la base de développement ni l'API Helloasso réelle.

### Structure du projet

```text
src/
├── main.rs           # Point d'entrée serveur (feature "server") et client WASM
├── api/              # Code partagé client/serveur, fonctions #[server], erreurs et validation
├── client/           # Interface Dioxus (pages, composants, thème, modération)
└── server/           # Code serveur uniquement (auth, config, DB, Elo, modération, migrations)
assets/style/main.css # Feuille de style globale
public/               # Page d'accueil statique, fontes, styles et assets publics
migrations/           # Migrations SQL versionnées
scripts/              # Scripts de déploiement
```

## Tests et CI

La CI GitLab s'exécute sur les merge requests et sur la branche par défaut :

- **Sécurité** : `cargo audit`, `trivy config` + SBOM, et scan de l'image sur
  la branche par défaut.
- **Tests** : `cargo check`, vérification WASM, `cargo clippy`,
  `cargo fmt --all -- --check`, tests serveur et `dx check --web`.
- **Tests DB** : service éphémère `postgres:17-alpine` avec
  `REQUIRE_DB_TESTS=1` et garde anti-skip.
- **Build Docker** : build de validation sur MR ; sur la branche par défaut,
  publication de l'image avec un tag immuable `$CI_COMMIT_SHORT_SHA` et un
  alias `latest`.
- **Déploiement** : job SSH `deploy` sur la branche par défaut (voir
  [Déploiement en production](#déploiement-en-production)).

## Base de données et migrations

Le schéma est géré par des **migrations SQL versionnées** dans `migrations/`,
embarquées dans le binaire par `src/server/migrations.rs` et exécutées au
démarrage avant toute requête (D1/D2). Toute évolution du schéma doit être une
migration additive (`0004+`) ; ne modifiez jamais une migration déjà appliquée
et ne réinitialisez pas la base.

Les migrations sont suivies dans la table
`schema_migrations (version, name, checksum, applied_at)` avec des empreintes
SHA-256, sous un verrou consultatif PostgreSQL de session (`pg_advisory_lock`)
pour empêcher deux instances de migrer en même temps. Chaque migration est
appliquée dans sa propre transaction avec son enregistrement ; les checksums
des migrations déjà appliquées sont revérifiés et toute divergence (ou version
inconnue / trou dans la séquence) bloque le démarrage.

### Comportement selon l'état de la base

- **Base neuve** : `0001_baseline.sql` est appliquée transactionnellement, puis
  les migrations suivantes (`0002_integrity_and_indexes.sql`,
  `0003_game_history_visibility.sql`, …).
- **Base existante peuplée sans `schema_migrations`** : en une seule
  transaction, le serveur ajoute de façon idempotente
  `user_creds.must_change_password` si absente, vérifie que le schéma baseline
  est conforme (tables, colonnes, types, colonnes générées
  `games_lost`/`win_ratio`, défaut de `must_change_password` et déclencheur
  `users_sync_best_elo`), puis marque `0001_baseline` comme appliquée **sans
  rejouer son DDL** et sans jamais réinitialiser la base. Les migrations en
  attente sont ensuite appliquées normalement.
- **`0002_integrity_and_indexes.sql` (D6 et index)** : vérifie d'abord l'absence
  de collision `lower(btrim(email))` (sinon rollback complet de `0002` sans
  fusion ni suppression de compte, à corriger manuellement puis à redémarrer),
  normalise les emails existants en minuscules sans espaces de bord en
  conservant les identifiants et relations, crée l'index unique
  `users_email_lower_unique_idx` sur `(lower(email))` (en conservant
  `users_email_unique`) ainsi que les index d'ordre
  `users(member_since DESC, username ASC)` et `games(played_at DESC, id DESC)`.
- **`0003_game_history_visibility.sql` (visibilité des parties)** : ajoute
  `users.show_game_history BOOLEAN NOT NULL DEFAULT TRUE`. Par défaut, les
  autres joueurs peuvent consulter l'historique du joueur ; il peut le masquer
  depuis `/account` (le joueur continue de voir ses propres parties).
- **`0004_activity_logs_visibility_kind.sql` (journal d'activité)** : étend la
  contrainte `activity_logs_kind_valid` pour autoriser le type
  `game_history_visibility_changed` émis lors du changement de visibilité de
  l'historique.

### Règles opérateur

- Ne jamais modifier un fichier de migration déjà appliqué : ajouter une
  nouvelle migration `NNNN_description.sql` et l'enregistrer dans `MIGRATIONS`
  (`src/server/migrations.rs`).
- Avant le premier déploiement de D1 en production, prendre et vérifier un
  `pg_dump` de production, puis répéter le marquage baseline sur un clone du
  schéma de production.
- Les migrations D1 utilisent une connexion dédiée (`max_connections(1)`, sans
  `statement_timeout`) refermée à la fin du passage, qui libère le verrou de
  session même en cas d'erreur.

### Données et colonnes particulières

- `games_lost` et `win_ratio` sont des colonnes générées PostgreSQL ;
  `best_elo` est maintenu par un déclencheur. Ne les écrivez pas via SeaORM,
  sauf la mise à jour explicite de `best_elo` par la modération (le déclencheur
  garantit toujours `GREATEST(best_elo, elo)`).
- Les emails sont canoniques (D6) : normalisés (`trim` + minuscules via
  `normalize_email` dans `src/api/validation.rs`) à toutes les frontières
  serveur (connexion, rotation de mot de passe, lookup `users`, création de
  compte, requêtes/comparaisons Helloasso, `ADMIN_EMAILS`) et stockés sous
  cette forme dans `users.email`. La migration `0002` normalise les lignes
  historiques en place et pose un index unique sur `lower(email)`. Le
  formulaire de connexion nettoie aussi l'email côté client pour l'ergonomie
  (le serveur reste autoritaire).

## Sécurité et exploitation

### Topologie et validation des requêtes

- **Instance unique derrière Traefik** : un seul conteneur derrière Traefik qui
  termine TLS ; aucun état partagé (limiteur, sessions collantes, coordination
  multi-réplicas) n'est requis. Les en-têtes `X-Forwarded-*` ne sont jamais
  utilisés pour les décisions de sécurité : la validation s'appuie sur les
  en-têtes publics `Host` et `Origin` conservés par Traefik.
- **Validation `Origin`/`Host` (D7)** : voir [`PUBLIC_ORIGIN`](#public_origin).
- **En-têtes de sécurité** : middleware appliqué à toutes les routes avec CSP
  compatible WASM (`script-src 'self' 'unsafe-inline' 'wasm-unsafe-eval'`),
  `X-Content-Type-Options: nosniff`, `Referrer-Policy`, `Permissions-Policy` et
  `X-Frame-Options` (`frame-ancestors 'none'`). HSTS
  (`Strict-Transport-Security`) doit être configuré au niveau de Traefik, où
  TLS est terminé.
- **Readiness** : `/healthz` vérifie la connexion à la base initialisée après
  migrations.

### Mots de passe et sessions

- Longueur maximale de **128 caractères** validée avant le hachage Argon2
  (exécuté dans `spawn_blocking`).
- Le changement de mot de passe révoque les autres sessions de l'utilisateur
  tout en conservant la session courante.
- La déconnexion efface le cookie même si la suppression de la session en base
  échoue ou si elle est absente.
- Les sessions expirées sont supprimées à leur présentation et par une tâche
  périodique lancée au démarrage (toutes les heures), sans faire échouer le
  serveur si la base est momentanément indisponible.
- Un compte sans `user_creds` ne peut pas s'attribuer de mot de passe :
  seule une réinitialisation administrateur le débloque.

### Réinitialisation et changement forcé (D4)

Une réinitialisation administrateur génère un mot de passe temporaire aléatoire
à forte entropie (64 caractères hexadécimaux), remplace ou crée les
identifiants avec `must_change_password = true`, révoque toutes les sessions de
la cible et n'affiche le mot de passe en clair qu'une seule fois à
l'administrateur. Ce mot de passe temporaire ne crée aucune session normale :
la connexion renvoie un état « changement de mot de passe requis » et
l'utilisateur doit définir un mot de passe définitif (différent du temporaire)
avant d'obtenir sa session.

**Risque résiduel de première connexion** : la correspondance d'email avec
Helloasso lors de la première connexion (création de compte) n'est pas une
preuve de possession de la boîte mail. Ce risque est accepté : aucune
vérification d'email, aucun jeton de vérification et aucun mailer ne sont
implémentés ; le parcours de récupération reste médié par un administrateur.

### Limitation de débit (D7)

L'application n'intègre **pas de limitation de débit** : ni limiteur par
IP/compte, ni verrouillage après échecs, ni backoff, ni limitation Traefik
dans ce dépôt, et aucune configuration de limitation n'est exposée. La
connexion, le changement de mot de passe, la réinitialisation administrateur,
la rotation forcée du premier mot de passe, le changement de nom d'utilisateur
et les appels Helloasso pour les emails inconnus restent donc non limités côté
application. C'est un risque résiduel accepté pour ce déploiement à instance
unique derrière Traefik. Contrôles compensatoires : Argon2 dans
`spawn_blocking`, longueur maximale du mot de passe avant hachage, mot de passe
temporaire à forte entropie à usage unique (D4), override admin (D5) et emails
canoniques (D6). En cas d'abus concret, ajoutez une limitation de débit en
amont (Traefik/edge) sans modifier le schéma ni le contrat applicatif.

## Déploiement en production

### Image et compose de production

L'image de production est publiée par la CI sous un tag immuable
`$CI_COMMIT_SHORT_SHA` (et un alias `latest` de commodité). Les tags SHA
publiés ne doivent jamais être écrasés ni supprimés afin de garder les
rollbacks déterministes.

`compose-infra.yaml` exige `IMAGE_TAG` (syntaxe `:?`) et `HOST`, ne référence
jamais `:latest` (un `IMAGE_TAG` absent ou vide fait échouer
`docker compose config`), dérive `PUBLIC_ORIGIN=https://${HOST}` et fixe
`TZ=Europe/Paris`. Le conteneur tourne en lecture seule (`read_only: true`),
avec `cap_drop: ALL`, `no-new-privileges:true`, `tmpfs: /tmp`, des limites
CPU/mémoire (1 CPU, 512 Mo) et un healthcheck
`curl -fsS http://localhost:8080/healthz`.

L'image runtime installe `curl` et vérifie à la construction la présence de
`public/landing.html`, `public/style.css` et `public/theme-init.js`. Les images
de base et `cargo-binstall` sont épinglés (digest / version + SHA-256).

### Déploiement et rollback

Le job CI `deploy` de la branche par défaut synchronise `compose-infra.yaml` et
`scripts/deploy-infra.sh` sur l'hôte Traefik de l'école, puis exécute le script
par SSH avec `IMAGE_TAG="$CI_COMMIT_SHORT_SHA"`. Le script refuse toute valeur
non hexadécimale de 7 à 40 caractères (`latest` inclus), puis lance
`docker compose -f compose-infra.yaml pull` et
`up -d --force-recreate`.

Pour un **rollback**, relancez le même script avec le SHA précédent.

### Variables CI/CD et hôte

Variables CI/CD protégées attendues :

| Variable | Description |
|---|---|
| `DEPLOY_HOST` | Hôte SSH de déploiement. |
| `DEPLOY_USER` | Utilisateur SSH. |
| `DEPLOY_SSH_PRIVATE_KEY` | Clé privée de déploiement. |
| `DEPLOY_SSH_KNOWN_HOSTS` | Empreinte d'hôte épinglée, vérifiée avec `StrictHostKeyChecking=yes`. |
| `DEPLOY_DIR` | Optionnel, répertoire de déploiement (`/opt/leaderboule` par défaut). |

L'hôte fournit `HOST`, `POSTGRES_USER`, `POSTGRES_PASSWORD`, `POSTGRES_DB` et
`POSTGRES_HOST` (ainsi qu'éventuellement `ADMIN_EMAILS`, `HELLOASSO_*` et
`DB_*`). `compose-infra.yaml` nécessite les réseaux externes
`traefik-network` et `postgres-network`.

## Feuille de route

- [ ] Système de trophées
- [ ] Changer le logo

## Documentation

- [ELO_SYSTEM.md](ELO_SYSTEM.md) — spécification du système d'Elo pétanque.
- [AGENTS.md](AGENTS.md) — conventions internes, architecture et détails
  d'exploitation pour les contributeurs.
- [`.env.example`](.env.example) — référence complète des variables
  d'environnement.
- `migrations/` — migrations SQL versionnées.

---

Compter le nombre de lignes de code (j'aime bien faire ça) :

```bash
wc -l src/client/* src/api/* src/server/* src/server/entities/* assets/style/* src/main.rs migrations/*.sql
```
