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
# Une batterie qui ne rend pas son verdict dans le délai imparti n'a rien prouvé : un
# blocage n'est pas compté comme une détection, la campagne s'interrompt.
#
# Code de retour : 0 si toutes les mutations sont détectées, 1 s'il y a des survivantes,
# 2 si la campagne n'a pas pu avoir lieu ou n'a pas pu conclure.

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
junction_unit=$(executable rusted_sparql lib)
junction=$(executable entailment test)
properties=$(executable properties test)
w3c=$(executable w3c test)
checks=$(executable inference_checks test)
store_unit=$(executable rusted_store lib)
scenarios=$(executable store test)
scenarios_on_disk=$(executable store_on_disk test)
server=$(executable server test)
cli=$(executable cli test)
for binary in "$unit" "$junction_unit" "$junction" "$properties" "$w3c" "$checks" "$store_unit" "$scenarios" "$scenarios_on_disk" "$server" "$cli"; do
    if [ -z "$binary" ] || [ ! -x "$binary" ]; then
        echo "exécutable de test introuvable" >&2
        exit 2
    fi
done

catalogue=$(cargo run -q -p rusted-inference $features --example mutations) || exit 2

# Délai accordé à une batterie, en secondes ; la plus longue dure quelques secondes.
delay=300
stalled="DÉLAI DÉPASSÉ"

# Exécute une batterie : nom, puis commande. En cas d'échec, écrit le nom de la batterie,
# précédé de « $stalled » si elle n'a pas rendu de verdict dans le délai.
battery() {
    local name=$1 status
    shift
    timeout -k 10 "$delay" "$@" >/dev/null 2>&1
    status=$?
    [ "$status" -eq 0 ] && return 0
    case "$status" in
        124 | 137) echo "$stalled : $name" ;;
        *) echo "$name" ;;
    esac
    return 1
}

# Les batteries, de la plus rapide à la plus lente ; écrit le nom de la première qui échoue.
run_batteries() {
    battery "tests unitaires" "$unit" -q || return
    battery "jonction SPARQL" "$junction_unit" -q entailment:: || return
    RUSTED_INFERENCE_CASES=20 battery "jonction SPARQL" "$junction" -q || return
    battery "suites du W3C" "$w3c" -q || return
    RUSTED_INFERENCE_CASES=40 battery "propriétés" "$properties" -q || return
    battery "dépôt des fermetures" "$store_unit" -q || return
    battery "scénarios" "$scenarios" -q inference || return
    RUSTED_INFERENCE_CASES=20 battery "contrôles croisés" "$checks" -q || return
    battery "serveur" "$server" -q entailment || return
    battery "ligne de commande" "$cli" -q entailment || return
    # Les mêmes scénarios, en mode disque : là seulement une lecture peut échouer.
    battery "scénarios (mode disque)" "$scenarios_on_disk" -q inference || return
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
    case "$killer" in
        "$stalled"*)
            echo "mutation $mutation — $killer (${delay} s) : campagne interrompue, rien n'est prouvé pour elle" >&2
            exit 2
            ;;
    esac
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
        # Une barre verticale dans un nom (triplets d'amorce) est échappée : elle fermerait la cellule.
        printf '%s' "$lines" | sed 's/|/\\|/g' | awk -F'\t' '{ printf "| `%s` | %s |\n", $1, $2 }'
    } > "$report"
fi
[ "$survivors" -eq 0 ]
