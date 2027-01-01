#!/usr/bin/env bash
# Déploiement/rollback de production (D9) : exécuté sur l'hôte Traefik de
# l'école avec IMAGE_TAG fixé au SHA court du commit publié.
set -euo pipefail

if [[ ! "${IMAGE_TAG:-}" =~ ^[0-9a-f]{7,40}$ ]]; then
  echo "IMAGE_TAG invalide : un SHA de commit (7 à 40 caractères hexadécimaux) est requis, 'latest' et les autres valeurs sont refusés." >&2
  exit 1
fi

export IMAGE_TAG

cd "$(dirname "$0")/.."
docker compose -f compose-infra.yaml pull
docker compose -f compose-infra.yaml up -d --force-recreate
