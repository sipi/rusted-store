# D2. Stockage sur disque à mémoire bornée — état de l'art

> Chantier « mode disque », document 2/5. Ce document recense les structures et les algorithmes qu'emploient
> les moteurs de stockage sur disque — triple stores et moteurs clé-valeur — et en tire les choix du chantier.
> Il complète le document [`02-etat-de-l-art.md`](../02-etat-de-l-art.md) du projet, dont les § 2.3 à 2.5 et 2.10
> présentent les familles de triple stores, l'encodage par dictionnaire et les structures d'index.
>
> Les faits rapportés ici ont été vérifiés sur les sources listées au § D2.12 quand elles étaient accessibles
> depuis l'environnement de développement (dépôts GitHub, pages publiques) ; les autres références sont des
> publications classiques, citées de mémoire, et signalées comme telles.

## D2.1 Le problème

Tant que les données tiennent en mémoire, un index est un tableau trié et toute recherche est une dichotomie :
c'est ce que fait rusted-store 0.1.0. Au-delà, trois faits dominent la conception.

1. **Un accès à un fichier coûte beaucoup plus qu'un accès mémoire**, et un accès aléatoire beaucoup plus qu'un
   accès séquentiel. Toutes les structures de stockage sur disque visent à lire peu de blocs par recherche et à
   écrire séquentiellement.
2. **La mémoire sert de cache**, à deux étages : celui que le moteur gère (blocs décodés) et celui du système
   d'exploitation (pages de fichier). Le wiki de RocksDB le note : réduire le cache de blocs n'augmente pas
   forcément les lectures physiques, la mémoire rendue profitant au cache de pages [R2].
3. **Borner la mémoire demande de tout compter.** Le même wiki décrit quatre postes — cache de blocs, index et
   filtres, tables en mémoire, blocs retenus par les itérateurs — et rapporte la surprise fréquente : « vous
   allouez 10 Go au cache de blocs et RocksDB en utilise 15 », la différence venant des index et des filtres,
   qui ne sont pas comptés par défaut [R2].

## D2.2 Comment les triple stores stockent sur disque

| Système | Index | Dictionnaire | Mémoire |
|---|---|---|---|
| **Jena TDB** [T1] | Arbres B+ maison à clés de longueur fixe, sans valeur ; SPO, POS, OSP et six index de quads | « Table des nœuds » : fichier à accès séquentiel pour identifiant → nœud ; arbre B+ indexé par un hachage MD5 du nœud pour nœud → identifiant ; identifiants de 8 octets, certaines valeurs encodées dans l'identifiant ; grand cache identifiant → nœud | Fichiers projetés en mémoire |
| **RDF-3X** [T2] | Toutes les permutations de SPO et leurs projections binaires et unaires, en arbres B+ groupés « fortement compressés » ; jointures par fusion | Identifiants entiers | Tampon de pages |
| **Oxigraph** [T3] | RocksDB : une famille de colonnes par permutation (`spog`, `posg`, `ospg`, `gspo`, `gpos`, `gosp`, `dspo`, `dpos`, `dosp`), plus `graphs` | Famille `id2str` ; l'identifiant d'une chaîne est son **hachage SipHash-2-4 sur 128 bits** : aucun index texte → identifiant | Cache de blocs de RocksDB |
| **QLever** [T4] | Permutations immuables, découpées en blocs ; pour chaque bloc, le plus petit identifiant et la position dans le fichier sont gardés en mémoire | Vocabulaire trié, en partie en mémoire et en partie sur disque | Métadonnées de blocs en mémoire, données lues à la demande |
| **HDT** (de mémoire) | Triplets en bitmaps, lecture seule | Dictionnaire trié à codage frontal | Structure compacte, chargée ou projetée |

Trois familles se dégagent : **arbres B+** mis à jour en place (TDB, RDF-3X, et de mémoire Virtuoso et
Blazegraph) ; **arbres LSM** par l'entremise d'un moteur clé-valeur (Oxigraph) ; **permutations immuables**
complétées par des deltas (QLever, HDT). Toutes partagent deux traits : des clés d'index faites d'identifiants
de longueur fixe, et un dictionnaire séparé dont l'accès identifiant → texte est direct.

