# Banc comparatif : complétude, justesse, performances

Ce dossier contient un banc d'essai qui confronte rusted-store — dans ses deux modes de stockage, en
mémoire et sur disque — à un moteur de référence, [Oxigraph](https://github.com/oxigraph/oxigraph), sur
trois volets :

| Volet | Question | Moyen |
|---|---|---|
| **Complétude** | Quelles fonctionnalités des spécifications sont prises en charge ? | Suites de tests du W3C (rusted-store, dans ses deux modes) ; 285 sondes passées sur chaque moteur |
| **Justesse** | Les réponses sont-elles les bonnes ? | Mêmes données, mêmes requêtes, mêmes mises à jour sur chaque moteur ; résultats comparés à ceux de la référence |
| **Performances** | À quelle vitesse, avec quelle mémoire ? | Chargement, ouverture, empreinte, latence de 70 requêtes, débit, écritures |

Le banc est écrit en Python, avec la seule bibliothèque standard. Il ne parle aux moteurs que par
HTTP (SPARQL Protocol, Graph Store Protocol) : il ne dépend du code d'aucun d'eux, et la comparaison
des résultats ne fait confiance à aucun.

Un rapport d'exécution est versionné à titre d'exemple : [`docs/banc-comparatif.md`](../docs/banc-comparatif.md).

Deux outils voisins, dans ce dossier, servent au mode disque (voir « Outils du mode disque », plus bas) :
`disk_memory.py` mesure la mémoire résidente sous un petit budget, `compare_bench.py` compare deux
exécutables sur les mesures de `rusted bench`.

## Lancer le banc

```sh
scripts/benchmark.sh              # passe complète : 1 million de triplets, 10 à 20 minutes
scripts/benchmark.sh --quick      # passe rapide : 100 000 triplets, 1 à 3 minutes
scripts/benchmark.sh --only justesse --queries 20000    # un seul volet, davantage de requêtes aléatoires
scripts/benchmark.sh --only justesse --reference oxigraph --fail-on-differences   # pour un automate : voir « Code de sortie »
scripts/benchmark.sh --help       # toutes les options
```

Le script compile rusted-store en profil `release`, récupère les suites du W3C si elles manquent,
installe Oxigraph dans `target/banc/outils` (paquet `oxigraph` de PyPI, version épinglée) puis lance
le pilote `bench/run.py`. Il faut `cargo`, `python3` avec `venv` et `pip` (le banc n'a été essayé
qu'avec Python 3.11, sous Linux) et, à la première exécution, un accès à `pypi.org`. Sans Oxigraph
(`OXIGRAPH_VERSION=aucune`, ou installation impossible), la complétude et les performances de
rusted-store sont mesurées seules, et la justesse ne compare plus que ses deux modes de stockage entre
eux.

Sorties, dans `target/banc/resultats/<date>/` (ou `--out`) :

| Fichier | Contenu |
|---|---|
| `rapport.md` | le rapport : synthèse, puis une section par volet |
| `resultats.json` | les mesures brutes |
| `ecarts/NNN-….txt` | une requête ou une mise à jour par écart de justesse, avec ce que chaque moteur a répondu |

Options principales :

| Option | Rôle | Défaut (rapide / complet) |
|---|---|---|
| `--only` | volets à exécuter : `completude`, `justesse`, `performances` | les trois |
| `--triples` | taille du jeu de données des mesures | 100 000 / 1 000 000 |
| `--check-triples` | taille du jeu de données de la comparaison de justesse — à garder petit, voir ci-dessous | 3 000 |
| `--queries` | requêtes aléatoires de la comparaison | 500 / 3 000 |
| `--updates` | mises à jour aléatoires de la comparaison | 150 / 600 |
| `--instances` | jeux de paramètres par requête mesurée | 3 / 10 |
| `--budget` | secondes de mesure par requête et par moteur | 0,3 / 2 |
| `--clients` | clients simultanés du test de débit (0 : aucun test) | 4 |
| `--timeout` | délai par requête, en secondes | 30 / 120 |
| `--seed` | graine de tous les tirages | 1 |
| `--strict` | comparer les formes lexicales des littéraux, et non leurs valeurs | non |
| `--engines`, `--reference`, `--engines-file` | choix des moteurs (voir « Ajouter un moteur ») | rusted-store, rusted-store-disque, oxigraph, oxigraph-memoire |
| `--render resultats.json` | ne rien mesurer : réécrire le rapport à partir de mesures enregistrées | — |
| `--fail-on-differences` | faire dire au code de sortie ce que montre le volet de justesse (voir ci-dessous) | non |

Même graine, mêmes données, mêmes paramètres, mêmes requêtes aléatoires : un écart se rejoue.

**Code de sortie.** Sans `--fail-on-differences`, le banc se termine par 0 dès qu'il a écrit son rapport,
quoi que le rapport contienne : c'est lui qui se lit. Avec l'option, le code juge le volet de justesse :

| Code | Sens |
|---:|---|
| 0 | le volet a été mené à son terme et n'a montré aucun écart |
| 1 | au moins un écart |
| 2 | rien n'est établi : pas de moteur de référence, volet interrompu, export d'un moteur impossible, moteur relancé en cours de route (ce qu'il a manqué n'a pas été comparé), aucune comparaison faite |

Le code 2 est aussi celui d'un banc qui n'a pas pu démarrer : option invalide, moteur inconnu, aucun moteur
disponible. Les sondes, les suites du W3C et les performances ne sont pas jugées.

Le moteur de référence est Oxigraph s'il est installé ; sinon, rusted-store en mode disque, et la comparaison
ne confronte plus que les deux modes de rusted-store. Pour exiger Oxigraph, ajouter `--reference oxigraph` : le
banc s'arrête, code 2, si ce moteur manque. C'est ce que fait l'intégration continue du dépôt
(`.github/workflows/campagnes.yml`).

Le jeu de la comparaison de justesse est petit à dessein : les requêtes aléatoires comprennent des produits de
motifs, dont le résultat croît bien plus vite que les données, et le client du banc garde chaque résultat en
mémoire pour le comparer. Avec `--check-triples 60000`, le client a dépassé les 3,8 Gio de la machine d'essai et
le système l'a arrêté — en laissant derrière lui les serveurs qu'il avait lancés, qu'il a fallu arrêter à la
main (`pkill -f 'rusted serve'`, `pkill -f 'oxigraph serve'`).

## Méthode

### Complétude

**Suites du W3C.** Le harnais du dépôt (`rusted-testsuite`) exécute les suites officielles sur
rusted-store ; le banc reprend ses décomptes par famille. Quand le moteur `rusted-store-disque` est du
banc, les suites sont exécutées une seconde fois avec des magasins en mode disque
(`rusted-testsuite --storage disk` : chaque magasin d'un test est créé dans des fichiers, fermé puis
rouvert avant d'être interrogé ou comparé), et le rapport dit si le décompte est le même. Oxigraph n'y
est pas soumis par ce banc.

**Sondes** (`benchlib/probes.py`). Chaque sonde vérifie une fonctionnalité sur un jeu de données de
quelques dizaines de triplets et porte son résultat attendu — le plus souvent une requête `ASK` qui
doit répondre vrai :

```python
test("STRLEN (en caractères)", 'STRLEN("chat") = 4 && STRLEN("é😀") = 2 && STRLEN("") = 0')
count("MINUS", "?s a :Person MINUS { ?s :knows ?x }", 1)
update("COPY", "COPY :g1 TO :g2", 'ASK { GRAPH :g2 { :x :p 1 ; :q "a" } … }')
```

Elles couvrent les formes de requête, les motifs, les agrégats, les chemins, les fonctions, les
mises à jour, SPARQL 1.2 et RDF 1.2, les protocoles HTTP et les syntaxes. Les résultats attendus
viennent de la lecture des spécifications par l'auteur du banc : **une sonde en échec se vérifie
d'abord contre la spécification**. Un échec n'est pas toujours un défaut de conformité : les sondes
de formats (lire ou écrire RDF/XML, JSON-LD, N3, exporter le jeu de données) mesurent une couverture
qu'aucune spécification n'impose, et quelques autres portent sur des points recommandés ou
facultatifs, ce que dit leur intitulé.

### Justesse

**Données** (`benchlib/datagen.py`). Un générateur déterministe produit un petit monde — personnes,
organisations, produits, offres, avis répartis dans des graphes nommés — avec des hiérarchies, un
réseau de connaissances, des nœuds anonymes, des littéraux de tous types, un « zoo » de termes
inhabituels (chaînes vides ou très longues, caractères hors du plan de base, formes NFC et NFD,
IRI à caractères réservés, infinis, fuseaux horaires) et, dans un fichier séparé, des énoncés RDF 1.2
(triplets réifiés, termes-triplets imbriqués, littéraux à direction de base). Les formes lexicales
des nombres sont choisies pour qu'aucun moteur ne les réécrive.

**Comparaison** (`benchlib/rdf.py`). Les résultats sont lus dans les formats standard (JSON pour
`SELECT` et `ASK`, N-Triples pour `CONSTRUCT`, N-Quads pour les exports) puis ramenés à une forme
canonique :

- l'ordre des lignes est ignoré, sauf pour les requêtes dont l'`ORDER BY` fixe un ordre total ;
- nombres, booléens et `xsd:dateTime` sont comparés par valeur, aux arrondis près (la forme lexicale
  d'une valeur calculée est libre : `"3.5E0"` et `"3.5"` désignent le même flottant) ;
- les nœuds anonymes des données portent tous une propriété `v:bid` qui les nomme ; ceux que crée
  une requête sont appariés par raffinement de leur voisinage, ce qui ne signale jamais à tort
  deux graphes isomorphes ; deux graphes différents ne peuvent être confondus que si des nœuds
  anonymes y sont indiscernables par leur voisinage.

**Épreuves.**

1. *Chargement et restitution* : le jeu chargé est exporté et comparé quad à quad.
2. *Corpus* (`queries/*.rq`) : 70 requêtes écrites à la main, jouées avec plusieurs jeux de paramètres.
3. *Requêtes aléatoires* (`benchlib/fuzz.py`) : un générateur qui connaît le schéma assemble des motifs
   connexes et les enrichit d'`OPTIONAL`, `UNION`, `MINUS`, `EXISTS`, `BIND`, `VALUES`, sous-requêtes,
   chemins, filtres typés, agrégats, `ORDER BY`, `LIMIT`, `CONSTRUCT`, termes-triplets.
4. *Mises à jour aléatoires* : `INSERT DATA`, `DELETE DATA`, `DELETE`/`INSERT … WHERE` sur des motifs
   aléatoires, gestion de graphes ; après chacune, les deux magasins sont exportés et comparés.

Le générateur s'interdit ce que les spécifications laissent au choix des moteurs, pour qu'un écart
soit toujours un écart de justesse : `LIMIT` sans ordre total, tri sur des types sans ordre défini,
`GROUP_CONCAT`, `SAMPLE`, `RAND`, `NOW`, `UUID`, `DESCRIBE`, forme lexicale d'un nombre calculé,
copie depuis un graphe absent, existence des graphes vides.

Générateur et données évitent aussi trois comportements propres à Oxigraph, relevés plus bas :
littéraux numériques réécrits au stockage, doublons des chemins alternatifs, comparaison de booléens.
Sur ces points la comparaison ne dit donc rien ; ce sont des sondes qui les vérifient.

### Performances

Chaque moteur est mesuré **seul**, dans son mode durable et sa configuration par défaut, par le même
client HTTP, sur la machine qui exécute le banc (`benchlib/perf.py`). Deux moteurs sont mesurés deux
fois :

- rusted-store en mode mémoire (`rusted-store` : toutes les données en mémoire vive, le disque pour la
  durabilité) puis en mode disque (`rusted-store-disque` : `--storage disk`, données dans des fichiers lus
  à la demande, mémoire du stockage bornée par `--storage-memory`). Le budget du mode disque est de 256 Mio,
  la valeur par défaut de l'exécutable ; la variable d'environnement `RUSTED_BENCH_DISK_MEMORY` le change
  (`RUSTED_BENCH_DISK_MEMORY=64M scripts/benchmark.sh`). Sous le budget par défaut, le jeu d'un million de
  triplets tient tout entier dans le cache : pour mesurer un cache plus petit que les données, il faut
  réduire le budget ou grossir le jeu ;
- Oxigraph sur disque (`oxigraph`), puis sans stockage, toutes données en mémoire vive
  (`oxigraph-memoire`) — la configuration la plus proche de celle de rusted-store en mode mémoire pour
  les lectures.

`rusted-store-disque` est un moteur à part entière : il passe les sondes et ses réponses sont comparées
à celles de la référence, comme celles du mode mémoire. `oxigraph-memoire` n'est qu'une variante de
mesure : ni sondée ni comparée.

1. chargement en masse par la commande du moteur : durée, mémoire résidente au plus haut, taille sur disque ;
2. ouverture du serveur jusqu'à la première réponse ; mémoire résidente ;
3. pour chaque requête du corpus : un premier passage dont le résultat est condensé en une
   empreinte, puis des passages chronométrés (résultat lu en entier, non analysé) pendant la durée
   fixée par `--budget` ; médiane et 95ᵉ centile ;
4. débit : les requêtes « interactives » (marquées `mix`) tirées au hasard, à 1 puis `--clients`
   clients simultanés ;
5. écritures : `INSERT DATA` d'un triplet (latence), d'un lot de 10 000, puis sa suppression.

Les empreintes sont comparées entre moteurs : une latence n'est rapportée comme comparable que si
les réponses sont les mêmes. Deux empreintes différentes déclenchent une comparaison directe des
résultats, qui lève les écarts d'arrondi.

## Lire le rapport

- **Un accord n'est pas une preuve** : deux moteurs peuvent se tromper de la même façon. Les suites
  du W3C et les sondes, elles, comparent à un résultat attendu.
- **Un écart n'est pas un verdict** : il désigne une requête où les moteurs divergent. C'est la
  spécification qui dit lequel a raison — parfois aucun, parfois les deux.
- **Les latences comprennent l'aller-retour HTTP et le client** (de l'ordre du dixième de
  milliseconde par requête). Elles dominent les requêtes les plus courtes ; les mesures dans le
  processus restent celles de `rusted bench` (`docs/performances.md`). Sur une petite machine, le
  client borne aussi le débit mesuré.
- **Les architectures diffèrent.** En mode mémoire, rusted-store garde toutes les données en mémoire
  vive et relit son point de contrôle à l'ouverture ; en mode disque, il lit ses fichiers à la demande,
  à travers un cache de blocs borné, et s'ouvre sans rien relire ; Oxigraph lit un stockage sur disque
  (RocksDB). Empreinte mémoire et durée d'ouverture se lisent avec cela en tête.
- **Le système d'exploitation garde en mémoire les fichiers qu'on vient d'écrire.** Sur un jeu qui
  tient dans la mémoire de la machine, les lectures d'un moteur sur disque ne touchent pas le
  support : ce banc mesure le coût du chemin de lecture (cache du moteur, appels système, sommes de
  contrôle), non celui d'un disque.
- **Les écritures ne sont comparables qu'à garanties égales.** rusted-store synchronise son journal
  sur disque à chaque transaction ; le banc ne vérifie pas ce que garantit l'autre moteur.
- Les données sont synthétiques ; les durées varient d'une exécution à l'autre.

## Étendre le banc

**Ajouter une requête.** Déposer un fichier `.rq` dans `queries/` (ou désigner un autre dossier par
`--queries-dir`). Les premières lignes sont des commentaires « clé : valeur » :

```sparql
# title: Offres d'un produit
# category: accès ponctuels
# mix: yes        # fait partie du mélange du test de débit
# ordered: yes    # ORDER BY total : la suite des lignes est comparée
PREFIX v: <http://bench.example/v#>
SELECT ?offer ?price WHERE { ?offer v:product %product% ; v:price ?price } ORDER BY ?price ?offer
```

Paramètres disponibles : `%person%`, `%org%`, `%product%`, `%category%`, `%country%`, `%graph%`
(IRI tirées dans le jeu de données ; un chiffre final, comme `%person2%`, donne un second tirage),
`%age%`, `%year%`, `%rating%`, `%lang%`, `%word%`, `%sector%`, `%tag%`. Autres clés : `rdf12: yes`
(la requête demande les données RDF 1.2) et `compare: no` (résultat non comparable, comme `DESCRIBE`).

**Ajouter une sonde.** Une ligne dans `benchlib/probes.py`, sous la catégorie voulue.

**Ajouter un moteur.** Tout moteur qui sert le SPARQL Protocol et le Graph Store Protocol sur
`127.0.0.1` peut être comparé. Le décrire dans un fichier JSON passé par `--engines-file`, puis le
nommer dans `--engines` :

```json
{
  "mon-moteur": {
    "serve": ["/chemin/serveur", "--data", "{dir}", "--port", "{port}"],
    "load": ["/chemin/chargeur", "--data", "{dir}", "{file}"],
    "version": ["/chemin/serveur", "--version"],
    "query": "/sparql", "update": "/update", "store": "/data",
    "notes": "ce qu'il faut savoir de sa configuration"
  }
}
```

```sh
scripts/benchmark.sh --engines-file moteurs.json --engines rusted-store,oxigraph,mon-moteur
```

`{dir}` est un dossier vide que le banc fournit, `{port}` un port libre, `{file}` un fichier
N-Quads, `{timeout}` le délai par requête. `serve_memory` (facultatif) lance le moteur sans
stockage ; à défaut, `serve` reçoit un dossier temporaire. Le chemin `store` doit accepter un
document N-Quads en `POST` et rendre tout le jeu de données en N-Quads sur `GET`. Seuls rusted-store
et Oxigraph ont été essayés.

Les moteurs intégrés sont décrits de la même façon dans `benchlib/engines.py` ; `rusted-store-disque`
y est l'exécutable `rusted` lancé avec `--storage disk`. Sans Oxigraph,
`--engines rusted-store,rusted-store-disque` prend le second moteur pour référence : les réponses du
mode mémoire sont alors comparées à celles du mode disque.

## Ce que le banc a appris d'Oxigraph 0.5.13

Relevés en mettant le banc au point, utiles pour lire les rapports ; chacun correspond à une sonde
ou à une précaution du banc.

| Constat | Conséquence pour le banc |
|---|---|
| Les littéraux numériques sont normalisés au stockage : `"01"^^xsd:integer` devient `"1"`, `"12.0"^^xsd:decimal` devient `"12"`, `"7"^^xsd:int` devient `"7"^^xsd:integer`. | Le jeu de données n'emploie que des formes stables ; deux sondes montrent le comportement de chaque moteur. |
| Un chemin alternatif `(p\|q)` ne rend qu'une solution quand les deux branches mènent au même nœud, là où la spécification (§ 18.4, `AlternativePath` : union) en donne deux. | Le générateur n'engendre pas d'alternative pouvant mener deux fois au même nœud ; deux sondes le vérifient. |
| `<` et `>` ne sont pas définis sur les booléens. | Le générateur ne compare pas de booléens ; une sonde le vérifie. |
| `CONSTRUCT` peut écrire plusieurs fois le même triplet. | Les graphes sont comparés comme des ensembles. |
| `COPY` et `ADD` depuis un graphe absent réussissent même sans `SILENT`, là où rusted-store les refuse ; `MOVE` sans `SILENT` est refusé par les deux moteurs. La spécification admet l'un et l'autre (« the service MAY return failure if the input graph does not exist »). | Le générateur crée d'abord le graphe source. |
| `COPY`, avec ou sans `SILENT`, et `MOVE SILENT` depuis un graphe absent suppriment la destination ; rusted-store la laisse intacte. Après `COPY` ou `MOVE` depuis un graphe vide, la destination n'existe pas, et `ADD` depuis un graphe vide ne crée pas la sienne ; rusted-store la garde ou la crée, vide. Un graphe vidé par `DELETE` ou `CLEAR` continue d'exister, vide, dans les deux moteurs. | `CREATE` et `CLEAR` sans `SILENT` ne sont tirés qu'après avoir fixé l'existence du graphe, `DROP` toujours avec `SILENT` ; seuls les quads sont comparés, non la liste des graphes vides. |
| Une mise à jour envoyée par `GET` reçoit la description du service (200) sans être appliquée ; la suite de tests du protocole attend un refus (4xx). | Une sonde. |
| Un `ORDER BY` sur une variable pouvant prendre tous les nœuds d'un graphe (IRI, nœuds anonymes, littéraux de tous types) a arrêté le serveur une fois (« user-provided comparison function does not correctly implement a total order ») ; non reproduit isolément. | Le générateur ne trie pas de telles variables, dont l'ordre relatif est de toute façon libre ; le pilote relance un serveur qui ne répond plus et le signale. |
| L'option `--timeout-s` crée un fil d'exécution par requête, qui vit toute la durée du délai : à haut débit, le serveur atteint la limite de fils du système. | Oxigraph est lancé sans cette option ; le délai est tenu par le client, qui relance le serveur. |

## Outils du mode disque

**Mémoire résidente** (`disk_memory.py`). Vérifie que la mémoire du mode disque est bornée par son
budget et non par le volume des données (documents `docs/disque/01`, § D1.4, et `docs/disque/03`,
objectifs CD-01 à CD-03) :

```sh
python3 bench/disk_memory.py                      # budget de 16 Mio, le minimum
python3 bench/disk_memory.py --budget 64M --clients 8 --out rapport.md
```

Le script engendre un jeu de données dont les fichiers pèsent plus de dix fois le budget, le charge
par `rusted load`, puis lance le serveur et relève sa mémoire résidente (`VmRSS`, `VmHWM` de `/proc`)
au repos, après des requêtes ponctuelles, après le corpus du banc, sous une charge à plusieurs clients,
après un export complet et après des écritures. Chaque relevé est comparé à la borne annoncée :
1,25 × budget + 32 Mio au repos et en chargement, augmentée du plafond par requête pour chaque requête
simultanée. Code de retour : 0 si toutes les bornes sont tenues, 1 sinon, 2 si les fichiers pèsent moins
de dix fois le budget. Linux seulement. Des rapports sont versionnés dans
[`docs/disque/mesures/`](../docs/disque/mesures/).

**Comparaison de deux exécutables** (`compare_bench.py`). Lance deux exécutables `rusted` sur
`rusted bench`, plusieurs fois, par paires — l'un juste après l'autre, dans un ordre alterné — ; sert à
vérifier qu'un changement ne dégrade pas les performances (objectif CD-11 du mode disque : le mode mémoire
ne perd pas plus de 10 % à l'ajout du mode disque) :

```sh
python3 bench/compare_bench.py avant/rusted apres/rusted
python3 bench/compare_bench.py avant/rusted apres/rusted --runs 25 -- --storage disk
```

Chaque mesure est donnée par sa médiane et son étendue, de chaque côté. L'écart est jugé paire par
paire : chaque paire d'exécutions donne un rapport de coût, temps après sur temps avant (un débit est
ramené à un temps) ; le tableau donne la médiane de ces rapports et son intervalle de confiance à 95 %,
tiré des statistiques d'ordre — il ne suppose rien de la forme du bruit, et son niveau est exact.

Le verdict porte sur l'intervalle, non sur la médiane : sur une machine partagée, une médiane franchit
un seuil par hasard — une comparaison sur quatre l'a fait pendant la mise au point de la sauvegarde des
triplets déduits ([mesures](../docs/inference/mesures/sans-inference-sauvegarde.md)), et le débit du
parcours brut d'un index a varié de ± 25 % d'une exécution à l'autre pendant celle du mode disque. Une
mesure porteuse d'un objectif est :

- **dégradée** si tout l'intervalle est au-delà du seuil (`--threshold`, 10 % par défaut) ;
- **non départagée** si l'intervalle contient le seuil — ces exécutions ne disent ni qu'elle le
  franchit, ni qu'elle le tient ; c'est aussi le verdict sous six exécutions, où aucun intervalle
  n'atteint 95 % ;
- tenue sinon.

Sous le tableau vient l'**écart d'ensemble** : la moyenne géométrique des rapports de coût de toutes les
mesures de temps, prise paire par paire, avec le même intervalle. Elle est « dans le bruit » si
l'intervalle contient 1. Le bruit propre à chaque mesure s'y compense : elle départage des écarts de
quelques pour cent qu'aucune mesure ne départage seule.

Code de retour : 1 si une mesure porteuse d'un objectif est dégradée ; sinon 2 si l'une d'elles n'est pas
départagée — reprendre alors avec davantage d'exécutions (`--runs`, 15 par défaut) ; sinon 0. L'écart
d'ensemble n'entre pas dans le code de retour : à cent exécutions il établit un écart d'un pour cent, que
le seul déplacement du code machine d'une construction à l'autre suffit à produire — il est à lire, non à
faire échouer une comparaison. Les essais du verdict sont dans `test_compare_bench.py`.

**Placement du code.** L'intervalle garde du bruit de la machine. Il ne garde pas d'un écart qui tient aux
deux exécutables eux-mêmes et se répète à chaque exécution, et le plus courant est le placement du code
machine : une boucle courte va plus ou moins vite selon l'adresse où l'éditeur de liens la range, et toute
modification, même sans rapport avec elle, déplace ce qui la suit. Le parcours complet d'un index (CP-04,
CD-07) y est sensible : pendant la consolidation de l'inférence, il est sorti dégradé de 15 % en mode
mémoire et de 18 % en mode disque, entre deux exécutables où son code était le même, instruction pour
instruction, à 1 136 octets de distance
([mesures](../docs/inference/mesures/sans-inference-consolidation.md)).

Une mesure de temps *dégradée* se confirme donc avant de conclure, sur deux exécutables dont chaque
fonction commence à une adresse multiple de 64 octets :

```sh
git worktree add /tmp/arbre-avant <révision d'avant>
(cd /tmp/arbre-avant && RUSTFLAGS="-C llvm-args=-align-all-functions=6" CARGO_TARGET_DIR=/tmp/avant cargo build --release -p rusted-cli)
RUSTFLAGS="-C llvm-args=-align-all-functions=6" CARGO_TARGET_DIR=/tmp/apres cargo build --release -p rusted-cli
python3 bench/compare_bench.py /tmp/avant/release/rusted /tmp/apres/release/rusted --runs 30
```

Si l'écart disparaît, il tenait au placement et non au code. S'il demeure, le code devient le premier
suspect, sans que ce soit acquis : l'alignement des fonctions n'efface qu'une part du placement — l'ordre
des fonctions et l'adresse des boucles qu'elles contiennent diffèrent toujours d'un exécutable à l'autre.
Dans les deux cas, l'exécutable ordinaire reste aussi lent qu'il a été mesuré : la vérification dit d'où
vient l'écart, non qu'il n'existe pas.

Cette option est passée telle quelle à LLVM, sans engagement du compilateur, et les exécutables qu'elle
donne, plus gros de 2,5 %, ne servent qu'à cette comparaison : ce ne sont pas ceux que l'on publie. Le
rapport rappelle la vérification, sous le tableau, dès qu'une mesure de temps porteuse d'un objectif est
dégradée.

## Mesurer l'inférence

Trois scripts de mesure et un générateur, hors du banc comparatif — Oxigraph, la référence, n'a pas d'inférence (voir
[`docs/inference/`](../docs/inference/05-planification.md#i55-mesures)).

**Jeu de type LUBM** (`lubm.py`). Des universités synthétiques à la manière du *Lehigh University
Benchmark* — départements, enseignants, étudiants, cours, publications, environ 100 000 à 130 000 triplets
par université — avec un schéma ramené à RDFS : hiérarchies de classes et de propriétés, domaines,
co-domaines. Les données n'énoncent que les classes et les propriétés les plus précises ; les douze requêtes
(celles de LUBM dont le sens se garde sous RDFS) demandent les plus générales. Le générateur et le schéma
diffèrent de ceux de LUBM : les chiffres ne sont pas comparables aux résultats publiés.

```sh
python3 bench/lubm.py --universities 5 --output lubm.nt
```

**Coût de l'inférence** (`inference.py`). Charge le jeu, puis relève : sous chaque régime, le nombre de
triplets déduits, les tours du point fixe, la durée du calcul et sa mémoire (par `rusted query
--entailment-stats --entailment-save off`, dans un processus neuf : c'est le calcul qui est mesuré, non la
relecture d'une sauvegarde) ; puis, par un serveur qui garde les fermetures, le nombre de
réponses et la durée médiane de chaque requête sans inférence, sous `rdfs` et sous `rhodf`.

```sh
python3 bench/inference.py --universities 1
python3 bench/inference.py --universities 20 --runs 3 --storage disk --report rapport.md
```

Il demande l'exécutable compilé (`cargo build --release`) et Linux pour la mémoire résidente. Des rapports
sont versionnés dans [`docs/inference/mesures/`](../docs/inference/mesures/) ; `lubm.md` est celui de la
version simple, que `--engine reference` reproduit.

**Tenue à jour des triplets déduits** (`maintenance.py`). Un serveur reçoit une suite de douze écritures —
ajouts et retraits de 3, 3 000 puis 30 000 triplets, retrait et ajout d'une sous-classe puis d'un domaine du
schéma, `INSERT … WHERE` et `DELETE … WHERE` sur des triplets déduits — et, après chacune, une requête sous
inférence. La suite est jouée sous le moteur de référence, qui recalcule les triplets déduits après chaque
écriture, et sous le moteur incrémental, qui les met à jour ; sous `rdfs` et sous `rhodf` ; chaque fois sur
une copie neuve du magasin. Le rapport donne la durée du premier calcul, celle de la requête qui suit chaque
écriture, et la mémoire résidente des serveurs.

C'est aussi un contrôle de justesse : à la fin de la suite, tout ce que rendent les deux serveurs est
comparé, par une empreinte indépendante de l'ordre des lignes, et le script échoue au premier écart. Le
travail `tenue` des campagnes de l'intégration continue le joue ainsi.

```sh
python3 bench/maintenance.py --universities 1
python3 bench/maintenance.py --universities 5 --runs 3 --storage disk --report rapport.md
```

Rapport versionné : [`docs/inference/mesures/maintenance.md`](../docs/inference/mesures/maintenance.md). Le
serveur du moteur incrémental sauvegarde ses triplets déduits, comme il le fait par défaut ; `--save off` l'en
empêche, pour mesurer la tenue à jour seule.

**Sauvegarde des triplets déduits** (`restart.py`). Deux volets, sous `rdfs` et sous `rhodf`. *Commandes* :
`rusted query` dans un processus neuf — sans inférence ; premier calcul, sauvegarde désactivée puis active ;
relecture — puis `rusted checkpoint`, sans et avec fichiers de triplets déduits. *Serveur* : vingt écritures
de 6 000 triplets qu'aucune requête sous inférence ne sépare, un arrêt brutal (SIGKILL), un redémarrage ;
sauvegarde désactivée, puis active. Le rapport donne la durée des écritures et le nombre de réécritures du
fichier, le délai avant que le serveur redémarré réponde, la part de la relecture, et la durée de sa première
requête sous inférence.

C'est aussi un contrôle de justesse : après le redémarrage, tout ce que rendent le serveur qui a relu ses
triplets déduits et celui qui les a recalculés est comparé, par la même empreinte que ci-dessus, et le script
échoue au premier écart. Le travail `tenue` des campagnes de l'intégration continue le joue ainsi, dans les
deux modes de stockage.

```sh
python3 bench/restart.py --universities 1
python3 bench/restart.py --universities 20 --runs 3 --storage disk --storage-memory 16M --report rapport.md
```

Rapport versionné : [`docs/inference/mesures/sauvegarde.md`](../docs/inference/mesures/sauvegarde.md). Les
durées n'ont de sens que si la machine n'est pas suspendue pendant la mesure.

**Moteur arrière** (`backward.py`). Le moteur arrière (`--entailment-engine backward`) ne garde aucun triplet
déduit et prouve à la demande ceux qu'un motif demande ; le script le mesure face au moteur incrémental, là
où ils diffèrent. *Une commande* : `rusted query` dans un processus neuf, sous `rdfs` — sans inférence ;
moteur incrémental qui calcule, puis qui relit son fichier ; moteur arrière. *Un serveur* : chaque requête
sous `rdfs` et sous `rhodf`, le serveur en régime ; les questions prouvées sujet par sujet, et celles qui
demandent toute la fermeture ; la mémoire résidente. *Écrire, puis interroger* : la suite d'écritures de
`maintenance.py`, suivie chaque fois d'une requête sélective et d'une requête qui lit une relation entière.

C'est aussi un contrôle de justesse : chaque requête doit rendre le même nombre de lignes sous les deux
moteurs, et, à la fin de la suite d'écritures, tout ce que rendent les deux serveurs est comparé par la même
empreinte que ci-dessus ; le script échoue au premier écart.

```sh
python3 bench/backward.py --universities 1
python3 bench/backward.py --universities 5 --runs 3 --storage disk --report rapport.md
```

Rapport versionné : [`docs/inference/mesures/chainage-arriere.md`](../docs/inference/mesures/chainage-arriere.md).
`inference.py` accepte aussi `--engine backward` : son premier tableau donne alors le relevé de chaque graphe
à la place du calcul d'une fermeture.

## Vérifier le banc lui-même

```sh
python3 -m unittest discover -s bench     # 53 essais : lecture, forme canonique, isomorphisme, générateurs, verdicts
```

La comparaison de résultats est le cœur de la confiance dans le banc : ces essais vérifient qu'elle
reconnaît deux graphes isomorphes, distingue deux graphes qui ne le sont pas, compare les nombres par
valeur et les autres littéraux tels qu'ils sont écrits, et que les générateurs sont déterministes. Huit
d'entre eux portent sur le verdict de `--fail-on-differences` : un écart donne le code 1, et une
comparaison incomplète ou vide ne passe pas pour un accord. Vingt-trois portent sur la comparaison de deux
exécutables (`test_compare_bench.py`) : les rangs de l'intervalle de confiance et le niveau qu'il tient sur
des tirages, les rapports de coût, chaque verdict et son code de retour, l'écart d'ensemble.

## Limites

- Les suites du W3C ne sont exécutées que sur rusted-store (dans ses deux modes de stockage).
- Le mode disque est mesuré sur un jeu qui tient dans son cache et dans la mémoire de la machine : le
  comportement sur des données plus grandes que la mémoire est mesuré ailleurs (`rusted bench --storage
  disk`, `disk_memory.py`), et sans disque lent.
- Pas de jeu de données réel ni de banc normalisé (BSBM, LUBM, WatDiv) : les données sont celles du
  générateur, et le banc n'a pas été exécuté au-delà d'un million de triplets.
- Le client et les serveurs partagent la machine ; aucune mesure en réseau.
- Pas d'essai d'endurance : le test de débit dure quelques secondes.
- La mémoire est relevée dans `/proc` (Linux) ; ailleurs, seule la mémoire résidente courante est connue.
