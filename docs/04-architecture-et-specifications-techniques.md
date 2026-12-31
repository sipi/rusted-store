# 4. Architecture et spécifications techniques détaillées

> Document 4/5. Décrit *comment* rusted-store satisfait les exigences du [document 1](01-specifications-fonctionnelles.md)
> dans le cadre du [document 3](03-contraintes-techniques.md), en appliquant les décisions du
> [document 2](02-etat-de-l-art.md). L'état d'avancement réel de chaque composant est tenu dans le
> [document 5](05-planification.md).

## 4.1 Vue d'ensemble

```
            ┌──────────────┐   ┌──────────────────┐   ┌───────────────────┐
 Interfaces │  rusted-cli  │   │  rusted-server   │   │ rusted-testsuite  │
            │ (bin rusted) │   │ HTTP : SPARQL,GSP│   │ harnais W3C       │
            └──────┬───────┘   └────────┬─────────┘   └─────────┬─────────┘
                   └────────────┬───────┴───────────────────────┘
                         ┌──────▼───────┐
 Façade                  │ rusted-store │  Store : open, load, dump, query, update
                         └──┬───────┬───┘
               ┌────────────▼─┐   ┌─▼──────────────┐
 Moteurs       │ rusted-sparql│──▶│ rusted-storage │  dictionnaire, index LSM,
               │ analyse, plan│   │                │  transactions, WAL
               │ évaluation   │   └───────┬────────┘
               └──────┬───────┘           │
               ┌──────▼───────┐           │
 Formats       │  rusted-io   │  N-Triples, N-Quads, Turtle, TriG, RDF/XML, JSON, XML
               └──────┬───────┘           │
               ┌──────▼───────────────────▼──┐
 Socle         │        rusted-model         │  termes RDF 1.2, IRI, types XSD
               └─────────────────────────────┘
```

Un espace de travail Cargo, huit *crates*, un graphe de dépendances acyclique strictement descendant. Aucune
dépendance externe. Toutes les crates portent `#![forbid(unsafe_code)]`.

| Crate | Responsabilité | Dépend de |
|---|---|---|
| `rusted-model` | Termes, triplets, quads ; IRI (analyse, résolution) ; étiquettes de langue ; valeurs XSD (entiers, décimaux, flottants, booléens, dates, durées) | — |
| `rusted-io` | Analyseurs et sérialiseurs RDF ; mini-analyseurs JSON et XML | model |
| `rusted-storage` | Encodage des termes, dictionnaire, index, instantanés, transactions, persistance | model |
| `rusted-sparql` | Analyse SPARQL, algèbre, optimisation, évaluation, formats de résultats, mises à jour ; expressions rationnelles, hachage | model, io, storage |
| `rusted-store` | API publique unifiée | model, io, storage, sparql |
| `rusted-server` | Serveur HTTP/1.1, SPARQL Protocol, Graph Store Protocol | store |
| `rusted-cli` | Exécutable `rusted`, banc de mesure | io, storage, store, server |
| `rusted-testsuite` | Exécution des manifestes W3C, isomorphisme de graphes, rapport de conformité ; les tests de protocole s'exécutent contre un vrai serveur | model, io, storage, sparql, store, server |

## 4.2 Modèle de données (`rusted-model`)

```rust
pub struct NamedNode(Box<str>);                 // IRI absolue
pub struct BlankNode(Box<str>);                 // identifiant local
pub enum   Direction { Ltr, Rtl }
pub struct Literal { /* forme lexicale + Simple | Lang{lang, dir} | Typed(datatype) */ }
pub enum   Term      { NamedNode(..), BlankNode(..), Literal(..), Triple(Box<Triple>) }
pub enum   Subject   { NamedNode(..), BlankNode(..) }
pub struct Triple    { pub subject: Subject, pub predicate: NamedNode, pub object: Term }
pub enum   GraphName { DefaultGraph, NamedNode(..), BlankNode(..) }
pub struct Quad      { pub subject: Subject, pub predicate: NamedNode, pub object: Term, pub graph_name: GraphName }
```

Invariants garantis par les constructeurs : étiquette de langue bien formée et en minuscules ; un littéral typé
`xsd:string` est un littéral simple ; `rdf:langString`/`rdf:dirLangString` ne s'obtiennent que par une étiquette.
La structure rend non représentables les triplets illégaux (terme-triplet ou littéral en sujet). `Display` produit la
syntaxe N-Triples 1.2 ; l'égalité structurelle (`Eq`, `Hash`) coïncide avec l'égalité des termes RDF 1.2.

Sous-modules : `iri` (RFC 3986/3987 : analyse en composantes, résolution de référence § 5.2, suppression des segments
`.`/`..`), `vocab` (constantes `rdf:`, `rdfs:`, `xsd:`), `xsd` (types valeur : `Decimal` en virgule fixe i128 à
18 décimales, `DateTime`, `Date`, `Time`, `Duration`… avec analyse, forme canonique, comparaison partielle).

## 4.3 Formats (`rusted-io`)

- **N-Triples / N-Quads** : analyseur ligne à ligne dédié, strict (les abréviations Turtle sont des erreurs),
  conçu pour le débit : une passe sur les octets, pas de table de préfixes, tampon de ligne réutilisé.
- **Turtle / TriG** : un seul analyseur à descente récursive, paramétré par le format, au-dessus d'un analyseur
  lexical commun. Il suit les productions de `turtle.bnf` / `trig.bnf`. Les triplets sont émis au fil de l'analyse
  vers un récepteur (`FnMut(Quad)`), y compris ceux issus du sucre syntaxique :
  `<< s p o ~ r >>` émet `r rdf:reifies <<( s p o )>>` ; `s p o {| a b |}` émet le triplet, le triplet réifiant et
  les annotations ; un réificateur omis est un nœud anonyme neuf.
- **RDF/XML** : au-dessus du mini-analyseur XML (espaces de noms, entités prédéfinies et numériques, CDATA).
  L'arbre XML partage l'IRI d'un espace de noms entre tous les éléments et attributs qui l'emploient : sa taille
  est proportionnelle au texte, quelle que soit la longueur des IRI déclarées.
- **Lecture en temps linéaire**, quelle que soit la forme du document : la position (ligne, colonne) est tenue à
  jour au fil de l'analyse, jamais recomptée ; les préfixes d'espaces de noms sont résolus par une table de
  hachage ; les attributs répétés sont détectés par tri. Un document XML sur une seule ligne, ou une balise
  portant des dizaines de milliers d'attributs ou de déclarations, se lit aussi vite qu'un autre.
