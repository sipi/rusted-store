#!/usr/bin/env bash
# Campagne de mutations de l'inférence.
#
# Chaque mutation altère délibérément une table de règles ou un morceau de code de
# l'inférence (voir crates/rusted-inference/src/mutation.rs). Pour chacune, les tests
# sont rejoués jusqu'au premier échec : une mutation qu'aucun test ne fait échouer est
# « survivante » — soit elle ne change rien d'observable, soit un test manque.
#
# Usage : scripts/inference-mutations.sh [--filter <texte>] [--report <fichier>]
#
# Code de retour : 0 si toutes les mutations sont détectées, 1 s'il y a des survivantes,
# 2 si la campagne n'a pas pu avoir lieu.

set -u
cd "$(dirname "$0")/.."
export PATH="$HOME/.local/rust/bin:$PATH"

filter=""
report=""
while [ $# -gt 0 ]; do
    case "$1" in
        --filter) filter="$2"; shift 2 ;;
        --report) report="$2"; shift 2 ;;
        *) echo "option inconnue : $1" >&2; exit 2 ;;
    esac
done

features="--features rusted-inference/mutation"
echo "construction des tests avec la fonctionnalité « mutation »…" >&2
build=$(cargo test --workspace $features --no-run --message-format=json 2>/dev/null) || {
    echo "la construction des tests a échoué" >&2
    exit 2
}

# Exécutables de test, par nom de cible.
executable() {
    printf '%s\n' "$build" | python3 -c '
import json, sys
wanted, kind = sys.argv[1], sys.argv[2]
for line in sys.stdin:
    try:
        message = json.loads(line)
    except ValueError:
        continue
    target = message.get("target", {})
    if message.get("executable") and target.get("name") == wanted and kind in target.get("kind", []):
        print(message["executable"])
        break
' "$1" "$2"
}

unit=$(executable rusted_inference lib)
properties=$(executable properties test)
w3c=$(executable w3c test)
checks=$(executable inference_checks test)
scenarios=$(executable store test)
server=$(executable server test)
cli=$(executable cli test)
for binary in "$unit" "$properties" "$w3c" "$checks" "$scenarios" "$server" "$cli"; do
    if [ -z "$binary" ] || [ ! -x "$binary" ]; then
        echo "exécutable de test introuvable" >&2
        exit 2
    fi
done

catalogue=$(cargo run -q -p rusted-inference $features --example mutations) || exit 2

# Les batteries, de la plus rapide à la plus lente : nom, puis commande.
run_batteries() {
    "$unit" -q >/dev/null 2>&1 || { echo "tests unitaires"; return; }
    "$w3c" -q >/dev/null 2>&1 || { echo "suites du W3C"; return; }
    RUSTED_INFERENCE_CASES=40 timeout 300 "$properties" -q >/dev/null 2>&1 || { echo "propriétés"; return; }
    timeout 300 "$scenarios" -q inference >/dev/null 2>&1 || { echo "scénarios"; return; }
    RUSTED_INFERENCE_CASES=20 timeout 300 "$checks" -q >/dev/null 2>&1 || { echo "contrôles croisés"; return; }
    timeout 300 "$server" -q entailment >/dev/null 2>&1 || { echo "serveur"; return; }
    timeout 300 "$cli" -q entailment >/dev/null 2>&1 || { echo "ligne de commande"; return; }
    echo ""
}

# Sans mutation, tout doit passer : sinon la campagne ne prouve rien.
killer=$(run_batteries)
if [ -n "$killer" ]; then
    echo "sans mutation, la batterie « $killer » échoue déjà" >&2
    exit 2
fi

total=0
survivors=0
lines=""
while IFS= read -r mutation; do
    [ -z "$mutation" ] && continue
    case "$mutation" in *"$filter"*) ;; *) continue ;; esac
    total=$((total + 1))
    killer=$(RUSTED_INFERENCE_MUTATION="$mutation" run_batteries)
    if [ -z "$killer" ]; then
        survivors=$((survivors + 1))
        killer="SURVIVANTE"
    fi
    printf '%s\t%s\n' "$mutation" "$killer"
    lines="$lines$mutation	$killer
"
done <<EOF_CATALOGUE
$catalogue
EOF_CATALOGUE

echo "$total mutations, $((total - survivors)) détectées, $survivors survivantes" >&2
if [ -n "$report" ]; then
    {
        echo "# Campagne de mutations de l'inférence"
        echo
        echo "$total mutations, $((total - survivors)) détectées, $survivors survivantes."
        echo
        echo "| Mutation | Détectée par |"
        echo "|---|---|"
        printf '%s' "$lines" | awk -F'\t' '{ printf "| `%s` | %s |\n", $1, $2 }'
    } > "$report"
fi
[ "$survivors" -eq 0 ]