## D2.3 Arbres LSM

Le principe (O'Neil et al., 1996, de mémoire) : les écritures vont dans une table en mémoire, doublée d'un
journal ; quand elle est pleine, elle est écrite en une fois sous forme de fichier trié immuable ; des fusions
regroupent ensuite ces fichiers. Aucune écriture n'est aléatoire.

LevelDB [L1] en donne la forme classique :

- un **journal** d'environ 4 Mo double la table en mémoire ; quand il est plein, la table devient une **table
  triée** de niveau 0 ;
- les tables sont rangées en **niveaux** ; au-delà du niveau 0, les fichiers d'un niveau couvrent des intervalles
  de clés disjoints, et le niveau L pèse au plus 10^L Mo ;
- une **compaction** prend un fichier du niveau L et les fichiers du niveau L+1 qu'il recouvre, et les fusionne
  en nouveaux fichiers de niveau L+1 ; elle élimine les valeurs remplacées et, s'il n'existe rien de plus
  ancien, les marqueurs de suppression ;
- un **manifeste**, tenu comme un journal, liste les tables de chaque niveau ; un fichier `CURRENT` nomme le
  manifeste en vigueur.

RocksDB [R1] généralise : taille cible de chaque niveau multipliée par 10 (`max_bytes_for_level_multiplier`),
compaction « par niveaux » ou « universelle » (par paliers).

Les deux politiques de fusion s'opposent (Dayan et Idreos, *Dostoevsky*, 2018, de mémoire) :

| | Par niveaux (*leveling*) | Par paliers (*tiering*) |
|---|---|---|
| Tranches par niveau | une | jusqu'au facteur de croissance |
| Lecture | une recherche par niveau | une par tranche |
| Amplification d'écriture | chaque clé est réécrite en moyenne (facteur / 2) fois par niveau | une fois par niveau |
| Espace transitoire | faible | élevé |

RocksDB nomme ces grandeurs amplifications d'écriture, de lecture et d'espace [R1].

**Ce que rusted-store a déjà.** Son index en mémoire est un arbre LSM par niveaux, de facteur 16, dont les
niveaux sont des tableaux immuables partagés par comptage de références (document 4, § 4.4.3). Un instantané
est une liste de références : c'est exactement ce que demande un stockage en fichiers immuables. Le chantier
consiste à **laisser les grands niveaux sur disque** plutôt qu'à changer de structure.

## D2.4 Arbre B+ ou LSM ?

| Critère | Arbre B+ mis à jour en place | LSM en fichiers immuables |
|---|---|---|
| Lecture ponctuelle | une descente d'arbre | une recherche par niveau |
| Parcours | feuilles chaînées | fusion de quelques tranches |
| Écriture | aléatoire (une feuille par clé) | séquentielle, différée |
| Instantanés | copie sur écriture ou versions | gratuits : fichiers immuables |
| Cohérence après panne | journal de pages ou copie sur écriture | remplacement atomique d'un manifeste |
| Code existant réutilisable | aucun | niveaux, fusions, parcours, sondes |

Le LSM l'emporte ici pour trois raisons propres au projet : la structure existe ; les instantanés sans verrou,
acquis du mode mémoire, se conservent sans mécanisme nouveau ; la cohérence après panne se ramène à l'écriture
atomique d'un petit fichier.

## D2.5 Format d'une tranche triée

Les formats de LevelDB et de RocksDB découpent un fichier en **blocs** de quelques kilo-octets (4 Ko par défaut
dans RocksDB, 16 à 32 Ko en production selon son wiki [R2]), suivis d'un **index** qui donne pour chaque bloc
sa première clé et sa position. Chaque bloc porte une somme de contrôle.

Quand le rapport données / mémoire grandit, l'index lui-même devient encombrant. RocksDB le **partitionne** :
l'index est découpé en blocs, surmontés d'un index de premier niveau qui seul reste en mémoire ; les partitions
sont chargées à la demande dans le cache de blocs [R3]. C'est un arbre B+ statique à trois étages. QLever fait
le choix inverse — toutes les métadonnées de blocs en mémoire [T4] — acceptable quand les blocs sont gros.

Avec des clés de **longueur fixe**, un bloc contient un nombre fixe de clés : la position d'une clé dans la
tranche se calcule, et le **nombre exact de clés d'un intervalle** s'obtient par deux recherches, sans lire
l'intervalle. rusted-store s'appuie sur cette propriété pour les estimations de cardinalité de son optimiseur
(document 4, § 4.4.5) ; le format retenu la conserve.

## D2.6 Gérer la mémoire : cache de blocs, et pourquoi pas `mmap`

**Politiques de remplacement.** LRU (liste des moins récemment utilisés), CLOCK (approximation de LRU par un
bit de référence et une aiguille), 2Q, ARC, LRU-K (de mémoire pour ces trois dernières) raffinent le même
compromis entre taux de succès et coût de mise à jour. RocksDB propose un cache LRU et un cache à horloge,
tous deux **découpés en fragments** indépendants pour limiter la contention, chaque fragment ayant son verrou
et sa part de capacité [R4].

**Blocs retenus.** Un bloc en cours de lecture ne peut pas être libéré. RocksDB précise que la taille du cache
peut dépasser sa capacité quand les lectures et les itérations en cours retiennent des blocs [R4]. Toute borne
de mémoire doit donc énoncer cette exception et la borner à son tour.

**Budget unique.** Le *write buffer manager* de RocksDB peut imputer la mémoire des tables en mémoire au cache
de blocs, « pour que la mémoire de RocksDB soit bornée par une seule limite » [R5]. C'est la leçon retenue : un
seul budget, que le moteur répartit.

**`mmap`.** Projeter les fichiers en mémoire délègue le cache au système. Crotty, Leis et Pavlo [M1] en
détaillent les défauts pour un SGBD : pas de maîtrise de l'éviction ni des erreurs d'entrée-sortie, contention
sur les tables de pages, performances qui s'effondrent quand les données dépassent la mémoire. Pour
rusted-store la question est tranchée d'avance : la bibliothèque standard de Rust n'offre pas de projection de
fichier, et le code du projet interdit `unsafe`. Restent les **lectures positionnées** (`pread`), sûres,
utilisables depuis plusieurs fils sur un même descripteur, derrière un cache de blocs explicite — la voie
recommandée par [M1].

## D2.7 Le dictionnaire sur disque

Le dictionnaire pose deux problèmes distincts.

**Identifiant → texte** (décodage des résultats, filtres sur les chaînes). Solution commune : un fichier où les
textes sont écrits à la suite, l'identifiant donnant directement ou presque la position (TDB : « fichier à accès
séquentiel » [T1]). Un cache absorbe les répétitions : le même identifiant revient dans de nombreux résultats.