- **Lecture sous borne de mémoire** : `parse_str_within` reçoit le nombre d'octets que les structures de
  l'analyse peuvent occuper en plus du texte — arbre XML compté d'après les capacités réelles de ses vecteurs,
  table des préfixes de Turtle et de TriG — et échoue par `BoundedParseError::TooLarge` au-delà. Les lecteurs
  JSON (`JsonReader`, lecture pas à pas) et XML (`parse_bounded`, qui remet chaque élément à un filtre dès sa
  fermeture) permettent de décoder un long document sans jamais en tenir l'arbre entier.
- **Sérialiseurs** : N-Triples/N-Quads canoniques ; Turtle/TriG avec préfixes et regroupement sujet/prédicat.
- Erreurs : `SyntaxError { line, column, message }`. Profondeur d'imbrication bornée.
- Les identifiants de nœuds anonymes produits par les analyseurs sont ceux du document ; leur renommage en nœuds
  neufs est fait par le chargeur du store (portée = un chargement).

## 4.4 Stockage (`rusted-storage`)

> Cette section décrit le **mode mémoire**, mode par défaut : tout le jeu de données est en mémoire vive, le
> disque n'assure que la durabilité. Le **mode disque**, où les données sont dans des fichiers lus à la demande
> et la mémoire du stockage bornée par un budget, réemploie ces structures — identifiants, index à niveaux,
> état, transactions — et les prolonge sur disque ; il est décrit dans
> [`disque/04-architecture-et-specifications-techniques.md`](disque/04-architecture-et-specifications-techniques.md).

### 4.4.1 Identifiant de terme

Un terme est un `u64` : 4 bits de sorte, 60 bits de charge utile. `0` est réservé (« non lié » dans une solution ;
« graphe par défaut » en position graphe).

```
 63    60 59                40 39                                   0
┌────────┬────────────────────┬──────────────────────────────────────┐
│ sorte  │   aux (20 bits)    │        chaîne (40 bits)              │
└────────┴────────────────────┴──────────────────────────────────────┘
```

| Sorte | Charge utile |
|---|---|
| IRI | identifiant de chaîne |
| Littéral `xsd:string` | identifiant de chaîne (forme lexicale) |
| Littéral à langue | `aux` = identifiant du couple (langue, direction) ; chaîne = forme lexicale |
| Littéral typé | `aux` = identifiant du type de données ; chaîne = forme lexicale |
| Entier en ligne | valeur sur 60 bits, biaisée (valeur + 2⁵⁹) : l'ordre des identifiants est l'ordre numérique. Réservé aux formes lexicales canoniques de `xsd:integer`. |
| Booléen en ligne | 0 / 1 (formes canoniques `false` / `true`) |
| Nœud anonyme | compteur 60 bits |
| Terme-triplet | indice dans la table des termes-triplets |

Le bit de poids fort du champ chaîne, du champ `aux` et de l'indice de terme-triplet marque un élément **local à une
requête** (terme calculé absent du store, cf. § 4.5.5). Propriété fondamentale : *deux identifiants sont égaux si et
seulement si les termes RDF sont égaux*. Elle tient parce que les chaînes sont internées, les étiquettes de langue
normalisées, et les formes en ligne réservées aux formes canoniques.

### 4.4.2 Dictionnaire

