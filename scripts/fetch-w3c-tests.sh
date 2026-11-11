#!/usr/bin/env bash
# Récupère la suite de tests officielle W3C (RDF et SPARQL) à la révision épinglée
# par le référentiel du projet (docs/01-specifications-fonctionnelles.md, § 1.2).
# Les tests ne sont pas versionnés dans ce dépôt (taille, licence) : ils sont
# déposés dans ./testsuite-data/rdf-tests, ignoré par git.
set -euo pipefail
REV="202a74e"
DEST="$(cd "$(dirname "$0")/.." && pwd)/testsuite-data/rdf-tests"
if [[ -d "$DEST/.git" ]]; then
  echo "Suite déjà présente : $DEST ($(git -C "$DEST" rev-parse --short HEAD))"
  exit 0
fi
mkdir -p "$(dirname "$DEST")"
git clone --quiet https://github.com/w3c/rdf-tests "$DEST"
git -C "$DEST" checkout --quiet "$REV" 2>/dev/null || {
  echo "Révision $REV introuvable : utilisation de la tête de branche." >&2
}
echo "Suite W3C installée : $DEST ($(git -C "$DEST" rev-parse --short HEAD))"