**Texte → identifiant** (chargement, constantes des requêtes). C'est le poste coûteux : chaque terme lu demande
une recherche. Trois réponses :

- **index par hachage** : TDB indexe un hachage du nœud dans un arbre B+ [T1] ;
- **identifiant = hachage** : Oxigraph prend pour identifiant le hachage sur 128 bits de la chaîne [T3] ; il
  n'y a plus rien à chercher, au prix d'identifiants de 16 octets et d'un ordre sans signification ;
- **dictionnaire trié** : HDT, QLever [T4] ; compact et ordonné, mais coûteux à mettre à jour.

rusted-store a des identifiants de 64 bits dont 39 désignent une chaîne (document 4, § 4.4.1) : trop peu pour
un hachage sans collision. La voie de TDB s'impose : **identifiant = position du texte dans son fichier**, et
**index ordonné sur le hachage du texte**, qui n'est autre qu'un index LSM à clés fixes de plus.

## D2.8 Lire avant d'écrire

Un LSM classique écrit « à l'aveugle » : il n'a pas à savoir si la clé existait. rusted-store, lui, **normalise**
chaque lot : il n'ajoute que des clés absentes et ne supprime que des clés présentes (document 4, § 4.4.3). Il
en tire des décomptes exacts en temps logarithmique et l'annulation des paires ajout/suppression dans les
fusions, mais il doit **tester la présence de chaque clé écrite** — le coût que paie aussi un arbre B+.