- **Interneur de chaînes** : les textes vivent dans des **blocs immuables** (`Box<str>`), publiés par l'écrivain
  au plus tard à la validation de la transaction ; un vecteur ajout-seul donne, pour chaque chaîne, son bloc et sa
  position ; une table de hachage à adressage ouvert ne contient que des identifiants (les chaînes ne sont
  stockées qu'une fois).
- **Tables auxiliaires** : types de données (avec leur *sorte* précalculée : entier, décimal, double, date… pour
  décoder sans comparer d'IRI), couples (langue, direction), termes-triplets `[s, p, o]`.
- **Accès concurrent** : le dictionnaire est ajout-seul et ses identifiants sont stables. Les lectures par
  identifiant (`id → chaîne`) sont **sans verrou**, grâce à des vecteurs ajout-seul à compartiments de taille
  géométrique jamais déplacés. Ces vecteurs sont écrits en Rust sûr (cases `AtomicU64` ou `OnceLock`, longueur
  publiée après l'écriture de l'élément) : le module à blocs `unsafe` prévu à l'origine n'a pas été nécessaire.
  Les recherches inverses (`chaîne → id`) passent par un verrou lecteurs-écrivain, pris brièvement à la
  planification d'une requête et par lots lors des chargements.
- Une transaction abandonnée peut laisser des chaînes orphelines ; elles sont inoffensives (jamais référencées).
- Les nœuds anonymes sont des compteurs : leur étiquette d'origine n'est pas conservée, et l'export leur donne
  une étiquette dérivée du compteur.

### 4.4.3 Index : permutations LSM

Quads du graphe par défaut : clés `[u64; 3]` selon **SPO, POS, OSP**. Quads des graphes nommés : clés `[u64; 4]`
selon **GSPO, GPOS, GOSP, SPOG, POSG, OSPG**. Tout motif de quad (seize combinaisons) se ramène à un parcours de
préfixe.

Chaque permutation est un `LsmIndex<N>` : une liste de **niveaux immuables** partagés (`Arc`), du plus récent au
plus ancien, de capacités géométriques (4 096 × 16ⁱ entrées). Un niveau porte deux tableaux triés sans doublon :
`adds` et `dels`. Ensemble visible = repli, du plus ancien au plus récent, de `(visible \ dels) ∪ adds`.

Préconditions d'une application de lot (garanties par la transaction) : toute clé ajoutée est invisible, toute clé
supprimée est visible. Fusion d'un niveau récent `(A₂, D₂)` dans un niveau ancien `(A₁, D₁)` :

```
A = (A₁ \ D₂) ∪ A₂          D = D₁ ∪ (D₂ \ A₁)          (D = ∅ s'il n'existe aucun niveau plus ancien non vide)
```

Algorithme d'application : fusionner le lot dans le niveau 0 ; tant que le niveau *i* dépasse sa capacité, le
fusionner dans le niveau *i+1* et le vider. Coût amorti par clé : O(16 · nombre de niveaux) copies ; un lot massif
sur store vide « traverse » les niveaux vides sans copie.

Deux règles tiennent la mémoire d'un index à celle de son contenu :

- les tableaux d'un niveau sont **ajustés à leur contenu** : un lot ne garde pas la capacité que sa constitution
  a laissée (croissance par doublement, doublons écartés), ni une fusion la place des clés qu'elle retire ;
- une suppression en attente (`dels`) occupe une clé et en masque une autre, plus ancienne. Quand leur nombre
  dépasse **le quart des clés visibles**, l'application fusionne tous les niveaux : elles disparaissent avec
  les clés qu'elles masquent. Les clés mortes restent ainsi sous la moitié des clés visibles, pour un coût
  amorti constant par suppression (une fusion complète n'a lieu qu'après un nombre de suppressions
  proportionnel à la taille de l'index). En deçà du seuil, la mémoire des clés supprimées n'est rendue qu'à la
  fusion suivante de leur niveau ; `Store::optimize` la force.

**Mémoire transitoire d'une écriture.** Un niveau réécrit coexiste avec son ancienne version jusqu'à la
validation, puisque l'état publié la référence encore. Une écriture occupe donc en plus, le temps de sa
validation, la taille des niveaux qu'elle réécrit : rien quand le lot devient un niveau à lui seul, jusqu'à une
fois la taille des index quand la fusion atteint le dernier niveau. Mesures : [`performances.md`](performances.md),
§ 4.

Opérations de lecture (toutes sans allocation hors création du curseur) :

| Opération | Algorithme | Coût |
|---|---|---|
| `contains(k)` | Du plus récent au plus ancien : dans `adds` → vrai ; dans `dels` → faux | O(L log n) |
| `count(préfixe)` | Σ `adds` dans la plage − Σ `dels` dans la plage (exact, grâce aux préconditions) | O(L log n) |
| `range(préfixe)` | Fusion à k voies des plages `adds` ; une clé du niveau *i* est écartée si elle figure dans `dels` d'un niveau plus récent. Chemin rapide quand un seul niveau est concerné : simple parcours de tranche. | O(log n + résultat) |

Les parcours sont des itérateurs qui empruntent l'index. Un sondeur (`prober`) réutilise la position de la
recherche précédente pour tester une suite de clés triées (normalisation des lots d'une transaction). Le
repositionnement d'un parcours en cours (`seek`), brique des jointures par fusion, n'est pas exposé.

### 4.4.4 État, instantanés et transactions

```rust
struct State {               // immuable une fois publié
    spo, pos, osp: LsmIndex<3>,
    gspo, gpos, gosp, spog, posg, ospg: LsmIndex<4>,
    graphs: LsmIndex<1>,          // graphes nommés existants, vides compris
}
```

- `Storage::snapshot()` clone un `Arc<State>` sous un verrou tenu quelques nanosecondes.
- `Storage::transaction()` prend le verrou d'écriture (écrivain unique) et part de l'état courant.
- La transaction accumule ajouts et suppressions **normalisés** (un ajout de quad déjà visible, une suppression de
  quad absent sont écartés ; ajout puis suppression s'annulent). `flush()` applique le lot à l'état de travail,
  privé, qui peut servir d'instantané pour la suite de la même transaction (une opération SPARQL Update voit les
  précédentes).
- `commit()` : journalise, puis publie l'état de travail par échange du pointeur. L'abandon consiste à ne rien
  publier.
- **Chargement massif** : les quads encodés sont accumulés dans des vecteurs, triés et dédoublonnés une fois par
  permutation — les permutations sont construites **en parallèle** (`std::thread::scope`). `insert_batch` et
  `remove_batch` reçoivent des vecteurs déjà rangés par famille d'index (triplets du graphe par défaut, quads
  des graphes nommés), repris sans copie : c'est la voie des mises à jour SPARQL.

### 4.4.5 Statistiques pour l'optimiseur

- Cardinalité exacte de tout motif à préfixe constant : `count(préfixe)`.
- Éventail moyen d'un motif dont certaines positions seront liées à l'exécution : mesuré sur un échantillon. Parmi
  les 128 premières correspondances du préfixe constant, une sur seize est retenue ; pour chacune, les positions
  liées sont remplacées par ses valeurs et la cardinalité exacte du motif obtenu est lue dans l'index. La moyenne
  de ces cardinalités est le coût estimé. (L'estimateur de Horvitz-Thompson du nombre de valeurs distinctes,
  envisagé à l'origine, et le cache des statistiques n'ont pas été nécessaires : le nombre d'estimations par
  requête est proportionnel au nombre de motifs.)

### 4.4.6 Persistance

Répertoire de données :

```
LOCK                 verrou consultatif (File::try_lock)
checkpoint.bin       dernier point de contrôle complet
wal-<seq>.log        journal des transactions postérieures
```

- **Enregistrement WAL** (une transaction) : `longueur u32 | CRC-32 u32 | charge`. La charge contient les entrées de
  dictionnaire créées depuis le dernier enregistrement (chaînes, types, langues, termes-triplets, compteur de nœuds
  anonymes), puis les quads ajoutés et supprimés (identifiants), puis les graphes créés/supprimés. Le dictionnaire
  étant ajout-seul et déterministe, rejouer les enregistrements dans l'ordre restitue les mêmes identifiants.
- **Point de contrôle** : en-tête (magique, version de format, numéro de séquence du prochain WAL), dictionnaire
  complet, permutation primaire de chaque famille (SPO et GSPO), graphes explicites, CRC global. Les autres
  permutations sont reconstruites par tri à l'ouverture (en parallèle) : fichier trois à neuf fois plus petit et
  impossibilité d'index incohérents, au prix d'un temps d'ouverture plus long.
- **Procédure** : écrire `checkpoint.tmp`, `fsync`, renommer, `fsync` du répertoire, ouvrir le WAL suivant,
  supprimer l'ancien. **Reprise** : charger le point de contrôle s'il existe, rejouer le journal qui porte le
  numéro de séquence inscrit dans ce point de contrôle (les journaux d'autres numéros lui sont antérieurs et sont
  supprimés), s'arrêter au premier enregistrement invalide (fin tronquée) et couper le fichier à cet endroit.
- Un point de contrôle est écrit quand le journal dépasse 64 Mio, quand une transaction modifie plus de 2²⁰ quads
  (elle est alors validée par le point de contrôle lui-même, sans passer par le journal), ou à la demande
  (`Store::checkpoint`, `rusted checkpoint`).
- **Erreurs d'écriture** (disque plein, support défaillant ; EF-STO-12). Une écriture de fichier qui échoue fait
  échouer la transaction ou le point de contrôle en cours, et eux seuls : l'état publié ne change pas, les
  lectures continuent, et l'écriture suivante a lieu sans réouverture.
  - *Journal* : l'enregistrement s'écrit à la position que le magasin tient pour la longueur du journal, et le
    journal y est ramené après un échec — ce que le système avait écrit de l'enregistrement disparaît.
  - *Point de contrôle* : le fichier `checkpoint.tmp` inachevé est supprimé aussitôt, car il occupe la place qui a
    peut-être manqué. Une transaction qui passe par un point de contrôle — journal au-delà de son seuil, ou plus
    de 2²⁰ quads modifiés — échoue avec lui, même si le journal aurait pu la porter.
  - *Réouverture exigée* : dans deux cas, le magasin refuse en outre d'écrire jusqu'à sa réouverture, et le dit à
    chaque écriture. Le journal n'a pas pu être ramené à sa longueur — le refus est alors une précaution, celle du
    mode disque, sur un support qui vient de refuser deux opérations de suite : l'écriture suivante recouvrirait
    ce qui est resté. Ou le point de contrôle est en place sans que le journal qui le suit ait pu être créé — la
    transaction qui a entraîné ce point de contrôle y figure, et elle est acquittée.
  - *Limites* : une transaction refusée dont l'enregistrement a été écrit en entier, n'a pas pu être synchronisé,
    puis n'a pas pu être retiré du journal, est retrouvée à la réouverture que le magasin exige alors. Les chaînes
    qu'une transaction refusée a ajoutées au dictionnaire partent avec l'écriture suivante, comme celles d'une
    transaction abandonnée : tant que la place manque pour elles, les écritures suivantes échouent aussi, même
    courtes ; un point de contrôle les prend, un redémarrage les oublie. Ces règles portent sur les erreurs que le
    système rend au processus : l'arrêt de la machine entre une erreur et la réouverture n'est pas simulé par les
    essais.

## 4.5 Moteur SPARQL (`rusted-sparql`)

```
texte ──▶ analyse lexicale ──▶ AST ──▶ validation ──▶ algèbre ──▶ optimisation ──▶ plan ──▶ itérateurs ──▶ résultats
```

### 4.5.1 Analyse

Analyseur lexical dédié (jetons de `sparql.bnf`, échappements traités à l'analyse, mots-clés insensibles à la
casse) et descente récursive production par production, pour requêtes **et** mises à jour. La validation applique
les règles hors grammaire : portée des variables de `BIND` et des expressions projetées, restrictions de
projection avec agrégats, agrégats imbriqués, étiquettes de nœuds anonymes réutilisées entre motifs de base,
variables dupliquées et arité de `VALUES`, nœuds anonymes interdits dans `DELETE`, etc.

Le sucre syntaxique 1.2 est développé à l'analyse : `<< s p o ~ r >>` → `r rdf:reifies <<( s p o )>>` ;
annotations → triplets supplémentaires ; réificateur implicite → nœud anonyme neuf.

### 4.5.2 Algèbre

Traduction selon la section 18 de la spécification, faite par l'analyseur. Motifs : `Bgp` (triplets et chemins),
`Join`, `LeftJoin`, `Filter`, `Union`, `Minus`, `Graph`, `Extend`, `Values`, `Service`, `SubSelect` ; une requête
`SELECT` porte ses regroupement, agrégats, `HAVING`, expressions projetées, tri, `DISTINCT` et tranche comme
autant de champs. Particularités :

- le planificateur numérote les variables ; une solution est un tableau de largeur fixe d'identifiants
  (`0` = non lié) ;
- les nœuds anonymes des motifs deviennent des variables internes ;
- les variables de même nom partagent un emplacement, sous-requêtes comprises : la portée est rendue par
  l'isolement des sous-motifs (ci-dessous) et par le masquage, à l'émission, des variables non projetées ;
- `EXISTS` est planifié avec sa *solution de contexte* (SPARQL 1.2, § 17.4.1.4) : la solution testée, figée le
  temps de l'évaluation du motif ;
- les opérations associatives (`||`, `&&`, `UNION`, alternatives et séquences de chemins) forment des **arbres
  équilibrés**, opérandes dans l'ordre : la hauteur de l'arbre croît comme le logarithme de leur nombre ;
- l'analyseur mesure la **taille** de chaque requête (hauteur de l'arbre, nombre de motifs), borne l'une et
  l'autre, et la joint à la requête analysée : elle sert à dimensionner la pile de l'évaluation (§ 4.5.8).

### 4.5.3 Planification

Règles : descente des filtres au plus près des variables qu'ils utilisent (les conjonctions sont séparées) ;
conversion des chemins sans fermeture en motifs ; ordonnancement des motifs de base ; compilation des expressions
(constantes, expressions rationnelles à motif constant).

**Ordonnancement d'un motif de base** (glouton) : à chaque rang, l'étape de coût estimé minimal compte tenu des
variables déjà liées — cardinalité exacte du préfixe constant, lue dans l'index, et éventail moyen mesuré sur un
échantillon pour les positions liées. Le coût d'une étape ne dépend que de l'état de ses propres variables : il
n'est réévalué que lorsqu'une d'elles vient d'être liée, et l'étape la moins coûteuse est tenue dans un tas. Le
nombre d'estimations est proportionnel à la taille du motif. Chaque filtre est placé dès que ses variables sont
liées.

**Isolement.** Le contrat d'évaluation est : `eval(nœud, ligne)` produit les solutions du nœud compatibles avec
la ligne courante, dont les liaisons sont poussées dans les recherches d'index. Ce n'est correct que si les
liaisons du contexte ne peuvent pas changer le résultat du nœud (portée des variables de `OPTIONAL`, de `MINUS`,
des sous-requêtes, des filtres). Quand une variable du contexte pourrait le changer, le nœud est **isolé** :
évalué une fois sans le contexte, matérialisé dans une table, puis joint par **hachage** sur les variables
communes. Ce repli est toujours correct : dans le doute, le planificateur le choisit. `SERVICE` est isolé, sauf
s'il est désigné par une variable que le contexte lie (un appel par valeur).

### 4.5.4 Évaluation

Évaluation **poussée** : chaque nœud reçoit la ligne de travail et une fonction à appeler pour chaque solution ;
la ligne est complétée en place et restaurée au retour (pile d'annulation). Aucune allocation par solution
intermédiaire dans un motif de base.

- **Motif de base** : les étapes s'enchaînent par appels emboîtés, chacune parcourant l'index pour les liaisons
  courantes. Motifs de termes-triplets : si toutes les variables internes sont liées, recherche directe de
  l'identifiant ; sinon parcours puis unification avec les composantes lues dans la table des termes-triplets.
- **Chemins** : séquences et alternatives en multiensembles ; `?`, `*`, `+` en ensembles, par parcours en largeur
  avec ensemble de visités ; cas de longueur nulle traité selon la norme (une extrémité liée n'est admise que si
  elle est écrite dans la requête ou si elle est un nœud du graphe actif).
- **Agrégats** : groupement par hachage sur les identifiants des clés ; accumulateurs natifs.
- **Tri** : comparateur total étendant l'ordre de la norme (non lié < nœud anonyme < IRI < littéral <
  terme-triplet). Les clés numériques sont décodées une fois par ligne ; avec `LIMIT` (sans `DISTINCT`), seule la
  tranche demandée est conservée au fil de l'eau.
- **Ordre des traitements d'un `SELECT`** : regroupement, `HAVING`, `VALUES` final, expressions projetées, tri,
  `DISTINCT`, `OFFSET`/`LIMIT`.
- **Jeu de données actif** : celui du protocole, sinon `FROM`/`FROM NAMED`, sinon le magasin. Un graphe par défaut
  fait de plusieurs graphes est leur fusion, dédoublonnée. `GRAPH ?g` itère sur les graphes nommés.
- **Résultats** : poussés dans un `ResultSink` (collecte en mémoire, ou écriture en flux dans un format).
- **Échéance** : chaque quad parcouru, chaque ligne produite par une table ou un bloc de données compte pour une
  unité de travail ; l'heure est consultée toutes les 4096 unités. Les recherches d'expressions rationnelles
  consultent l'heure d'elles-mêmes sur les longs textes. Dépassement = erreur d'évaluation. L'échéance court dès
  la planification.
- **Mémoire** : tout ce que l'évaluation conserve — tables des sous-motifs, lignes à trier, lignes distinctes,
  groupes, nœuds visités, termes calculés — est compté dans un budget commun (§ 4.5.9). Dépassement = erreur
  d'évaluation.

### 4.5.5 Expressions et valeurs

- Les valeurs intermédiaires sont natives (`i64`, `Decimal`, `f32`, `f64`, booléen, chaîne, date…) ; la conversion
  en identifiant n'a lieu qu'à l'écriture dans une solution.
- **Dictionnaire local** : un terme calculé absent du store (résultat de `CONCAT`, `STRDT`, `TRIPLE`…) reçoit un
  identifiant local à la requête, *après* recherche dans le dictionnaire global — ce qui préserve la propriété
  « identifiants égaux ⇔ termes égaux » sur laquelle reposent jointures, groupements et `DISTINCT`.
- Promotion numérique XPath ; arithmétique vérifiée ; `sameValue` ; logique à trois valeurs ; erreurs d'expression
  représentées par l'absence de valeur.
- **Expressions rationnelles** : traduction de la syntaxe XPath en programme d'automate, exécuté par une machine de
  Pike (temps linéaire, captures pour `REPLACE`) ; drapeaux `i`, `s`, `m`, `x`, `q` ; chemins rapides pour les
  motifs littéraux ; cache des expressions compilées par requête. Un quantificateur par atome (grammaire XML
  Schema), au plus 64 groupes imbriqués et 50 000 instructions par motif ; pas de références arrière ; les
  recherches sur de longs textes s'interrompent à l'échéance de la requête.
- Hachage : MD5, SHA-1, SHA-256/384/512 écrits d'après les spécifications publiques et vérifiés sur leurs vecteurs
  de test.

### 4.5.6 Mises à jour

Chaque opération est évaluée sur l'instantané de travail de la transaction, produit des lots d'ajouts et de
suppressions, puis `flush()`. `DELETE/INSERT` calcule toutes les solutions avant de modifier quoi que ce soit ;
les quads en attente comptent dans la mémoire de travail, avec ce que demandera leur application au magasin
(§ 4.5.9). Nœuds anonymes des gabarits `INSERT` : neufs par solution. `LOAD` : `file://` et `http://` ; le
document est lu, analysé et encodé sous le plafond de mémoire de la mise à jour, et rien n'est inséré si le
document est invalide ou trop volumineux. Les opérations de gestion de graphes (`COPY`, `MOVE`, `ADD`,
`CLEAR GRAPH`, `DROP GRAPH`) recopient ou retirent un graphe entier : en mode mémoire, leur mémoire de travail
est proportionnelle au graphe traité, et le plafond ne s'y applique pas (en mode disque, elles procèdent par
tranches, sans mémoire proportionnelle au graphe : document
[`disque/04-…`](disque/04-architecture-et-specifications-techniques.md), § D4.9). Une requête de mise à jour est une
transaction : un échec, quel qu'il soit, n'en laisse rien dans les données.

### 4.5.7 Formats de résultats

Écrivains JSON, XML, CSV, TSV en flux, conformes aux versions 1.2 (termes-triplets, `its:dir`) ; lecteurs JSON,
XML et TSV pour `SERVICE` et le harnais de tests. Les lecteurs JSON et XML existent en version bornée
(`read_json_results_within`, `read_xml_results_within`) : les solutions sont décodées une à une, l'arbre de
chacune est abandonné aussitôt, et la mémoire est comptée avant d'être prise — ni un en-tête de milliers de
variables suivi de solutions vides, ni des termes très longs ne font dépasser la borne
(`ResultsReadError::TooLarge`).

### 4.5.8 Bornes et pile

L'analyse, la planification et l'évaluation sont récursives ; un débordement de pile ne se rattrape pas. Trois
mécanismes garantissent qu'aucune entrée n'en provoque :

1. **Bornes à l'analyse** (document 3, § 3.4) : imbrication des constructions, hauteur de l'arbre, nombre de
   motifs, imbrication des termes-triplets. Au-delà, erreur de syntaxe.
2. **Analyse des textes très imbriqués hors de la pile de l'appelant** : l'imbrication des crochets, parenthèses
   et accolades est mesurée sur les unités lexicales ; au-delà de 24 niveaux, l'analyse s'exécute dans un fil
   d'exécution créé pour elle.
3. **Pile dimensionnée par requête** : la façade estime la pile nécessaire à la planification et à l'évaluation
   d'après la taille mesurée par l'analyseur (48 Kio + 4 Kio par niveau + 2 Kio par motif, constantes majorant
   les consommations mesurées). Jusqu'à 256 Kio, l'évaluation se fait sur place ; au-delà, dans un fil créé avec
   une pile du double de l'estimation. `SERVICE` et `LOAD`, qui analysent un document externe pendant
   l'évaluation, comptent pour 128 motifs.

Les analyseurs de documents (Turtle, TriG, RDF/XML, JSON, XML) bornent leur propre imbrication de sorte que leur
pile reste sous 180 Kio dans le pire cas.

### 4.5.9 Plafond de mémoire

Une requête de quelques lignes peut demander des gigaoctets : produit cartésien trié, bloc de données de dizaines
de milliers de variables, nom préfixé développé des milliers de fois, réponse de service ou document RDF/XML
dont l'arbre pèse quarante fois le texte. Un **plafond unique** (`memory_limit`, en octets) borne donc la mémoire
de travail d'une requête ou d'une mise à jour, de la lecture de son texte à la fin de son évaluation. Il est
facultatif dans la bibliothèque et la ligne de commande, fixé à 512 Mio par défaut dans le serveur.

Ce qui est compté, dans l'ordre où la mémoire est prise :

| Étape | Compté | Refus |
|---|---|---|
| Analyse | Le texte, ses unités lexicales, l'arbre syntaxique, les IRI développées ; la pile du fil créé pour les requêtes volumineuses (§ 4.5.8). Le total est mémorisé avec la requête analysée (`Complexity::bytes`). | `QueryParseError::MemoryLimit` ; une erreur de syntaxe reste une erreur de syntaxe |
| Planification | Les ensembles de variables et les tables du planificateur, bornés par ce que la requête laisse du plafond. | `EvalError::MemoryLimit` |
| Évaluation | Le budget part du coût de la requête et du plan. S'y ajoutent les structures conservées : tables des sous-motifs et leur index, lignes à trier, lignes et valeurs distinctes, groupes et agrégats, nœuds visités par les chemins, triplets déjà émis par `CONSTRUCT`, ressources décrites ; et les termes calculés (dictionnaire local), qui vivent jusqu'à la fin. | `EvalError::MemoryLimit` |
| Résultats en mémoire | Les solutions ou les triplets qu'un récepteur conserve (`ResultSink::retained_bytes` ; c'est le cas de `Store::query`), **dans le même budget** que l'évaluation : vecteurs comptés pour leur capacité, un bloc par ligne et par texte de terme. Un récepteur qui écrit au fil de l'eau ne retient rien. | `EvalError::MemoryLimit` |
| `SERVICE` | Le texte de la réponse, lu jusqu'à la moitié de ce qui reste ; son décodage dans l'autre moitié (un quart pour l'arbre de la solution en cours, trois quarts pour les solutions décodées) ; puis les solutions, tant que dure la jointure. | `EvalError::MemoryLimit`, que `SILENT` ne masque pas |
| Écritures calculées (`INSERT`/`DELETE … WHERE`) | Chaque quad à écrire : sa place dans la liste d'attente, comptée pour sa capacité, et **deux fois ses entrées d'index** — trois clés de 24 octets pour le graphe par défaut, six clés de 32 octets pour un graphe nommé. Une fois pour les entrées elles-mêmes, une fois pour la réécriture d'un niveau de l'index de la taille du lot (§ 4.4.3). Puis la table des nœuds anonymes créés par le gabarit, et les termes calculés que l'écriture ajoute au dictionnaire du magasin (texte et 48 octets par chaîne, 144 octets par terme-triplet). | `EvalError::MemoryLimit` |
| `LOAD` | Le document, lu jusqu'à ce que la mise à jour laisse du plafond ; du reste, les trois quarts pour l'arbre d'un document RDF/XML, un quart pour la table des préfixes de Turtle ou de TriG ; le reste pour les quads du document, comptés comme les écritures calculées, la table de ses nœuds anonymes (128 octets et l'étiquette) et les termes qu'il ajoute au dictionnaire (un terme déjà connu ne coûte rien). | `EvalError::MemoryLimit`, que `SILENT` ne masque pas |
| `INSERT DATA`, `DELETE DATA` | Rien de plus que l'analyse : le texte, les unités lexicales et l'arbre des données, dont le compte dépasse ce que demandent leur encodage et leur application (mesuré : 0,50 à 0,66 fois le plafond minimal, magasin de même taille compris). | `QueryParseError::MemoryLimit` |

