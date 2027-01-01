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

Le schéma est créé automatiquement au démarrage du serveur
(voir `src/init.sql` et `src/server/db.rs`). Les bases existantes reçoivent au
même moment la colonne additive `user_creds.must_change_password` si elle leur
manque. `DATABASE_URL` est obligatoire : si elle manque ou si PostgreSQL est
injoignable, le serveur s'arrête avec un message clair avant de servir la
moindre requête. Les variables Helloasso sont optionnelles au démarrage : si
elles manquent, un avertissement est journalisé et la connexion d'un email
inconnu échoue proprement (503) sans faire planter le serveur.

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
  limiteur par IP/compte, ni verrouillage après échecs, ni limitation Traefik
  dans ce dépôt. La connexion, le changement de mot de passe et les appels
  Helloasso pour les emails inconnus restent donc non limités côté
  application : c'est un risque résiduel accepté pour ce déploiement à instance
  unique derrière Traefik. En cas d'abus concret, ajoutez une limitation de
  débit en amont (Traefik/edge) sans modifier le schéma ni le contrat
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
  `PUBLIC_ORIGIN=http://localhost:8081`. Les requêtes `GET` et les assets
  statiques ne sont pas concernés ; aucun en-tête CORS n'est ajouté et le
  cookie de session reste `SameSite=Lax`.
- **Mots de passe et sessions :** longueur maximale de 128 caractères validée
  avant le hachage Argon2 ; le changement de mot de passe révoque les autres
  sessions de l'utilisateur tout en conservant la session courante ; la
  déconnexion efface le cookie même si la suppression de la session en base
  échoue ou si elle est absente.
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
`localhost:5432`.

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

`wc -l src/client/* src/api/* src/server/* src/server/entities/* assets/style/* src/main.rs src/init.sql`