Deux techniques réduisent ce coût :

- **sondes triées** : le lot étant trié, la recherche avance dans chaque tranche sans revenir en arrière ; un
  gros lot revient à une lecture séquentielle ;
- **filtres de Bloom** (Bloom, 1970, de mémoire) : une table de bits par tranche répond « absent » sans
  lecture ; 10 bits par clé donnent environ 1 % de faux positifs [R2]. Leur mémoire n'est pas négligeable —
  c'est le poste « index et filtres » du § D2.1 — et les variantes « par blocs » (Putze et al., 2007, de
  mémoire) la rendent paginable.

## D2.9 Chargement massif

La méthode classique est le **tri externe** (Knuth, *The Art of Computer Programming*, vol. 3, de mémoire) :
produire des tranches triées de la taille de la mémoire disponible, puis les fusionner à plusieurs voies.
Oxigraph l'applique : son chargeur accumule des lots en mémoire, les trie, écrit chaque lot en fichiers triés
par famille de colonnes sur plusieurs fils, puis les fait adopter par RocksDB [T3]. Les écritures y sont
aveugles ; rusted-store devra, lui, écarter les quads déjà présents (§ D2.8).

## D2.10 Durabilité et cohérence après panne

- **Journal avant écriture** : l'effet d'une transaction est écrit et synchronisé avant d'être acquitté.
  LevelDB découpe son journal en blocs de 32 Ko dont chaque enregistrement porte une somme de contrôle [L2].
- **Fichiers immuables + manifeste** : un nouvel état est une nouvelle liste de fichiers ; on écrit les
  fichiers, on les synchronise, puis on remplace le manifeste [L1].
- **Remplacement atomique** : écrire un fichier temporaire, le synchroniser, le renommer, synchroniser le
  répertoire. Pillai et al. (OSDI 2014, de mémoire) ont montré que l'oubli de l'une de ces étapes — la
  synchronisation du répertoire surtout — laisse des fenêtres de perte sur plusieurs systèmes de fichiers.
- **Fichiers orphelins** : une panne pendant une fusion laisse des fichiers que le manifeste ne cite pas ;
  l'ouverture les supprime.

rusted-store applique déjà ces règles à son point de contrôle (document 4, § 4.4.6).

## D2.11 Synthèse : choix retenus

| Question | Choix | Raison | Écarté (provisoirement ou non) |
|---|---|---|---|
| Structure | LSM par niveaux, grands niveaux en fichiers immuables | Structure déjà en place ; instantanés gratuits | Arbre B+ en place |
| Fusion | Par niveaux, facteur 16, un fichier par niveau, faite par l'écrivain | Lectures courtes ; code existant | Paliers ; fichiers partitionnés ; arrière-plan (évolutions) |
| Format de tranche | Blocs de clés de longueur fixe, somme de contrôle par bloc, index à deux étages dont seul le sommet est en mémoire | Rang exact ; mémoire fixe par fichier quasi nulle | Métadonnées de tous les blocs en mémoire |
| Accès aux fichiers | Lectures positionnées + cache de blocs à horloge, fragmenté | Seule voie sûre sans dépendance ; maîtrise de la mémoire | `mmap` |
| Budget | Un seul, réparti par le moteur entre cache et écritures | Leçon de RocksDB | Réglages séparés |
| Dictionnaire, identifiant → texte | Identifiant = position dans un fichier de pages de texte | Un seul accès ; modèle de TDB | Table de positions |
| Dictionnaire, texte → identifiant | Index LSM sur (hachage, identifiant) | Réutilise les tranches | Identifiant = hachage (64 bits insuffisants) |
| Présence avant écriture | Normalisation conservée, sondes triées | Décomptes exacts ; sémantique inchangée | Écritures aveugles ; filtres de Bloom (évolution) |
| Chargement massif | Lots bornés appliqués par la voie des transactions | Simplicité, atomicité conservée | Tri externe dédié (évolution) |
| Cohérence après panne | Journal segmenté + manifeste remplacé atomiquement | Pratique établie | Journal de pages |
| Compression | Aucune dans la première livraison ; format versionné | Limiter le risque | Delta + entiers de longueur variable (évolution) |

