# rusted-store

Magasin de quads **RDF 1.2**, interrogeable en **SPARQL 1.2**, écrit en Rust — sans aucune dépendance
externe : tout le code exécuté, des analyseurs au serveur HTTP, est dans ce dépôt.

- Modèle RDF 1.2 complet : termes-triplets, triplets réifiés, annotations, direction de base des littéraux.
- Lecture de N-Triples, N-Quads, Turtle, TriG et RDF/XML ; écriture de N-Triples, N-Quads, Turtle et TriG.
- SPARQL 1.2 : requêtes, mises à jour, chemins de propriétés, agrégats, sous-requêtes, `SERVICE`.
- **Inférence**, sur option : RDF, RDFS (la sémantique du W3C), ρdf (RDFS minimal) et les types de données
  XSD, exposés aux requêtes selon *SPARQL 1.1 Entailment Regimes*. Les triplets déduits ne font pas partie
  des données : ils sont tenus à jour en mémoire et, dans un magasin durable, sauvegardés à côté d'elles.
- Deux modes de stockage, tous deux durables (journal des transactions, reprise après arrêt brutal) :
  **en mémoire**, le plus rapide, pour des données qui tiennent en mémoire vive ; **sur disque**, où les
  données sont dans des fichiers lus à la demande et la mémoire du stockage **bornée par un budget**, quelle
  que soit la taille du jeu de données. Lectures sur instantané, sans verrou ; écritures atomiques.
- Serveur HTTP : SPARQL Protocol, Graph Store Protocol, description de service.
- Une bibliothèque (`rusted-store`), un exécutable (`rusted`).

## État