**Le compte est une estimation**, tenue par un budget (`MemoryBudget`) dont chaque structure détient une part
(`Reservation`), rendue quand la structure disparaît. Trois règles fixent les coûts, pour que le compte majore la
mémoire au moment le plus défavorable et non en moyenne :

- un **vecteur** qui grandit compte pour sa capacité réelle, non pour sa longueur ;
- une **table de hachage** compte, par entrée, pour ce qu'elle occupe au pire moment de sa croissance : pleine
  aux 7/8, elle double, et l'ancienne table vit jusqu'à la fin de la recopie — trois fois 8/7 de case par
  entrée ;
- un **bloc alloué à part** (clés d'un groupe, valeurs d'une ligne, texte d'un terme) compte avec l'en-tête et
  l'arrondi de l'allocateur.

Ces coûts ont été confrontés à la mémoire réellement allouée, aux tailles où tables et vecteurs viennent de
grandir ([`performances.md`](performances.md), § 4). Sur les formes mesurées, le tas alloué au plus haut vaut de
0,35 à 1,00 fois le plus petit plafond sous lequel la requête aboutit (24 formes d'évaluation, trois tailles), de
0,29 à 0,99 fois pour les mises à jour (18 formes, trois tailles, magasin de la taille du lot) ; analyse,
planification, `SERVICE` et `LOAD` mesurés par la mémoire résidente du processus : de 0,21 à 0,98 fois. La
mémoire résidente a dépassé le plafond sur deux formes d'évaluation (jusqu'à 1,09 fois) : des blocs libérés que
l'allocateur du système n'avait pas rendus.

**Ce que le plafond ne compte pas** : les données du magasin ; les nœuds du plan compilé ; les tampons de sortie
(64 Kio par réponse HTTP) ; la fragmentation de l'allocateur et la recopie transitoire d'un vecteur que
l'allocateur ne peut agrandir sur place ; enfin **l'entretien de l'index** — une écriture, même petite, peut
déclencher la fusion de niveaux plus grands qu'elle, dont l'ancienne et la nouvelle version coexistent jusqu'à
la validation (§ 4.4.3) : jusqu'à une fois la taille des index, quelle que soit la requête.

**Ce qui n'y est pas soumis** :

- les chargements hors SPARQL — `Store::load_*`, `rusted load`, corps du Graph Store Protocol — dont la mémoire
  dépend du document (ligne à ligne pour N-Triples et N-Quads ; texte entier et structures d'analyse pour
  Turtle, TriG et RDF/XML, dont l'analyse a occupé de 14 à 41 fois le texte sur les documents mesurés). Le
  serveur ne les borne que par la taille du corps (`--max-body-size`, 1 Gio par défaut) ;
- les opérations de gestion de graphes — `COPY`, `MOVE`, `ADD`, `CLEAR GRAPH`, `DROP GRAPH` —, dont la mémoire de
  travail est, en mode mémoire, proportionnelle au graphe traité : pour un graphe d'un million de triplets, de
  150 à 580 Mio selon l'opération et l'état de l'index. `CLEAR DEFAULT`, `CLEAR ALL` et `DROP ALL` ne coûtent
  rien. En mode disque, ces opérations procèdent par tranches : 18 à 19 Mio résidents pour un graphe de
  3 millions de triplets sous un budget de 16 Mio.

**Effets de bord d'un refus.** Les données ne sont jamais modifiées par une opération refusée. En revanche les
termes qu'un `LOAD` ou un `INSERT` refusé a déjà inscrits au dictionnaire y restent, sans être référencés, jusqu'à
ce qu'un ramasse-miettes du dictionnaire existe (§ 4.11) : au plus de l'ordre du plafond par requête refusée.

## 4.6 Façade (`rusted-store`)

```rust
let store = Store::open("data")?;                     // ou Store::new() en mémoire
store.load_path("dump.nq", &LoadOptions::default())?;
match store.query("SELECT ?s WHERE { ?s ?p ?o } LIMIT 10")? {
    QueryResults::Solutions { variables, rows } => for row in rows { … },
    QueryResults::Boolean(b)                     => …,
    QueryResults::Graph(triples)                 => …,
}
store.update("INSERT DATA { <http://e/a> <http://e/b> <http://e/c> }")?;
```

| Famille | Méthodes de `Store` |
|---|---|
| Ouverture | `new`, `with_options`, `open`, `open_with` (`StoreOptions` : synchronisation du journal, seuil de point de contrôle, délai et plafond de mémoire par défaut, autorisations `LOAD` de fichiers et accès réseau) |
| Chargement | `load_str`, `load_read`, `load_path`, `load_path_as` — une transaction par document ; N-Triples et N-Quads lus ligne à ligne, les autres formats en entier |
| Accès élémentaires | `insert`, `extend`, `remove`, `clear`, `contains`, `len`, `quads_matching`, `named_graphs` |
| Requêtes | `query`, `query_with`, `prepare_query` (analyse sous plafond de mémoire), `evaluate_query` (requête analysée, résultats poussés dans un `ResultSink`), `query_to_results` / `write_query_results` (flux JSON, XML, CSV, TSV), `query_to_graph` / `write_query_graph` (flux RDF) |
| Mises à jour | `update`, `update_with`, `prepare_update`, `evaluate_update` — une transaction par requête de mise à jour |
| Graphes | `contains_named_graph`, `replace_graph`, `extend_graph`, `drop_graph` (opérations du Graph Store Protocol, atomiques) |
| Export, administration | `dump`, `stats`, `checkpoint`, `optimize` |

Un `Store` se clone à coût constant et se partage entre fils. Les lectures travaillent sur un instantané ; les
écritures se succèdent une à une. `LOAD` et `SERVICE` sont **refusés par défaut** ; le client HTTP qu'ils
emploient (`rusted_store::remote`) parle HTTP/1.1 sans TLS, et cesse de lire une réponse dès qu'elle dépasse ce
que la requête peut encore recevoir (1 Gio sans plafond).

Délai et plafond de mémoire se règlent pour tout le magasin (`StoreOptions::timeout`, `memory_limit`) ou par
appel (`QueryOptions`, `UpdateOptions`) ; **aucun n'est fixé par défaut**. Les fonctions libres `parse_query` et
`parse_update` analysent sans plafond : pour un texte d'origine non maîtrisée, `prepare_query` et
`prepare_update` appliquent dès l'analyse le plafond qui vaudra pour l'évaluation.

## 4.7 Serveur HTTP (`rusted-server`)

- `std::net::TcpListener` + **réserve de fils** de taille fixe ; file d'attente bornée (au-delà : 503). Une
  connexion persistante oisive cède sa place quand des connexions attendent.
- Analyse HTTP/1.1 stricte : ligne de requête, en-têtes, `Content-Length` ou `chunked` (jamais les deux),
  `Expect: 100-continue`, connexions persistantes, requêtes en file ; bornes sur la taille des en-têtes et du
  corps, délais de lecture et d'écriture. Toute requête ambiguë est refusée.
- Routes : `/sparql` (requêtes et mises à jour), `/query`, `/update` ; `/store` (Graph Store Protocol :
  `?default`, `?graph=<iri>`, identification directe `/store/<chemin>`, `POST /store` pour créer un graphe ; en
  extension, `GET`/`POST /store` pour le jeu de données entier en N-Quads ou TriG) ; `/` (page d'accueil pour un
  navigateur, description de service sinon). Un `GET` sans paramètre sur `/sparql` ou `/query` rend la
  description de service.
- Négociation de contenu par `Accept` (qualités `q`, plage la plus précise) ; RDF/XML n'est jamais proposé en
  sortie.
- Réponses en flux : le corps est tenu en mémoire jusqu'à 64 Kio — une erreur d'évaluation donne alors encore une
  réponse d'erreur en bonne et due forme — puis envoyé par morceaux ; un échec ultérieur coupe la connexion, la
  réponse restant visiblement incomplète.
- Corps des requêtes lus au fil de l'eau : un chargement N-Triples ou N-Quads n'est jamais tenu en mémoire. Une
  requête refusée avant la fin de son corps reçoit sa réponse, puis le serveur écarte un moment ce qui arrive
  encore avant de fermer.
- IRI de base des requêtes et des mises à jour : l'adresse du point d'accès.
- Garde-fous par requête : délai (`--timeout`, 60 s) et plafond de mémoire (`--memory-limit`, 512 Mio), § 4.5.9.
  Le texte d'une requête ou d'une mise à jour n'est pas lu au-delà du plafond de mémoire, qui le compte (ni
  au-delà de 16 Mio en lecture seule) ; un texte ou une analyse qui dépasse le plafond reçoit **413**, avec
  l'indication d'employer le Graph Store Protocol pour charger des données en masse ; un dépassement pendant la
  planification ou l'évaluation reçoit **503**, comme une échéance. Dans les deux cas le serveur continue de
  répondre. Les corps du Graph Store Protocol ne sont bornés que par `--max-body-size` (1 Gio).
- Correspondance des erreurs : syntaxe → 400 ; type de média → 415 ; non acceptable → 406 ; requête trop
  volumineuse → 413 ; échéance ou plafond de mémoire → 503 ; service distant en échec → 502 ; lecture seule ou
  écriture d'une autre origine → 403 ; échec de l'évaluation → 500 (comme le prévoit le protocole).

## 4.8 Ligne de commande (`rusted-cli`)

Analyse d'arguments écrite à la main ; sous-commandes `load`, `query`, `update`, `dump`, `serve`, `convert`,
`stats`, `checkpoint`, `optimize`, `bench`, `help` ; codes de retour : 0 succès, 1 échec de l'opération, 2 erreur
d'usage. `rusted help <commande>` détaille les options ; `rusted help storage` décrit les deux modes de
stockage et les options `--storage` et `--storage-memory`, communes aux commandes qui ouvrent un dossier.

## 4.9 Erreurs

| Couche | Type | Contenu |
|---|---|---|
| Formats | `SyntaxError` | ligne, colonne, message |
| Formats, lecture bornée | `BoundedParseError` | erreur de syntaxe, ou structures d'analyse trop volumineuses pour la mémoire accordée |
| SPARQL (analyse) | `SyntaxError` | la même : ligne, colonne, message |
| SPARQL (analyse bornée) | `QueryParseError` | erreur de syntaxe, ou plafond de mémoire dépassé par le texte et son arbre |
| SPARQL (évaluation) | `EvalError` | syntaxe, fonctionnalité non prise en charge, échec d'une opération de mise à jour, échec d'un appel `SERVICE`, échéance (`Timeout`), plafond de mémoire (`MemoryLimit`), E/S |
| SPARQL (résultats lus, documents chargés) | `ResultsReadError`, `ServiceError`, `LoadError` | document invalide ou service en échec, distingués de « trop volumineux pour la mémoire qui reste » — ce dernier cas devient `EvalError::MemoryLimit` |
| Stockage | `StorageError` | E/S, corruption (CRC, format), répertoire verrouillé ; répertoire d'un autre mode de stockage que celui demandé (`Mode`), option de stockage refusée (`Options`) |
| Façade | `Error` | syntaxe, évaluation, stockage, E/S, format non pris en charge |
| Serveur | `HttpError` | code d'état et message destiné au client |

Les erreurs d'*expression* SPARQL ne sont pas des erreurs Rust : elles suivent la sémantique de la norme.

## 4.10 Stratégie de test

1. **Unitaires** dans chaque module : encodage des identifiants, invariants LSM (comparaison systématique avec un
   `BTreeSet` de référence sur séquences pseudo-aléatoires), interneur, vecteur ajout-seul (y compris en concurrence),
   IRI, types XSD, hachage (vecteurs officiels), expressions rationnelles, HTTP.
2. **Conformité** : `rusted-testsuite` lit les manifestes Turtle de `w3c/rdf-tests`, exécute chaque test selon son
   type (syntaxe positive/négative, évaluation, mise à jour, formats de résultats), compare les graphes par
   **isomorphisme** (appariement des nœuds anonymes par raffinement de couleurs puis retour arrière) et les tables
   de résultats modulo renommage des nœuds anonymes. Sortie : rapport par suite et liste nominative des échecs.
3. **Intégration** : scénarios de bout en bout, reprise après arrêt brutal (WAL tronqué à chaque octet), HTTP
   par de vraies connexions (dont `SERVICE` et `LOAD` entre deux serveurs), ligne de commande (l'exécutable est
   lancé), **entrées pathologiques** exécutées dans un fil à petite pile.
4. **Garde-fous de mémoire** : chaque structure comptée a un test qui échoue si son compte est neutralisé
   (vérifié par mutation) : une requête qui la fait grossir doit être refusée sous un petit plafond et aboutir
   sans plafond. Les coûts unitaires sont eux-mêmes tenus par des tests : le plus petit plafond d'une requête
   doit sauter de la capacité d'un vecteur quand celui-ci double, et ne pas descendre sous la mémoire mesurée
   par élément — abaisser une constante fait échouer un test. Les protections que le compte seul ne peut pas
   démontrer — planification, lecture d'une réponse sans fin — sont éprouvées en lançant l'exécutable dans un
   espace d'adressage limité à 64 Mio, où la requête doit échouer proprement sous plafond (et où, sans plafond,
   le processus meurt). Des tests de durée vérifient que la lecture des documents reste linéaire sur les formes
   qui la rendaient quadratique. Côté stockage, un test vérifie que la mémoire des index suit leur contenu
   (lots à doublons, suppressions partielles et totales, seuil de fusion des suppressions).