## D2.12 Sources

Vérifiées depuis l'environnement de développement (révision ou date de consultation indiquée) :

- **[L1]** LevelDB, `doc/impl.md` — dépôt `google/leveldb`, révision `bb74ef7` (2026-10-08).
- **[L2]** LevelDB, `doc/log_format.md` — même révision.
- **[R1]** RocksDB wiki, « Leveled Compaction », « RocksDB Tuning Guide » — dépôt `facebook/rocksdb.wiki`,
  révision `98273e8` (2026-02-07).
- **[R2]** RocksDB wiki, « Memory usage in RocksDB » — même révision.
- **[R3]** RocksDB wiki, « Partitioned Index/Filters » — même révision.
- **[R4]** RocksDB wiki, « Block Cache » — même révision.
- **[R5]** RocksDB wiki, « Write Buffer Manager » — même révision.
- **[T1]** Apache Jena, « TDB Architecture » — <https://jena.apache.org/documentation/tdb/architecture.html>
  (consulté le 2026-11-11).
- **[T2]** T. Neumann, G. Weikum, « RDF-3X: a RISC-style engine for RDF », *PVLDB* 1(1), 2008, p. 647-659 —
  <https://dl.acm.org/doi/10.14778/1453856.1453927> (résumé consulté le 2026-11-11).
- **[T3]** Oxigraph, `lib/oxigraph/src/storage/rocksdb.rs` et `numeric_encoder.rs` — dépôt `oxigraph/oxigraph`,
  révision `78734be` (2026-11-11).
- **[T4]** H. Bast, B. Buchhold, « QLever: A Query Engine for Efficient SPARQL+Text Search », CIKM 2017 —
  <https://ad-publications.cs.uni-freiburg.de/CIKM_qlever_BB_2017.pdf> (extraits consultés le 2026-11-11).
- **[M1]** A. Crotty, V. Leis, A. Pavlo, « Are You Sure You Want to Use MMAP in Your Database Management
  System? », CIDR 2022 — <https://db.cs.cmu.edu/mmap-cidr2022/> (résumé consulté le 2026-11-11).

Citées de mémoire, non revérifiées :

- P. O'Neil, E. Cheng, D. Gawlick, E. O'Neil, « The Log-Structured Merge-Tree (LSM-Tree) », *Acta Informatica*
  33(4), 1996.
- N. Dayan, S. Idreos, « Dostoevsky: Better Space-Time Trade-Offs for LSM-Tree Based Key-Value Stores via
  Adaptive Removal of Superfluous Merging », SIGMOD 2018.
- B. Bloom, « Space/Time Trade-offs in Hash Coding with Allowable Errors », *CACM* 13(7), 1970.
- F. Putze, P. Sanders, J. Singler, « Cache-, Hash- and Space-Efficient Bloom Filters », WEA 2007.
- T. Pillai et al., « All File Systems Are Not Created Equal: On the Complexity of Crafting Crash-Consistent
  Applications », OSDI 2014.
- D. Knuth, *The Art of Computer Programming*, vol. 3, *Sorting and Searching*.
- J. Fernández et al., « Binary RDF Representation for Publication and Exchange (HDT) », *Journal of Web
  Semantics* 19, 2013.
- Politiques de cache : T. Johnson, D. Shasha (2Q, VLDB 1994) ; N. Megiddo, D. Modha (ARC, FAST 2003) ;
  E. O'Neil et al. (LRU-K, SIGMOD 1993).