| | |
|---|---|
| Conformité | **2800 tests W3C réussis sur 2800 exécutés** (RDF 1.1 et 1.2 — syntaxe et sémantique —, SPARQL 1.0, 1.1 et 1.2, régimes d'inférence RDF, RDFS et D, protocoles HTTP), dans chacun des deux modes de stockage ; 30 tests ignorés : ils demandent un régime OWL ou RIF. Détail et tolérances du harnais : [`docs/conformite.md`](docs/conformite.md). |
| Performances | Sur 2 cœurs virtuels : chargement à plus d'un million de triplets par seconde, requête ponctuelle en 15 µs, 72 octets d'index par triplet. Sept objectifs sur huit atteints ; la réouverture d'un magasin durable est plus lente que visé. Mesures : [`docs/performances.md`](docs/performances.md). |
| Mode disque | Mémoire tenue sous la borne annoncée dans toutes les phases mesurées : sous un budget de 16 Mio et 227 Mio de fichiers, 26 Mio résidents après le corpus de requêtes du banc, 31 Mio au plus haut sous 16 clients. À 10 millions de triplets sous 256 Mio : chargement à 343 000 triplets par seconde, ouverture en moins d'une milliseconde, 84 octets par triplet sur disque. Onze objectifs sur douze atteints : **la requête ponctuelle coûte 1,5 fois celle du mode mémoire quand les données tiennent dans le cache, 5 à 7 fois quand elles n'y tiennent pas** (visé : 3 fois au plus). Le mode mémoire a gardé ses performances à quelques pour cent près : requêtes ponctuelles plus lentes de 3 % environ ; parcours brut de l'index mesuré de 2 à 7 % plus lent sur une machine, sans écart sur une autre. Aucune mesure n'a sollicité un vrai disque. État et mesures : [`docs/disque/05-planification.md`](docs/disque/05-planification.md). |
| Inférence | Les triplets déduits de chaque graphe interrogé sont calculés à la première requête, gardés en mémoire, puis **tenus à jour** à partir de ce que chaque écriture change — première étape de la version optimisée — et, dans un magasin durable, **sauvegardés** puis relus au redémarrage — deuxième étape. Au choix de l'exploitant, un **moteur arrière** — troisième étape — n'en garde aucun et prouve à la demande ceux qu'un motif demande. La version **simple**, qui les recalcule par un point fixe naïf après chaque écriture, reste disponible : c'est le moteur de référence, auquel les deux autres sont comparés. Sur un jeu de type LUBM de 2,6 millions de triplets, sous `rdfs` : 1,8 million de triplets déduits, calculés en 5,7 s (18 s pour la version simple) ; ensuite, la requête qui suit l'écriture de quelques triplets répond en 10 ms au lieu de 18 s, celle qui suit le retrait de 30 000 triplets en 1,3 s ; un serveur en mode disque tué puis relancé répond à sa première requête sous inférence 0,35 s après son lancement, au lieu de 9 s. Sous le moteur arrière, sans rien calculer d'avance ni rien garder, une commande `rusted query` y répond en 0,6 à 1,4 s, magasin ouvert compris ; un serveur sert chaque requête du jeu en 1,2 à 10,7 fois le temps que prend la fermeture acquise, et les questions qui demandent tous les triplets déduits en 5,5 s. Vérifiée par les 117 tests d'inférence du W3C, par un contrôle des fermetures contre les conditions sémantiques de la norme, par un second calcul confié au moteur SPARQL, par la comparaison des moteurs au fil d'écritures tirées au sort, par celle d'un magasin rouvert sans cesse et d'un magasin qui recalcule tout, et par 281 mutations, toutes détectées. Conception, limites et mesures : [`docs/inference/`](docs/inference/01-specifications-fonctionnelles.md). |
| Tests | 591 tests (`cargo test --workspace`), dont des tests d'entrées hostiles, de plafond de mémoire, de reprise après incident et d'erreurs d'écriture ; les scénarios d'intégration sont joués dans les deux modes de stockage, et le mode disque est éprouvé dans un processus confiné à 32 Mio. Tests et suites du W3C sont rejoués à chaque pull request par l'[intégration continue](#intégration-continue). |
| Comparaison | Face à [Oxigraph](https://github.com/oxigraph/oxigraph) 0.5.13, sur les mêmes données : mêmes réponses à 221 requêtes écrites, 3 000 requêtes et 600 mises à jour aléatoires ; 278 sondes de fonctionnalités réussies sur 285 (Oxigraph : 277). Sur un million de quads, latences médianes de 70 requêtes 3,5 fois (Oxigraph en mémoire) à 7,7 fois (sur disque) plus courtes en moyenne géométrique, très inégalement selon la requête ; écritures unitaires plus lentes, ouverture plus lente en mode mémoire. Le mode disque donne les mêmes réponses et, sur ce jeu qui tient dans son cache, des latences 1,19 fois celles du mode mémoire. Rapport et réserves : [`docs/banc-comparatif.md`](docs/banc-comparatif.md). |
| Version | 0.1.0. Formats de fichiers et API peuvent encore changer. |

Ce qui n'est **pas** fait est listé plus bas, sous « Limites connues ».

## Démarrage rapide

Il faut Rust 1.89 ou plus récent (`rustup`) ; aucune autre dépendance. Le projet est développé et testé avec
Rust 1.95.0 ; la version minimale déclarée n'a pas été vérifiée avec un compilateur 1.89.

```sh
cargo build --release          # produit target/release/rusted
```

```sh
cat > personnes.ttl <<'EOF'
@prefix : <http://example.org/> .
@prefix foaf: <http://xmlns.com/foaf/0.1/> .
:alice a foaf:Person ; foaf:name "Alice" ; foaf:knows :bob .
:bob a foaf:Person ; foaf:name "Bob"@en .
<< :alice foaf:knows :bob >> :since 2020 .
EOF

# Charger dans un magasin durable (le dossier est créé).
rusted load --location data personnes.ttl

# Interroger.
rusted query --location data \
  'PREFIX foaf: <http://xmlns.com/foaf/0.1/> SELECT ?name WHERE { ?p foaf:name ?name } ORDER BY ?name'

# RDF 1.2 : retrouver un triplet réifié par son terme-triplet.
rusted query --location data --results-format json \
  'PREFIX : <http://example.org/> PREFIX foaf: <http://xmlns.com/foaf/0.1/>
   PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
   SELECT ?since WHERE { ?r rdf:reifies <<( :alice foaf:knows :bob )>> ; :since ?since }'

# Mettre à jour, exporter.
rusted update --location data 'PREFIX : <http://example.org/> INSERT DATA { GRAPH :g { :carol :knows :alice } }'
rusted dump --location data --format trig

# Sans --location, le magasin est en mémoire.
rusted query --data personnes.ttl 'SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }'
rusted convert personnes.ttl personnes.nt
```

`rusted help` liste les commandes (`load`, `query`, `update`, `dump`, `serve`, `entail`, `convert`, `stats`,
`checkpoint`, `optimize`, `bench`) ; `rusted help <commande>` en détaille les options. Codes de retour :
0 succès, 1 échec de l'opération, 2 erreur d'usage.

### Inférence

Sans option, une requête ne trouve que les triplets écrits. Sous un régime d'inférence, elle trouve aussi
ceux qui en découlent :

```sh
cat > livres.ttl <<'FIN'
@prefix : <http://example.org/> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
:Article rdfs:subClassOf :Publication .
:publie rdfs:range :Publication .
:livre1 a :Publication .   :livre2 a :Article .   :editeur :publie :livre3 .
FIN

Q='SELECT ?p WHERE { ?p a <http://example.org/Publication> }'
rusted query --data livres.ttl "$Q"                        # :livre1
rusted query --data livres.ttl --entailment rdfs "$Q"      # :livre1, :livre2, :livre3
rusted serve --location data --entailment rdfs             # régime par défaut d'un service
rusted dump --location data --entailment rdfs              # export avec les triplets déduits
rusted entail --regime rdfs premisses.ttl conclusion.ttl   # un graphe en entraîne-t-il un autre ?
```

| Régime | Ce qui est déduit |
|---|---|
| `simple` | rien : c'est le régime par défaut |
| `rdf` | le prédicat d'un triplet est une `rdf:Property` ; triplets axiomatiques RDF |
| `rdfs` | toute l'inférence RDFS du W3C : sous-classes, sous-propriétés, domaines, co-domaines, triplets axiomatiques |
| `rhodf` | le fragment ρdf — `rdfs:subClassOf`, `rdfs:subPropertyOf`, `rdfs:domain`, `rdfs:range`, `rdf:type` — sans triplets axiomatiques : trois fois moins de triplets déduits, mêmes réponses tant que le vocabulaire RDFS ne sert que de prédicat |
| `d` | `rdfs`, plus les types numériques et booléen de XSD : deux littéraux de même valeur sont un même terme |

Ce qu'il faut savoir :

- L'inférence s'applique **graphe par graphe** : le graphe par défaut et chaque graphe nommé sont complétés
  séparément ; plusieurs clauses `FROM` se fusionnent d'abord. Un schéma rangé dans un graphe ne s'applique
  pas aux données d'un autre.
- Les triplets déduits **ne font pas partie des données**. Ils sont calculés à la première requête qui les demande,
  gardés en mémoire (72 octets par triplet, sous le plafond `--entailment-memory`, 1 Gio par défaut), puis
  **tenus à jour** : après une modification — données ou schéma, ajout ou retrait —, ils sont mis à jour à
  partir de ce qu'elle a changé, sans être recalculés. `--entailment-engine reference` les fait recalculer
  de zéro après chaque modification, par l'algorithme le plus simple : mêmes réponses, plus lentement ; c'est
  le moyen de comparer les deux. `dump` et le Graph Store rendent les triplets explicites.
- `--entailment-engine backward` choisit l'autre compromis : **aucun triplet déduit n'est gardé**, ni en
  mémoire ni sur disque. Ceux qui répondent à un motif sont prouvés à la demande, à partir des triplets
  explicites. Il n'y a donc rien à calculer d'avance, à tenir à jour ni à relire — une commande `rusted query`
  répond sans le calcul qui la précède sous les autres moteurs, une écriture ne coûte rien à l'inférence —,
  mais chaque requête paie ses preuves, et celle qui demande *tous* les triplets déduits (`?s ?p ?o`,
  `?x a ?c`, toutes les sous-classes) les fait calculer pour elle seule, à chaque fois. Mêmes réponses que
  les deux autres moteurs. `--entailment-save` est alors sans effet.
- Dans un magasin durable (`--location`), les triplets déduits sont aussi **sauvegardés** : un fichier
  `closure-….bin` par graphe complété et par régime, dans le dossier du magasin, 24 octets par triplet déduit.
  Après un redémarrage — arrêt brutal compris —, ils sont relus puis mis à jour d'après le journal du magasin,
  au lieu d'être recalculés ; `rusted serve` les relit avant d'écouter, et le dit. Un fichier absent, abîmé,
  dépassé, ou écrit par une autre construction du logiciel, est simplement écarté : les triplets déduits sont
  recalculés. `--entailment-save off` désactive la sauvegarde ; supprimer ces fichiers d'un magasin fermé ne
  perd rien. Ne sont pas sauvegardés : le régime `d`, le moteur de référence.
- Les réponses sont celles de la norme : une variable ne prend que des termes du graphe ou du vocabulaire
  RDFS (les réponses sont donc finies), jamais un littéral en sujet. Un motif sans variable est jugé tel
  quel : `ASK { rdf:_7 a rdf:Property }` répond vrai.
- Les chemins `*`, `+`, `?`, `|` et `!` parcourent les triplets **explicites** ; `p`, `^p` et `p/q` voient les
  triplets déduits.
- Un graphe **incohérent** (un littéral mal formé, une ressource rangée dans deux types de données
  disjoints) fait refuser la requête, avec un message qui désigne la contradiction ;
  `--entailment-inconsistent ignore` la laisse passer.
- La clause `WHERE` d'une mise à jour voit les triplets déduits ; `INSERT` et `DELETE` n'écrivent et ne
  retirent que des triplets explicites.

Par HTTP, le paramètre `entailment=rdfs` choisit le régime d'une requête. En Rust : `StoreOptions::entailment`
pour le magasin, `QueryOptions::entailment` pour une requête. `rusted help entailment` résume ces règles.

### Modes de stockage

Un dossier de magasin a l'un de deux modes, **fixé à sa création** et reconnu ensuite à chaque ouverture :

| | `memory` (par défaut) | `disk` |
|---|---|---|
| Où sont les données | en mémoire vive ; le disque porte un journal et des points de contrôle | dans des fichiers, lus à la demande à travers un cache de blocs |
| Mémoire du stockage | proportionnelle aux données : 85 à 120 octets par quad | bornée par `--storage-memory` (256 Mio par défaut, 16 Mio au moins), quelle que soit la taille des données |
| Ouverture | relit tout : 1,6 à 3 s pour 10 millions de triplets | moins d'une milliseconde, plus le rejeu d'un journal borné |
| Vitesse | la référence | requête ponctuelle 1,2 à 1,5 fois plus lente quand les données tiennent dans le cache, 5 à 7 fois quand elles le dépassent de 4 à 17 fois ; jusqu'à 19 fois pour une jointure sur tout le graphe sous un petit budget ; chargement 2 à 14 fois plus lent selon le budget |
| Espace disque | 31 octets par triplet | 84 octets par triplet du graphe par défaut, environ 200 par quad d'un graphe nommé |

```sh
# Créer un magasin en mode disque, sous un budget de 64 Mio.
rusted load --location grand --storage disk --storage-memory 64M donnees.nq

# Ensuite le mode est reconnu ; le budget, lui, se choisit à chaque ouverture.
rusted query --location grand 'SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }'
rusted serve --location grand --storage-memory 1G --memory-limit 256M
rusted stats --location grand       # mode, fichiers, niveaux, budget, occupation du cache
rusted optimize --location grand    # réécrit chaque index en un seul fichier
```

Le budget couvre le cache de blocs, les niveaux récents des index et les tampons d'écriture. S'y ajoute la
mémoire de travail des requêtes, bornée par `--memory-limit`. La mémoire résidente d'un serveur reste sous
**1,25 × budget + 32 Mio + `--memory-limit` × requêtes simultanées** : mesuré sous 16 Mio, sur des fichiers de
227 Mio, le serveur occupe 4 Mio à l'ouverture et 31 Mio au plus haut sous 16 clients. Trois postes échappent au
budget : les termes-triplets de RDF 1.2, les étiquettes de nœuds anonymes d'un document en cours de chargement
et le texte d'un document Turtle, TriG ou RDF/XML, lu en entier avant analyse (voir « Limites connues »).

On change de mode par export puis chargement dans un dossier neuf (`rusted dump`, puis
`rusted load --storage …`) ; ouvrir un dossier dans l'autre mode est refusé. `rusted help storage` résume ces
règles. Conception, formats de fichiers et mesures : [`docs/disque/`](docs/disque/01-specifications-fonctionnelles.md).

### Serveur

```sh
rusted serve --location data --bind 127.0.0.1:7878
```

```sh
# Requête (SPARQL Protocol).
curl 'http://127.0.0.1:7878/sparql' --get \
  --data-urlencode 'query=SELECT * WHERE { ?s ?p ?o } LIMIT 5' -H 'Accept: text/csv'

# Mise à jour.
curl 'http://127.0.0.1:7878/update' -H 'Content-Type: application/sparql-update' \
  --data 'INSERT DATA { <http://example.org/dave> <http://xmlns.com/foaf/0.1/name> "Dave" }'

# Graphes (Graph Store Protocol) : remplacer, lire, exporter tout le jeu de données.
curl -X PUT 'http://127.0.0.1:7878/store?graph=http://example.org/h' \
  -H 'Content-Type: text/turtle' --data-binary @personnes.ttl
curl 'http://127.0.0.1:7878/store?graph=http://example.org/h' -H 'Accept: application/n-triples'
curl 'http://127.0.0.1:7878/store' -H 'Accept: application/n-quads'
```

| Chemin | Rôle |
|---|---|
| `/sparql` | requêtes (`GET`, `POST`) et mises à jour (`POST`) ; un `GET` sans paramètre rend la description du service |
| `/query`, `/update` | l'une ou l'autre opération seulement |
| `/store` | Graph Store Protocol : `?default`, `?graph=<iri>`, ou `/store/<chemin>` ; sans paramètre, le jeu de données entier |

Résultats de `SELECT` et `ASK` en JSON, XML, CSV ou TSV ; graphes en Turtle, N-Triples, TriG ou N-Quads,
selon l'en-tête `Accept`. Options utiles : `--read-only`, `--timeout <s>`, `--memory-limit <octets>`,
`--log`, `--cors`, `--max-body-size`, `--allow-network` (pour `SERVICE` et `LOAD` vers `http://`).

Chaque requête est bornée en durée (`--timeout`, 60 s par défaut) et en mémoire de travail
(`--memory-limit`, 512 Mio par défaut). Une requête dont le texte ou l'analyse dépasse le plafond est
refusée avec l'état 413 ; celle qui le dépasse ensuite, ou qui dépasse le délai, échoue avec l'état 503.
Le serveur continue de répondre. Voir « Limites connues » pour ce que ce plafond compte, ce qu'il ne
compte pas, et ce qu'il interdit en pratique.

**Le serveur ne chiffre ni n'authentifie.** Il écoute par défaut sur `127.0.0.1` ; pour l'exposer,
placez-le derrière un frontal (proxy inverse) qui assure TLS et contrôle d'accès, et servez-le en
`--read-only` si les écritures ne sont pas nécessaires. Les écritures émises par un navigateur pour le
compte d'une page d'une autre origine sont refusées, sauf avec `--cors`.

### Bibliothèque

```rust
use rusted_store::{Error, QueryResults, RdfFormat, Store};

fn main() -> Result<(), Error> {
    let store = Store::open("data")?; // ou Store::new() : en mémoire
    store.load_str(
        "<http://example.org/a> <http://example.org/p> \"x\"@fr .",
        RdfFormat::Turtle,
        &Default::default(),
    )?;
    store.update("INSERT DATA { <http://example.org/b> <http://example.org/p> 42 }")?;
    match store.query("SELECT ?s WHERE { ?s <http://example.org/p> ?o } ORDER BY ?s")? {
        QueryResults::Solutions { variables, rows } => println!("{variables:?} : {} lignes", rows.len()),
        QueryResults::Boolean(found) => println!("{found}"),
        QueryResults::Graph(triples) => println!("{} triplets", triples.len()),
    }
    Ok(())
}
```

Le mode disque se demande à l'ouverture, par `StoreOptions` :

```rust
use rusted_store::{StorageMode, Store, StoreOptions};

let store = Store::open_with(
    "grand",
    StoreOptions {
        storage: Some(StorageMode::Disk), // inutile si le dossier existe déjà : son mode est reconnu
        storage_memory: 64 << 20,         // budget mémoire du stockage, en octets
        ..Default::default()
    },
)?;
```

En mode disque, une lecture de fichier peut échouer (bloc altéré, erreur du système). `Store::query`,
`Store::update` et `Store::dump` rendent alors une erreur. Les accès directs qui ne rendent pas d'erreur —
`contains`, `quads_matching`, `named_graphs` — peuvent rendre un résultat incomplet : `Store::health` le
signale. Après une telle erreur, le magasin refuse requêtes et écritures jusqu'à sa réouverture.

Un `Store` se clone à coût constant et se partage entre fils d'exécution. Les résultats peuvent aussi
être écrits en flux (`query_to_results`, `query_to_graph`, `dump`). `LOAD` et `SERVICE` sont refusés tant
que `StoreOptions` ne les autorise pas. Délai et plafond de mémoire se fixent pour tout le magasin
(`StoreOptions::timeout`, `StoreOptions::memory_limit`) ou par appel (`QueryOptions`, `UpdateOptions`) ;
la bibliothèque et les commandes `query` et `update` n'en fixent aucun par défaut : fixez-les avant
d'évaluer des requêtes dont vous ne maîtrisez pas l'origine. Pour analyser un texte sans l'évaluer,
`Store::prepare_query` et `Store::prepare_update` appliquent le même plafond dès l'analyse ; les fonctions
`parse_query` et `parse_update` n'en appliquent aucun.
La documentation de l'API se lit avec `cargo doc --open`.

## Organisation

```
crates/
  rusted-model      termes RDF 1.2, IRI, étiquettes de langue, types XSD
  rusted-io         N-Triples, N-Quads, Turtle, TriG, RDF/XML ; XML et JSON
  rusted-storage    dictionnaire, index, instantanés, transactions ; persistance des deux modes de stockage
  rusted-inference  moteur de règles, régimes RDF, RDFS et ρdf, types de données, test d'entraînement
  rusted-sparql     analyse, planification, évaluation, mises à jour, formats de résultats ; inférence dans les requêtes
  rusted-store      API publique ; client HTTP de LOAD et SERVICE
  rusted-server     serveur HTTP
  rusted-cli        exécutable « rusted », banc de mesure
  rusted-testsuite  harnais des suites de tests du W3C
bench/              banc comparatif face à un moteur de référence (Python, bibliothèque standard)
docs/               conception, conformité, performances ; docs/disque/ : le mode disque ; docs/inference/ : l'inférence
scripts/            mise en place de la chaîne d'outils et des suites de tests, banc comparatif, campagne de mutations
```

Toutes les crates interdisent `unsafe` (`#![forbid(unsafe_code)]`).

## Tests et conformité

```sh
cargo test --workspace                                     # 591 tests
scripts/fetch-w3c-tests.sh                                 # télécharge w3c/rdf-tests à la révision épinglée
cargo run -p rusted-testsuite -- all                       # 2800 réussis, 0 échec, 30 ignorés
cargo run -p rusted-testsuite -- --storage disk all        # les mêmes suites, magasins en mode disque : même décompte
cargo run --release -p rusted-cli -- bench                 # banc de mesure, mode mémoire
cargo run --release -p rusted-cli -- bench --storage disk  # banc de mesure, mode disque
python3 bench/disk_memory.py --budget 16M                  # mode disque : mémoire résidente contre la borne annoncée
scripts/benchmark.sh --quick                               # banc comparatif face à Oxigraph (sans --quick : 10 à 20 minutes)
python3 bench/inference.py --universities 1                # coût de l'inférence sur un jeu de type LUBM
python3 bench/backward.py --universities 1                 # le moteur arrière face au moteur incrémental
python3 bench/maintenance.py --universities 1              # écritures puis requêtes sous inférence, moteur incrémental et moteur de référence
python3 bench/restart.py --universities 1                  # arrêt brutal puis redémarrage : triplets déduits relus, ou recalculés
scripts/inference-mutations.sh                             # altérations de l'inférence, que les tests doivent détecter (8 minutes)
```

Sans les suites du W3C, `cargo test` passe et signale que les tests de conformité sont sans objet. Deux tests
de plus, ignorés par défaut, sont des campagnes de deux à trois minutes chacune
(`cargo test -p rusted-storage --lib -- --ignored`) : en mode disque, transactions aléatoires, réouvertures et
pannes d'écriture simulées, sur 60 graines ; en mode mémoire, pannes d'écriture simulées — tous les plans d'au
plus quatre pannes sur une suite de neuf pas, puis 600 graines de pannes tirées au hasard.

Le banc comparatif ([`bench/`](bench/README.md)) soumet rusted-store — dans ses deux modes de stockage — et
Oxigraph aux mêmes épreuves : 285 sondes de fonctionnalités, les mêmes requêtes et mises à jour — écrites ou
tirées au hasard — dont les résultats sont comparés, puis des mesures de chargement, de latence, de débit et
d'écriture. Il demande `python3` et, à la première exécution, un accès à `pypi.org` pour installer Oxigraph.
`bench/disk_memory.py` demande l'exécutable compilé (`cargo build --release`) et Linux.

### Intégration continue

Deux workflows GitHub Actions, sous Linux x86-64 ([`.github/workflows/`](.github/workflows)) :

| Workflow | Quand | Ce qu'il vérifie |
|---|---|---|
| [`ci.yml`](.github/workflows/ci.yml) | chaque pull request, chaque poussée sur `main` | compilation `release` sans avertissement ; `cargo test --workspace`, suites du W3C présentes ; les scénarios d'inférence rejoués sous le moteur de référence, puis sous le moteur arrière ; les suites du W3C par le harnais, dans les deux modes de stockage ; compilation avec la version minimale de Rust que déclare `Cargo.toml` (`rust-version`) |
| [`campagnes.yml`](.github/workflows/campagnes.yml) | chaque lundi, à la demande, et sur les pull requests qui touchent au banc, à l'inférence, au journal du mode mémoire ou au workflow | les deux campagnes du stockage que `cargo test` ignore — reprise après incident du mode disque, pannes d'écriture du mode mémoire ; les essais du banc ; rusted-store, dans ses deux modes de stockage, face à Oxigraph sur 10 000 requêtes et 2 000 mises à jour tirées au hasard, avec une graine nouvelle à chaque exécution (passe rapide et graine fixe sur une pull request) ; les mutations de l'inférence, que les tests doivent toutes détecter ; une suite d'écritures sur un jeu de type LUBM, après laquelle les deux moteurs d'inférence doivent rendre les mêmes triplets ; un arrêt brutal suivi d'un redémarrage, après lequel le serveur qui relit ses triplets déduits et celui qui les recalcule doivent rendre les mêmes triplets ; le moteur arrière face au moteur incrémental, qui doivent rendre les mêmes lignes à chaque requête et les mêmes triplets après la même suite d'écritures |

La version de Rust employée est celle qu'épingle `scripts/bootstrap-toolchain.sh` : la changer là la change
aussi ici. Une comparaison en échec publie son rapport, le texte de chaque écart et sa graine, avec laquelle
elle se rejoue (`scripts/benchmark.sh --only justesse --queries 10000 --updates 2000 --seed <graine>`).

Ne sont pas vérifiés : la mise en forme (rustfmt) et les lints (clippy), par lesquels le code n'est jamais
passé ; les performances, trop variables d'une machine partagée à l'autre ; d'autres systèmes que Linux x86-64.

## Limites connues

- **En mode mémoire, le jeu de données doit tenir en mémoire vive** (85 à 87 octets par triplet sur le jeu de
  mesure) ; le disque n'assure que la durabilité. **Une écriture peut demander en pointe jusqu'à une fois la
  taille des index en plus** : l'index est fait de niveaux immuables, qu'une écriture — même petite — fusionne
  de temps en temps, l'ancienne et la nouvelle version coexistant jusqu'à la validation (mesuré : +444 Mio sur
  un magasin de 5 millions de triplets qui en occupe 722). La mémoire des quads supprimés est rendue au plus
  tard quand ils dépassent le quart du magasin, ou à la demande (`Store::optimize`) ; celle de leurs termes
  ne l'est jamais : le dictionnaire n'a pas de ramasse-miettes, dans aucun des deux modes.
- **Disque plein, en mode mémoire** : l'écriture que le système refuse échoue seule, et le magasin continue de
  répondre et d'écrire
  ([document 4, § 4.4.6](docs/04-architecture-et-specifications-techniques.md#446-persistance)). Trois
  réserves. Quand le journal a passé 64 Mio, ou pour une écriture de plus de 2²⁰ quads, la transaction passe
  par un point de contrôle : elle échoue si le disque ne peut pas le porter, même s'il y restait la place d'un
  enregistrement du journal. Les termes qu'une écriture refusée a inscrits au dictionnaire partent avec
  l'écriture suivante : tant que la place manque pour eux, les suivantes échouent aussi, même courtes ; un
  redémarrage les oublie. Et si le journal ne se laisse pas ramener à sa longueur après l'échec, le magasin
  refuse d'écrire jusqu'à sa réouverture — où la transaction refusée reparaît, si son enregistrement était
  entier.
- **Le mode disque est une première livraison** ; ses mesures et ses objectifs sont dans
  [`docs/disque/05-planification.md`](docs/disque/05-planification.md), § D5.6.
  - *Il est plus lent que le mode mémoire*, d'autant plus que le cache est petit devant les données. À
    10 millions de triplets (805 Mio de fichiers), une requête ponctuelle coûte 1,5 fois celle du mode mémoire
    sous un budget de 2 Gio, 4,9 fois sous 256 Mio, 7,1 fois sous 64 Mio — **l'objectif était 3 fois, il n'est
    atteint que lorsque les données tiennent dans le cache**. Une jointure qui sonde l'index au hasard sur tout
    le graphe passe de 2,9 s à 14 s sous 256 Mio et à 54 s sous 64 Mio. Le chargement tombe de 1,7 million de
    triplets par seconde à 343 000 sous 256 Mio et 121 000 sous 64 Mio.
  - *Aucune mesure n'a sollicité un disque* : les fichiers tenaient dans la mémoire de la machine, où le
    système les garde. Les durées publiées sont celles du chemin de lecture, non d'un support lent. Le mode
    n'a pas été essayé au-delà de 10 millions de triplets.
  - *Un chargement relit et réécrit beaucoup, surtout sous un petit budget* : pour 3 millions de triplets
    (229 Mio de fichiers), 0,8 Gio écrits et 0,9 Gio lus sous 256 Mio ; 2,5 Gio écrits et 20 Gio lus sous
    16 Mio. Sur un disque lent, un gros chargement sous petit budget serait bien plus long que mesuré ici :
    charger sous un budget large, puis servir sous un budget étroit — le budget se choisit à chaque ouverture.
  - *Une écriture attend les fusions qu'elle déclenche* : elles sont faites par l'écrivain, dans sa
    transaction, sans fil d'arrière-plan. Les lectures ne sont pas bloquées. Tant qu'une lecture en cours
    retient un instantané, les fichiers que les fusions ont remplacés restent sur le disque.
  - *Espace disque* : 84 octets par triplet du graphe par défaut et environ 200 par quad d'un graphe nommé
    (six index au lieu de trois), sans compression ; jusqu'à 1,5 fois ce volume pendant un chargement, et davantage pendant une requête de mise à jour qui enchaîne de gros `COPY`, `MOVE` ou `ADD`
    (647 Mio au plus haut pour deux copies successives d'un million de triplets, 447 Mio à la fin). Les textes
    des termes supprimés ne sont jamais repris.
  - *Hors budget, sans borne* : les termes-triplets de RDF 1.2 restent en mémoire (144 octets par
    terme-triplet distinct) ; un chargement garde en mémoire une entrée par étiquette de nœud anonyme du
    document ; Turtle, TriG et RDF/XML sont lus en entier avant analyse (N-Triples et N-Quads le sont ligne à
    ligne).
  - *Un bloc altéré arrête le magasin* : la lecture qui le rencontre échoue avec une erreur qui nomme le
    fichier et le bloc, puis requêtes et écritures sont refusées jusqu'à la réouverture. Il n'y a pas d'outil
    de réparation : on restaure une sauvegarde ou on recharge les données.
  - `--no-sync` ne supprime que la synchronisation du journal ; les fichiers de données restent synchronisés.
  - Non réalisés : filtres de Bloom, chargement par tri externe, compression, fusions partielles ou en
    arrière-plan, conversion en place d'un mode à l'autre, exposition des compteurs du cache par le serveur.
- **Pas de TLS**, ni côté serveur ni pour `SERVICE` et `LOAD` (`https://` est refusé) ; pas d'authentification.
- **L'inférence n'en est qu'à la troisième étape de sa version optimisée**
  ([`docs/inference/`](docs/inference/01-specifications-fonctionnelles.md)) : il n'y a pas encore de
  réécriture de requêtes.
  - *Le moteur arrière fait payer chaque requête* : rien n'y est partagé d'une requête à l'autre, pas même ce
    qui tient au seul schéma. Une requête qu'une fermeture acquise sert en une milliseconde en prend de une à
    quelques dizaines ; une question qui demande tous les triplets déduits, le temps de leur calcul. Le
    planificateur n'y dispose que d'estimations approchées, et le régime `d` n'en profite pas. La mémoire
    résidente d'un serveur n'y baisse pas d'elle-même : l'allocateur de la glibc retient ce que les requêtes
    ont occupé, à moins de lancer le serveur avec `MALLOC_ARENA_MAX=2`
    ([I8.2](docs/inference/08-chainage-arriere.md#i82-exigences)).
  - *Sauvegardés, mais servis depuis la mémoire* : les fichiers de triplets déduits sont relus en entier ;
    ils n'évitent que le recalcul. En mode disque, l'écriture qui tronque le journal du magasin attend que
    ces fichiers soient réécrits : des écritures soutenues sont ralenties, surtout sous un petit budget de
    stockage (2,4 fois sur la suite mesurée, sous 16 Mio). Le démarrage du serveur s'allonge de la relecture.
    Les fichiers ne passent pas d'une construction du logiciel à l'autre — toute modification de ses
    sources compte, même sans effet sur ce qui est déduit — : les triplets déduits sont alors recalculés une
    fois ([I7.2](docs/inference/07-sauvegarde-des-triplets-deduits.md#i72-exigences)).
  - *Recalcul dans certains cas* : un graphe vidé d'un bloc, un retrait de plus de 4096 triplets qui emporte
    plus d'un vingt-quatrième du graphe, un retrait dont les conséquences sont trop nombreuses, un mot du
    vocabulaire RDFS employé pour la première fois, un graphe incohérent. Retirer coûte plus qu'ajouter : il
    faut chercher, pour chaque conséquence de ce qui part, si elle tient encore.
  - *En mémoire* : les triplets déduits tiennent en mémoire vive, 72 octets chacun, en mode disque aussi ;
    au-delà du plafond `--entailment-memory`, la requête échoue. Ce que le magasin retient des écritures pour
    les tenir à jour est borné à part : un million de quads modifiés, une trentaine de mégaoctets.
  - *Graphe par graphe* : pas de schéma partagé entre graphes, sinon par des clauses `FROM`.
  - *Complétude* : établie pour `rdf`, `rdfs` et `rhodf` sur des graphes sans terme-triplet ; pour les
    termes-triplets, la norme ne fait que la postuler. Le régime `d` est correct, sans être complet : aucune
    procédure générale n'existe pour les types de données.
  - *Régime `d`* : le graphe est recopié en mémoire à chaque requête.
  - Non réalisés : OWL, RIF, règles de l'utilisateur (Datalog, règles `CONSTRUCT`), SWRL.
- **RDF/XML en lecture seulement** ; ni JSON-LD, ni RDFa, ni N3.
- **Le plafond de mémoire d'une requête est une estimation, non une mesure.**
  - *Ce qu'il compte* : la requête elle-même (texte, analyse, planification) ; ce que l'évaluation conserve
    (lignes triées, dédoublonnées ou regroupées, tables intermédiaires, nœuds visités par les chemins,
    termes calculés) ; les résultats que `Store::query` rend en mémoire ; les réponses de `SERVICE` ; les
    documents lus par `LOAD` ; les quads qu'une mise à jour s'apprête à écrire et les termes qu'elle ajoute
    au dictionnaire.
  - *Sa précision* : les coûts unitaires sont étalonnés sur la mémoire réellement allouée, aux moments où
    tables et vecteurs viennent de grandir. Sur les formes mesurées, elle vaut de 0,2 à 1,0 fois le plus
    petit plafond sous lequel la requête aboutit ; la mémoire résidente du processus a dépassé ce plafond
    sur deux formes, de 9 % au plus ([`docs/performances.md`](docs/performances.md), § 4).
  - *Ce qu'il ne compte pas* : le magasin, le plan compilé, les tampons de sortie, la fragmentation de
    l'allocateur, et les fusions de niveaux de l'index décrites ci-dessus.
  - *Ce qui n'y est pas soumis* : `rusted load`, `Store::load_*` et les corps du Graph Store Protocol
    (bornés par `--max-body-size`, 1 Gio par défaut), ainsi que `COPY`, `MOVE`, `ADD`, `CLEAR GRAPH` et
    `DROP GRAPH`. En mode mémoire, leur mémoire de travail est proportionnelle au document ou au graphe
    traité : 150 à 580 Mio pour un graphe d'un million de triplets, 14 à 41 fois le texte d'un document
    RDF/XML. En mode disque, ces cinq opérations sur les graphes procèdent par tranches, sans mémoire
    proportionnelle au graphe (18 Mio résidents pour copier 3 millions de triplets sous un budget de 16 Mio).
  - *Ce qu'il interdit en pratique*, sous les 512 Mio par défaut du serveur : un `INSERT DATA` de plus de
    370 000 à 440 000 triplets ; un `LOAD` de plus de 1,4 million de triplets environ en N-Triples ou en
    Turtle, 250 000 en RDF/XML ; un `INSERT … WHERE` qui écrit plus de 3 millions de triplets environ
    (1,2 million dans un graphe nommé). Pour charger davantage : Graph Store Protocol, `rusted load`, ou
    un plafond relevé.
  - Les termes calculés ne sont rendus qu'à la fin de la requête : une requête qui en fabrique des
    millions peut être refusée alors qu'elle écrit ses résultats au fil de l'eau.
  - Un `LOAD` ou un `INSERT` refusé ne modifie pas les données, mais les termes qu'il a déjà inscrits au
    dictionnaire y restent, sans être référencés.
  - Le serveur peut occuper jusqu'à `--threads` × `--memory-limit` en plus du magasin ; il reste prudent
    de l'exécuter dans un environnement à mémoire bornée.
- La réouverture d'un magasin durable en mode mémoire prend 1,6 à 3 s pour 10 millions de triplets, selon
  les exécutions (objectif : 1 s). En mode disque, elle ne dépend pas du volume des données.
- Turtle, TriG et RDF/XML sont lus en entier avant analyse ; seuls N-Triples et N-Quads sont lus en flux.
- Non réalisés : `EXPLAIN`, graphe par défaut « union », références arrière dans les expressions
  rationnelles (dont les classes Unicode `\w`, `\d`, `\p{…}` sont approchées).
- Bornes : 128 niveaux d'imbrication dans une requête, 100 000 motifs par requête, termes-triplets
  imbriqués sur 64 niveaux au plus. Au-delà, l'entrée est refusée avec une erreur.
- Le code n'a pas été passé à `rustfmt` ni à `clippy` (indisponibles dans l'environnement de
  développement) ; il n'a été compilé et testé que sous Linux x86-64.

## Documentation

| Document | Contenu |
|---|---|
| [`docs/01-specifications-fonctionnelles.md`](docs/01-specifications-fonctionnelles.md) | exigences, périmètre, état de réalisation |
| [`docs/02-etat-de-l-art.md`](docs/02-etat-de-l-art.md) | état de l'art et décisions qui en découlent |
| [`docs/03-contraintes-techniques.md`](docs/03-contraintes-techniques.md) | contraintes, objectifs chiffrés, limites |
| [`docs/04-architecture-et-specifications-techniques.md`](docs/04-architecture-et-specifications-techniques.md) | architecture détaillée |
| [`docs/05-planification.md`](docs/05-planification.md) | lots, risques, état d'avancement |
| [`docs/conformite.md`](docs/conformite.md) | rapport de conformité |
| [`docs/performances.md`](docs/performances.md) | mesures de performance |
| [`docs/banc-comparatif.md`](docs/banc-comparatif.md) | rapport du banc comparatif face à Oxigraph |
| [`docs/inference/`](docs/inference/01-specifications-fonctionnelles.md) | inférence : spécifications (I1), état de l'art (I2), contraintes (I3), architecture et raisons de la justesse (I4), tenue à jour des triplets déduits — première étape de la version optimisée (I6) —, leur sauvegarde — deuxième étape (I7) —, avancement et mesures (I5) ; sorties des mesures dans `docs/inference/mesures/` |
| [`docs/disque/`](docs/disque/01-specifications-fonctionnelles.md) | mode disque : spécifications (D1), état de l'art (D2), contraintes et objectifs (D3), architecture et formats de fichiers (D4), état d'avancement et mesures (D5) ; sorties des outils de mesure dans `docs/disque/mesures/` |
| [`bench/README.md`](bench/README.md) | méthode et mode d'emploi du banc comparatif |

## Licence

Aucune licence n'est encore définie : le choix appartient au propriétaire du dépôt. Le code ne reprend
aucun code tiers ; les spécifications et les suites de tests du W3C sont référencées, non copiées.
