#!/usr/bin/env bash
# -----------------------------------------------------------------------------
# benchmark.sh — banc comparatif : complétude, justesse, performances.
#
# Compare rusted-store, en mode mémoire et en mode disque, à un moteur de référence
# (Oxigraph) sur trois volets :
#   - complétude : suites de tests du W3C et sondes de fonctionnalités ;
#   - justesse   : mêmes données, mêmes requêtes, mêmes mises à jour, résultats comparés ;
#   - performances : chargement, ouverture, mémoire, latences, débit, écritures.
#
#   scripts/benchmark.sh                 passe complète (1 million de triplets, 10 à 20 minutes)
#   scripts/benchmark.sh --quick         passe rapide (100 000 triplets, 1 à 3 minutes)
#   scripts/benchmark.sh --only justesse un seul volet (completude, justesse, performances)
#   scripts/benchmark.sh --help          toutes les options du pilote (bench/run.py)
#
# Le rapport est écrit dans target/banc/resultats/<date>/rapport.md (option --out).
# Méthode, lecture des résultats, ajout de moteurs ou de requêtes : bench/README.md.
#
# Prérequis : cargo, python3 avec venv et pip (essayé avec Python 3.11 seulement, sous
# Linux), et un accès à pypi.org à la première exécution pour installer Oxigraph.
# Variables d'environnement :
#   OXIGRAPH_VERSION   version d'Oxigraph à installer (défaut : 0.5.13) ; « aucune » pour s'en
#                      passer : la justesse ne compare alors que les deux modes de rusted-store
#   BENCH_WORK         dossier de travail (défaut : target/banc)
#   RUSTED_BENCH_DISK_MEMORY
#                      budget mémoire du stockage de rusted-store en mode disque
#                      (défaut : 256M, la valeur par défaut de l'exécutable)
# -----------------------------------------------------------------------------
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="${BENCH_WORK:-$ROOT/target/banc}"
TOOLS="$WORK/outils"
OXIGRAPH_VERSION="${OXIGRAPH_VERSION:-0.5.13}"
cd "$ROOT"

for argument in "$@"; do
  if [[ "$argument" == "--help" || "$argument" == "-h" ]]; then
    sed -n '3,27p' "$0" | sed 's/^# \{0,1\}//'
    echo
    exec python3 "$ROOT/bench/run.py" --help
  fi
done

command -v cargo >/dev/null || { echo "cargo est introuvable (voir scripts/bootstrap-toolchain.sh)" >&2; exit 1; }
command -v python3 >/dev/null || { echo "python3 est introuvable" >&2; exit 1; }

echo "[1/3] Compilation de rusted-store (profil release)…" >&2
cargo build --release --quiet -p rusted-cli -p rusted-testsuite

echo "[2/3] Suites de tests du W3C…" >&2
if [[ ! -d "$ROOT/testsuite-data/rdf-tests" ]]; then
  "$ROOT/scripts/fetch-w3c-tests.sh" >&2 || echo "  suites indisponibles : la conformité W3C ne sera pas mesurée" >&2
fi

echo "[3/3] Moteur de référence : Oxigraph $OXIGRAPH_VERSION…" >&2
if [[ "$OXIGRAPH_VERSION" == "aucune" ]]; then
  echo "  aucun moteur de référence demandé" >&2
elif [[ -x "$TOOLS/bin/oxigraph" ]] && "$TOOLS/bin/oxigraph" --version 2>/dev/null | grep -q " $OXIGRAPH_VERSION\$"; then
  echo "  déjà installé dans $TOOLS" >&2
else
  mkdir -p "$WORK"
  if python3 -m venv "$TOOLS" >/dev/null 2>&1 \
     && "$TOOLS/bin/python" -m pip install --quiet --disable-pip-version-check "oxigraph==$OXIGRAPH_VERSION" >&2; then
    echo "  installé dans $TOOLS" >&2
  else
    echo "  installation impossible (python3 -m venv, ou accès à pypi.org) : le banc se fera sans référence" >&2
  fi
fi

exec python3 "$ROOT/bench/run.py" --work "$WORK" "$@"