5. **Performance** : `rusted bench` — générateur de données déterministe, mesure du chargement et de requêtes
   types ; résultats consignés dans [`performances.md`](performances.md), avec l'étalonnage du plafond de
   mémoire (mémoire réellement allouée rapportée au compte).

6. **Mode disque** : les mêmes niveaux, appliqués au stockage sur disque — essais unitaires des formats et du
   cache, essais de propriété contre un modèle, reprise après interruption à chaque étape d'une validation,
   disque plein, scénarios d'intégration et suites du W3C rejoués en mode disque, mesure de la mémoire
   résidente. Détail : [`disque/04-…`](disque/04-architecture-et-specifications-techniques.md), § D4.11.

Résultats de conformité : [`conformite.md`](conformite.md).

## 4.11 Évolutions identifiées

| Évolution | Bénéfice | Pré-requis déjà en place |
|---|---|---|
| Permutation PSO, jointures par fusion | Étoiles sur gros prédicats | `LsmIndex` générique ; `seek` à ajouter |
| *Leapfrog triejoin* (WCOJ) | Requêtes cycliques | Les permutations ; `seek` à ajouter |
| Compression différentielle des niveaux | Mémoire ÷ 3 à 5 | Niveaux immuables |
| ~~Niveaux sur disque (fichiers triés, `mmap`)~~ — **réalisé** : mode disque, par lectures de blocs à travers un cache et non par `mmap` (`unsafe` est interdit) ; ses propres évolutions sont au document [`disque/04-…`](disque/04-architecture-et-specifications-techniques.md), § D4.12 | Données > RAM | Structure LSM |
| Évaluation vectorisée, parallélisme intra-requête | Requêtes analytiques | Lignes de largeur fixe |
| *Characteristic sets* | Estimation des étoiles | Cache de statistiques |
| Index des composantes de termes-triplets | Motifs imbriqués sélectifs | Table des termes-triplets |
| Ramasse-miettes du dictionnaire | Mémoire après suppressions massives | Point de contrôle (réécriture) |
| Gestion de graphes par tranches (`COPY`, `MOVE`, `ADD`, `CLEAR GRAPH`, `DROP GRAPH`) — **réalisé en mode disque** ; en mode mémoire, le lot en attente d'une transaction n'a pas de seuil | Mémoire de travail bornée, quelle que soit la taille du graphe | `insert_batch`, `remove_batch` |
| Point de contrôle portant les trois permutations, ou à sections indexées | Réouverture sans tri, dictionnaire reconstruit en parallèle (objectif CP-08) | Format versionné |
| Lecture en flux de Turtle, TriG et RDF/XML ; chargements du Graph Store Protocol sous plafond de mémoire | Mémoire d'un chargement indépendante de la taille du document | Récepteur de quads au fil de l'analyse ; lecteur XML à filtre d'éléments |
| Index de jointure à lignes chaînées (une table, un vecteur) | Mémoire d'une table de jointure ÷ 2, sans allocation par clé | `Table` |
| Jointure par fusion ou par hachage entre deux parcours non sélectifs | Jointures sur tout le graphe | Index ordonnés |
| Évaluation de `GRAPH ?g { … }` comme motif de quads | Motifs sur de nombreux graphes nommés | Permutations des graphes nommés |
| Réserve de fils à grande pile | Supprime le coût de création d'un fil pour les requêtes volumineuses | `with_stack` |
| Écriture RDF/XML, graphe par défaut « union », `EXPLAIN`, TLS | Fonctions prévues au document 1 et non réalisées | — |
