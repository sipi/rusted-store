# 2. État de l'art : domaine, structures RDF et algorithmique des triple stores

> Document 2/5. Synthèse des recherches menées avant la conception. Chaque section se termine par la
> **décision** qui en découle pour rusted-store. Les sources sont listées au § 2.12 ; les affirmations
> issues directement des textes normatifs renvoient aux dépôts W3C épinglés dans le
> [document 1](01-specifications-fonctionnelles.md#12-référentiel-normatif).

## 2.1 Ce que RDF 1.2 change pour un moteur de stockage

Lecture des sources normatives (`w3c/rdf-concepts`, grammaires `*.bnf` des dépôts de syntaxe) :

1. **Termes-triplets.** Un triplet peut être l'objet d'un autre triplet. La définition est inductive : il n'y a ni
   cycle, ni terme-triplet en sujet (réservé au « RDF symétrique », hors norme). Un terme-triplet n'est **pas** affirmé :
   `<<( :a :p :b )>>` peut être cité sans que `:a :p :b` appartienne au graphe. Conséquence : le store doit
   identifier un terme-triplet indépendamment de la table des triplets affirmés.
2. **Réification par `rdf:reifies`.** Les syntaxes `<< s p o >>`, `<< s p o ~ r >>` et `{| … |}` ne sont que du sucre
   syntaxique produisant `r rdf:reifies <<( s p o )>>`. Rien de spécifique n'est à stocker : seul l'analyseur est
   concerné. Un même réificateur peut réifier plusieurs triplets, un même triplet peut avoir plusieurs réificateurs.
3. **Direction de base.** Un littéral a désormais jusqu'à quatre composantes ; `rdf:dirLangString` s'ajoute à
   `rdf:langString`. La syntaxe concrète est `"…"@lang--ltr`.
4. **Étiquettes de langue insensibles à la casse** *dans l'identité du terme* (changement par rapport à RDF 1.1).
   Normaliser à l'entrée rend l'égalité d'identifiants suffisante.
5. **Annonce de version** (`VERSION "1.2"`, paramètre de type de média) : purement déclarative.

Historique utile : ces ajouts normalisent les idées de RDF-star / SPARQL-star (Hartig, 2017), avec deux différences
notables qui invalident les implémentations RDF-star existantes telles quelles : la position sujet est interdite, et la
réification passe par un réificateur explicite plutôt que par le triplet lui-même utilisé comme sujet.

**Décision.** Les termes-triplets sont des termes à part entière, internés dans une table dédiée
`(s, p, o) → identifiant` ; l'imbrication est naturellement gérée puisque les composantes sont elles-mêmes des
identifiants. Les triplets réifiants sont des triplets ordinaires.

## 2.2 Ce que SPARQL 1.2 change pour un moteur de requêtes

Lecture de `w3c/sparql-query` (grammaire `sparql.bnf`, section « Changes ») :

- grammaire étendue (termes-triplets, triplets réifiés, annotations, `VERSION`, `LANG_DIR`) ;
- neuf fonctions nouvelles (`TRIPLE`, `SUBJECT`, `PREDICATE`, `OBJECT`, `isTRIPLE`, `LANGDIR`, `hasLANG`,
  `hasLANGDIR`, `STRLANGDIR`) ;
- `RDFterm-equal` devient **`sameValue`**, étendu aux littéraux de types différents de valeur comparable et aux
  termes-triplets (composante par composante ; `NaN` égal à lui-même) ;
- `ORDER BY` place les termes-triplets après les littéraux ;
- **`EXISTS` reçoit enfin une définition formelle** : l'évaluation prend un troisième argument μ<sub>ctx</sub>, et la
  traduction de *chaque* groupe de motifs commence par l'élément algébrique `ContextSolution` (qui vaut {μ<sub>ctx</sub>}).
  À la racine d'une requête μ<sub>ctx</sub> est vide et `ContextSolution` est l'élément neutre de la jointure ;
- les nœuds anonymes des motifs sont remplacés par des variables neuves lors de la traduction en algèbre ;
- les échappements sont traités pendant l'analyse lexicale, comme en Turtle.

**Décision.** L'algèbre interne comporte explicitement le point d'injection de contexte ; l'évaluateur est conçu
autour d'un *flux de solutions en entrée* de chaque opérateur, ce qui rend l'évaluation corrélée d'`EXISTS`
naturelle (cf. § 2.7).

*Réalisation.* Chaque opérateur reçoit la solution courante et y ajoute ses liaisons ; un motif `EXISTS` est
planifié avec sa solution de contexte, figée le temps de son évaluation (document 4, § 4.5.2).

## 2.3 Familles d'architectures de stockage RDF

La littérature (synthèse d'Ali *et al.*, 2022) distingue :

| Famille | Principe | Exemples | Forces / faiblesses |
|---|---|---|---|
| Table de triplets + permutations triées | Triplets d'identifiants triés selon plusieurs ordres | RDF-3X, Hexastore, Jena TDB, Virtuoso, Blazegraph, QLever, Oxigraph | Générique, accès par préfixe pour tout motif, jointures par fusion ; coût mémoire multiplié par le nombre d'ordres |
| Partitionnement vertical / tables de propriétés | Une table (s, o) par prédicat | SW-Store, moteurs colonnes | Excellent si le prédicat est constant ; mauvais sinon |
| Structures de graphe | Listes d'adjacence, appariement de sous-graphes | gStore, Trinity.RDF, RDFox (table + chaînages) | Parcours rapides ; planification moins générale |
| Structures succinctes | *k²-trees*, HDT, *wavelet trees*, Ring | HDT, Ring, Compact-LTJ | Très compact, lecture seule ou mises à jour coûteuses |

Points établis par les sources consultées :

- Hexastore et RDF-3X indexent les **six permutations** (SPO, SOP, PSO, POS, OSP, OPS) ; disposer de tous les ordres
  permet de lire les résultats de tout motif triés sur n'importe quelle variable, donc d'utiliser massivement les
  jointures par fusion [S1].
- RDF-3X rend cette redondance supportable par la **compression différentielle** des feuilles de ses arbres B+ :
  deux triplets voisins partagent un préfixe, seul l'écart est stocké [S2].
- Pour l'accès à un motif **isolé**, trois rotations (SPO, POS, OSP) couvrent tous les cas lié/libre ; les six ordres
  ne deviennent nécessaires que pour les jointures par fusion et *leapfrog*, qui exigent un ordre total précis [S3].
- QLever construit au choix deux permutations (PSO, POS — suffisantes tant que le prédicat est constant) ou les six [S4].

**Décision.** Table de quads d'identifiants triée selon plusieurs permutations (famille 1), avec un jeu
d'ordres minimal en v1 (SPO, POS, OSP pour le graphe par défaut ; six ordres couvrant les seize motifs pour les
graphes nommés) et une couche d'index générique permettant d'ajouter des ordres (PSO en priorité) sans
remaniement.

## 2.4 Encodage par dictionnaire

Tous les moteurs performants remplacent les termes par des entiers : comparaisons et jointures en temps constant,
index compacts. Variantes observées :

- **Identifiants séquentiels + table inverse** (RDF-3X, Jena TDB, QLever) : compacts, mais la conversion
  terme → identifiant nécessite une table de hachage ou un arbre.
- **Identifiants par hachage** (Oxigraph : empreinte sur 128 bits) : pas de coordination à l'insertion, mais
  identifiants larges et valeurs toujours hors index.
- **Valeurs en ligne** (*inlining*) : Jena TDB, Virtuoso, Blazegraph et Oxigraph encodent directement dans
  l'identifiant les petits entiers, dates, booléens ; les filtres et agrégats numériques s'évaluent alors sans
  accès au dictionnaire.

Contrainte RDF souvent négligée : l'identité d'un littéral est sa **forme lexicale**. `"01"^^xsd:integer` et
`"1"^^xsd:integer` sont deux termes distincts de même valeur. L'encodage en ligne n'est donc licite que pour les
formes **canoniques** ; les autres doivent passer par le dictionnaire.

**Décision.** Identifiants sur 64 bits structurés (4 bits de sorte + charge utile) ; un unique interneur de chaînes ;
les littéraux composent en ligne l'identifiant de leur forme lexicale avec celui de leur langue/direction ou de leur
type (pas de table composite) ; entiers canoniques et booléens en ligne, encodés de sorte que l'ordre des
identifiants coïncide avec l'ordre numérique.

## 2.5 Structures d'index : arbres B+, tableaux triés, LSM

| Structure | Lecture | Écriture | Instantanés |
|---|---|---|---|
| Arbre B+ modifiable en place | O(log n), bon | O(log n) par clé, lent en masse | verrous ou copie sur écriture |
| Tableau trié immuable | recherche dichotomique, parcours séquentiel optimal | reconstruction | gratuits (partage de référence) |
| **LSM** : niveaux triés immuables fusionnés par lots (O'Neil *et al.*, 1996) | fusion de k niveaux | amortie, séquentielle, idéale en masse | gratuits : un instantané est une liste de niveaux |

Les moteurs RDF récents orientés lecture (QLever) utilisent des permutations immuables complétées par un petit
ensemble de « triplets delta » ; RDF-3X emploie des index différentiels fusionnés périodiquement. Ce schéma répond
directement à deux exigences du projet : chargement massif (un tri par permutation, parallélisable) et isolation par
instantané sans verrou côté lecteur.

**Décision.** Chaque permutation est un petit LSM en mémoire : niveaux immuables partagés par comptage de
références, de capacités géométriques, chacun portant ses ajouts et ses suppressions ; un *commit* fabrique de
nouveaux niveaux et publie atomiquement la nouvelle liste. Après un chargement massif initial il n'existe qu'un
niveau : lecture optimale.

## 2.6 Algorithmes de jointure

- **Boucles imbriquées sur index** : pour chaque solution partielle, recherche du motif suivant avec ses variables
  liées. Coût O(k log n) par solution ; excellent pour les requêtes sélectives, qui dominent les usages interactifs.
- **Jointure par fusion** : linéaire si les deux entrées sont triées sur la variable de jointure — d'où les six
  permutations de RDF-3X et Hexastore [S1].
- **Jointure par hachage** : pour les entrées non triées et les opérateurs non décomposables.
- **Passage latéral d'information** (*sideways information passing*, Neumann & Weikum 2009) : les opérateurs
  s'échangent les bornes des valeurs encore possibles pour sauter des plages d'index ; l'impact mesuré sur RDF-3X
  atteint un ordre de grandeur sur certaines requêtes [S2].
- **Jointures optimales dans le pire cas** (WCOJ). La borne AGM (Atserias, Grohe, Marx, 2008) majore la taille du
  résultat d'une jointure ; les plans binaires peuvent la dépasser asymptotiquement sur les requêtes cycliques
  (triangles). *Generic Join* (Ngo *et al.*, 2012) et *Leapfrog Triejoin* (Veldhuizen, 2014) l'atteignent en liant
  les variables une à une et en intersectant des itérateurs triés. Appliqué à SPARQL par Hogan *et al.* (2019),
  implanté dans MillenniumDB et dans l'index Ring (Arroyuelo *et al.*, 2021). Il exige, pour chaque motif, la
  permutation compatible avec l'ordre global des variables — donc les six ordres [S1][S3].

Les campagnes de mesure récentes sur des requêtes Wikidata montrent qu'aucune stratégie ne domine partout :
QLever est nettement le plus rapide sur le banc WDQS, tandis que MillenniumDB (WCOJ) l'emporte sur plusieurs
catégories de WDBench [S5][S6].

**Décision.** v1 : boucles imbriquées sur index au sein d'un opérateur de motif de base unique (pile de curseurs,
aucune allocation par solution intermédiaire), jointure par hachage pour le reste. L'interface de curseur expose
`seek` (positionnement au premier élément ≥ clé), brique commune aux jointures par fusion et *leapfrog* prévues
ensuite.

*Réalisation.* Les étapes d'un motif de base s'enchaînent par appels emboîtés plutôt que par une pile de curseurs
explicite ; la jointure par hachage sert aux sous-motifs isolés. Les mesures (`performances.md`) confirment le
point faible attendu : la jointure de deux motifs non sélectifs sur tout le graphe.

## 2.7 Sémantique et optimisation de SPARQL

- **Algèbre.** Pérez, Arenas & Gutierrez (2009) formalisent SPARQL par des multi-ensembles de solutions et les
  opérateurs Join, LeftJoin, Union, Minus, Filter. L'évaluation est PSPACE-complète en général, à cause d'`OPTIONAL`.
- **Portée des variables.** Injecter les liaisons de gauche dans l'évaluation du membre droit d'une jointure
  (substitution) n'est correct que si le membre droit ne « voit » pas ces variables autrement que par la jointure :
  un `FILTER` interne, un `OPTIONAL`, un `MINUS`, un `BIND` ou une sous-requête peuvent changer de résultat. Les motifs
  « bien conçus » (*well-designed*, Pérez *et al.* ; Letelier *et al.*, 2012) caractérisent les cas où l'évaluation
  de gauche à droite avec substitution est sûre pour `OPTIONAL`.
- **Estimation de cardinalité.** Les hypothèses d'indépendance échouent sur RDF (prédicats corrélés). Les
  *characteristic sets* (Neumann & Moerkotte, 2011) estiment précisément les étoiles. À défaut, les permutations
  triées donnent **exactement**, par deux recherches dichotomiques, le nombre de triplets de tout motif à préfixe
  constant.
- **Ordre des jointures.** Programmation dynamique (RDF-3X, DPhyp de Moerkotte & Neumann 2008) ou heuristique
  gloutonne guidée par la sélectivité ; l'essentiel du gain vient d'éviter les produits cartésiens et de commencer
  par le motif le plus sélectif.
- **`EXISTS`.** La définition 1.2 (§ 2.2) est une évaluation corrélée : pour chaque solution μ, le motif est évalué
  avec μ injectée au début de chaque groupe.

**Décision.** Optimiseur à base de règles (descente des filtres, fusion des motifs de base, repérage des cas de
substitution sûrs) et ordonnancement glouton des motifs fondé sur des cardinalités exactes de préfixe et sur des
facteurs de branchement estimés par échantillonnage (estimateur de Horvitz-Thompson du nombre de valeurs
distinctes).

*Réalisation.* L'éventail est mesuré directement : cardinalité exacte du motif pour un échantillon de valeurs des
positions liées (document 4, § 4.4.5), sans estimateur du nombre de valeurs distinctes.

## 2.8 Chemins de propriétés

SPARQL 1.1 a d'abord spécifié une sémantique de comptage des chemins conduisant à des explosions combinatoires
(Arenas, Conca & Pérez, 2012). La norme finale — reprise en 1.2 — évalue `*`, `+` et `?` de façon **ensembliste**
(fonction ALP : ensemble des nœuds atteignables), tandis que `/`, `|` et `^` conservent les multiplicités.
L'algorithme de référence est un parcours en largeur avec ensemble de nœuds visités ; quand seule l'extrémité finale
est connue, on parcourt le chemin inversé.

**Décision.** Parcours en largeur sur identifiants avec ensemble de visités ; choix de l'extrémité de départ selon
les liaisons disponibles ; chemins sans fermeture réécrits en motifs ordinaires pour profiter de l'ordonnancement.

## 2.9 Modèles d'exécution

- **Volcano** (Graefe, 1994) : itérateurs tirés un n-uplet à la fois ; simple, coût d'appel par n-uplet.
- **Vectorisé** (MonetDB/X100, Boncz *et al.*, 2005) : lots de colonnes ; meilleur usage du cache et du processeur.
- **Compilé** (HyPer) : génération de code par requête.

**Décision.** v1 : itérateurs sur des solutions de largeur fixe (tableaux d'identifiants 64 bits), avec un opérateur
de motif de base monolithique pour le chemin chaud. La vectorisation est une évolution identifiée.

*Réalisation.* L'évaluation est **poussée** plutôt que tirée : chaque opérateur appelle la suite du traitement
pour chaque solution, sur une ligne de travail unique complétée en place. Le modèle évite toute allocation par
solution ; sa contrepartie est une pile proportionnelle à la taille de la requête, traitée au document 4
(§ 4.5.8).

## 2.10 Concurrence et durabilité

- **MVCC par versions immuables** : les lecteurs conservent une référence sur l'état publié ; un écrivain unique
  construit l'état suivant. C'est la conséquence directe du choix LSM (§ 2.5).
- **Journal d'écriture anticipée** (ARIES, Mohan *et al.*, 1992) : la durabilité vient de l'écriture séquentielle et
  synchronisée d'un enregistrement de *commit* avant acquittement ; les points de contrôle bornent le temps de reprise.
- Stores « mémoire + durabilité » : RDFox, modes mémoire de plusieurs moteurs ; le jeu de données doit tenir en RAM,
  en échange de quoi tous les accès sont des accès mémoire.

**Décision.** Écrivain unique, lecteurs sans verrou sur instantanés ; journal logique des transactions avec somme de
contrôle ; points de contrôle complets et atomiques (écriture puis renommage).

## 2.11 Bibliothèques de base à écrire (contrainte « zéro dépendance »)

- **Expressions rationnelles** (`REGEX`, `REPLACE`). Deux familles : retour arrière (expressif, exponentiel dans le
  pire cas, vulnérable au déni de service) et simulation d'automate de Thompson (1968) popularisée par Cox (2007) et
  la « machine de Pike » : temps O(n·m) garanti, captures prises en charge, pas de références arrière.
  **Décision** : machine de Pike, chemins rapides pour les motifs littéraux ; références arrière non prises en charge.
- **Décimaux exacts** (`xsd:decimal`) : virgule fixe sur 128 bits (18 chiffres fractionnaires), comme le font
  plusieurs moteurs ; dépassement = erreur d'évaluation.
- **Hachage** MD5, SHA-1, SHA-2 : algorithmes publics (RFC 1321, FIPS 180-4).
- **Analyseurs** : descente récursive écrite à la main sur un analyseur lexical dédié, suivant production par
  production les grammaires officielles.

## 2.12 Sources

Sources consultées lors de la recherche :

- [S1] Ali, Saleem, Yao, Hogan, Ngonga Ngomo. *A Survey of RDF Stores & SPARQL Engines for Querying Knowledge Graphs*.
  VLDB Journal, 2022. <https://arxiv.org/pdf/2102.13027>
- [S2] Gubichev. *Query Processing and Optimization in Graph Databases* (thèse, TU München ; chapitres sur RDF-3X,
  compression différentielle, passage latéral d'information). <https://d-nb.info/107424348X/34>
- [S3] Discussion d'implémentation « 6 index plutôt que 3 » (Compact-LTJ / *leapfrog*), projet frogql.
  <https://github.com/pleiad/frogql/issues/55>
- [S4] Bast, Buchhold. *QLever: A Query Engine for Efficient SPARQL+Text Search*. CIKM 2017.
  <https://dl.acm.org/doi/pdf/10.1145/3132847.3132921>
- [S5] Patel-Schneider. *Benchmarking SPARQL Engines on Wikidata Queries*. Wikidata Workshop 2025.
  <https://wikidataworkshop.github.io/2025/papers/paper3.pdf>
- [S6] *Wikidata: Scaling Wikidata / Benchmarking / Existing Benchmarks* (résultats WDBench).
  <https://www.wikidata.org/wiki/Wikidata:Scaling_Wikidata/Benchmarking/Existing_Benchmarks>
- [S7] W3C. *RDF 1.2 Concepts and Abstract Data Model*, Candidate Recommendation Snapshot, 7 avril 2026.
  <https://www.w3.org/TR/2026/CR-rdf12-concepts-20260407/>
- [S8] W3C. *SPARQL 1.2 Update* et *SPARQL 1.2 Protocol*, Working Drafts 2026.
  <https://www.w3.org/TR/sparql12-update/>, <https://www.w3.org/TR/sparql12-protocol/>
- Dépôts de spécifications et de tests `w3c/*` épinglés (document 1, § 1.2).

Références classiques du domaine citées de mémoire (non reconsultées pendant cette phase) :

- Neumann, Weikum. *RDF-3X: a RISC-style engine for RDF*. PVLDB 2008 ; *Scalable join processing on very large RDF
  graphs*. SIGMOD 2009.
- Weiss, Karras, Bernstein. *Hexastore: sextuple indexing for semantic web data management*. PVLDB 2008.
- Neumann, Moerkotte. *Characteristic sets: accurate cardinality estimation for RDF queries with multiple joins*.
  ICDE 2011. — Moerkotte, Neumann. *Dynamic programming strikes back*. SIGMOD 2008.
- Atserias, Grohe, Marx. *Size bounds and query plans for relational joins*. FOCS 2008.
- Ngo, Porat, Ré, Rudra. *Worst-case optimal join algorithms*. PODS 2012.
- Veldhuizen. *Leapfrog Triejoin: a simple, worst-case optimal join algorithm*. ICDT 2014.
- Hogan, Riveros, Rojas, Soto. *A worst-case optimal join algorithm for SPARQL*. ISWC 2019.
- Arroyuelo *et al.* *Worst-case optimal graph joins in almost no space*. SIGMOD 2021.
- Fernández *et al.* *Binary RDF representation for publication and exchange (HDT)*. J. Web Semantics, 2013.
- Pérez, Arenas, Gutierrez. *Semantics and complexity of SPARQL*. ACM TODS, 2009.
- Letelier, Pérez, Pichler, Skritek. *Static analysis and optimization of semantic web queries*. PODS 2012.
- Arenas, Conca, Pérez. *Counting beyond a yottabyte, or how SPARQL 1.1 property paths will prevent adoption of the
  standard*. WWW 2012.
- Hartig. *Foundations of RDF\* and SPARQL\**. AMW 2017.
- O'Neil, Cheng, Gawlick, O'Neil. *The log-structured merge-tree*. Acta Informatica, 1996.
- Mohan *et al.* *ARIES: a transaction recovery method…*. ACM TODS, 1992.
- Graefe. *Volcano — an extensible and parallel query evaluation system*. IEEE TKDE, 1994.
- Boncz, Zukowski, Nes. *MonetDB/X100: hyper-pipelining query execution*. CIDR 2005.
- Thompson. *Regular expression search algorithm*. CACM, 1968. — Cox. *Regular expression matching can be simple and
  fast*, 2007.
