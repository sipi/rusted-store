# D4. Stockage sur disque à mémoire bornée — architecture et spécifications techniques

> Chantier « mode disque », document 4/5. Il décrit les structures, les formats et les algorithmes du mode
> disque, à un niveau suffisant pour les réaliser et les vérifier. Il prolonge le document
> [`04-architecture-et-specifications-techniques.md`](../04-architecture-et-specifications-techniques.md), dont le
> § 4.4 décrit le stockage en mémoire : identifiants, dictionnaire, index LSM, état, transactions, persistance.

## D4.1 Vue d'ensemble

Le mode disque ne remplace pas le moteur de stockage : il **déplace sur disque ce qui grossit avec les
données** et borne ce qui reste en mémoire.

```
                         moteur SPARQL (inchangé)
                    parcours d'index │ dictionnaire
   ┌────────────────────────────────┴─────────────────────────────────┐
   │ State : 9 permutations + graphes          Dictionary             │
   │   LsmIndex<N>                               textes : fichier de  │
   │   ├─ niveaux volatils (mémoire) ◄─ journal   pages + page de fin │
   │   └─ niveaux sur disque : tranches triées   index (hachage, id)  │
   │        immuables, lues par blocs             = un LsmIndex<2>    │
   └───────────────┬──────────────────────────────────┬───────────────┘
                   │      cache de blocs (budget)     │
                   └──────────────┬───────────────────┘
        run-*.dat   strings.dat   triples.dat   wal-*.log   MANIFEST   LOCK
```

| Composant | Module (`rusted-storage`) | Rôle |
|---|---|---|
| Contexte disque | `disk::context` | Répertoire, cache, numérotation des fichiers, réglages dérivés du budget, verrou de défaillance, compteurs |
| Cache de blocs | `disk::cache` | Blocs décodés, capacité en octets, remplacement à horloge, fragmenté |
| Tranche triée | `disk::run` | Format de fichier, écriture en flux, recherche de rang, curseurs |
| Index à niveaux | `lsm` | Niveaux en mémoire ou sur disque ; fusions en flux ; parcours mixtes |
| Fichier de textes | `disk::strings` | Pages de texte, page de fin, lecture par identifiant |
| Dictionnaire | `dict` | Aiguillage mémoire / disque ; index (hachage, identifiant) |
| Manifeste | `disk::manifest` | Liste des fichiers, compteurs, repères de rejeu ; remplacement atomique |
| Persistance | `disk::store` | Ouverture et reprise, journal segmenté, politique de vidage, validation |

Le moteur SPARQL ne voit rien de ce découpage (CD-C4) : il reçoit des itérateurs de quads et des textes.

## D4.2 Budget mémoire

Le budget `B` (`--storage-memory`) est réparti une fois, à l'ouverture.

| Part | Règle | Ce qu'elle borne |
|---|---|---|
| Écriture `E` | `B / 4`, entre 4 Mio et 256 Mio | niveaux volatils, lot en attente d'une transaction et ses copies de tri, tampons d'entrée-sortie des fusions |
| Cache `C` | `B − E` | blocs d'index et pages de texte conservés |

De `E` découlent :

- le **nombre de niveaux volatils** `m` : 2 si `E` ≥ 48 Mio, sinon 1. Les niveaux 0 à `m − 1` de chaque index
  sont en mémoire (au plus 4 096 puis 65 536 entrées par niveau) ; les suivants sont sur disque ;
- le **seuil d'application** `P` d'une transaction : nombre de quads en attente au-delà duquel la transaction
  les applique à son état de travail sans attendre la validation. `P = (E − réserve) / 256`, borné entre 4 096
  et 2²², la réserve valant 20 Mio pour `m = 2` et 2 Mio pour `m = 1`. Le diviseur est le coût transitoire d'un
  quad de graphe nommé pendant son application (la clé et ses copies permutées et triées) ;
- la taille des **tampons de fusion** : `E / 64`, entre 32 Kio et 512 Kio par fichier lu ou écrit.

**Hors budget**, avec leur borne :

| Poste | Borne |
|---|---|
| Mémoire de travail des requêtes et des mises à jour | plafond par requête (`--memory-limit`), inchangé |
| Blocs retenus par les parcours en cours | un bloc (16 Kio) par niveau sur disque et par parcours ouvert |
| Structures fixes par tranche ouverte | sommet de l'index : 8·N octets par bloc d'index, c'est-à-dire par K² clés — 122 octets par million de clés pour N = 4, 52 pour N = 3 |
| Types de données, langues | en mémoire, bornés à 2¹⁹ entrées chacun |
| Termes-triplets | en mémoire dans la première livraison (144 octets par terme-triplet distinct) — exigence EF-DSK-MEM-07 différée |
| Table des nœuds anonymes d'un document en cours de chargement | une entrée par étiquette distincte du document |
| Allocateur | fragmentation et mémoire retenue par l'allocateur du système |

## D4.3 Tranche triée (`run-<numéro>.dat`)

Une tranche contient `n` clés `[u64; N]` strictement croissantes. Elle est immuable.

```
en-tête (32 octets)
    magique « RSRUN » + version      8 octets
    N (largeur de clé)               u32
    K (clés par bloc)                u32
    n (nombre de clés)               u64
    réservé                          u32
    CRC-32 de l'en-tête              u32
blocs de données      ⌈n / K⌉ blocs ; chacun : ses clés (8·N octets par clé, petit-boutiste), puis CRC-32
blocs d'index         ⌈D / K⌉ blocs ; le bloc j contient la première clé des blocs de données jK … jK + K − 1
sommet                première clé de chaque bloc d'index, puis CRC-32
```

`K = 16 384 / (8·N)` : 2 048, 1 024, 682 ou 512 clés pour N = 1 à 4, soit des blocs d'environ 16 Kio. Tous les
blocs étant pleins sauf le dernier de chaque région, **la position de tout bloc se calcule** à partir de
`(n, K, N)` : le fichier ne contient aucune table de positions.

Seul le **sommet** est chargé à l'ouverture. Blocs de données et blocs d'index passent par le cache.

**Rang d'une clé** (`lower_bound`) : dichotomie dans le sommet → bloc d'index (cache) → dichotomie → bloc de
données (cache) → dichotomie. Le rang vaut `b·K + position`. Deux accès au cache par recherche, quelle que soit
la taille de la tranche : seul le sommet grossit avec elle (122 Kio pour un milliard de clés de quatre
composants).

En découlent, comme pour un tableau en mémoire : `contains`, le **décompte exact d'un intervalle** (différence
de deux rangs), le parcours d'un intervalle (curseur de `rang_bas` à `rang_haut`).

Deux lecteurs :

- **curseur à cache** (`RunCursor`) pour les requêtes et les sondes : il retient le bloc courant, cherche le
  suivant dans le cache et l'y dépose après lecture ;
- **lecteur séquentiel** (`RunReader`) pour les fusions : il lit par grands tampons et **contourne le cache**,
  pour ne pas en chasser les blocs utiles aux requêtes.

L'**écrivain** (`RunWriter`) reçoit les clés en ordre croissant, les écrit par blocs à travers un tampon,
accumule les premières clés, écrit les blocs d'index et le sommet, synchronise le fichier (sauf `--no-sync`).
Une tranche vide n'a pas de fichier.

**Cycle de vie d'un fichier.** Une tranche naît *non validée* : si sa dernière référence disparaît (transaction
abandonnée), le fichier est supprimé. Quand un manifeste qui la cite est écrit, elle devient *vivante*. Quand
un manifeste ultérieur ne la cite plus, elle devient *périmée* et son fichier est supprimé à la disparition de
sa dernière référence — c'est-à-dire quand plus aucun instantané ne la lit (CD-K3).

## D4.4 Cache de blocs

- Clé : (numéro de fichier, numéro de bloc). Les numéros de fichier ne sont jamais réutilisés : une entrée ne
  peut pas désigner un autre contenu.
- Valeur : un bloc de clés décodé (`Arc<[u64]>`) ou une page de texte validée (`Arc<str>`).
- Capacité en octets, répartie sur 16 **fragments** choisis par hachage de la clé ; chaque fragment a son verrou.
- Remplacement **à horloge** : chaque entrée porte un bit de référence, mis à chaque lecture ; l'aiguille libère
  la première entrée dont le bit est nul et efface les bits qu'elle croise. Une entrée neuve entre avec un bit
  nul : un long parcours séquentiel ne chasse pas les blocs souvent lus.
- Deux fils qui manquent le même bloc le lisent chacun ; le second dépôt remplace le premier.
- Un bloc sorti du cache reste vivant tant qu'un curseur le référence (hors budget, voir D4.2).

Compteurs : succès, échecs, octets lus, évictions.

## D4.5 Index à niveaux (`LsmIndex<N>`)

Un niveau reste un couple (ajouts, suppressions) ; chacun des deux est désormais une **tranche en mémoire**
(`Arc<Vec<Key<N>>>`, comme aujourd'hui) ou une **tranche sur disque** (`Arc<RunFile>`). Un index créé sans
contexte disque se comporte exactement comme avant.

**Invariant de placement** : avec un contexte disque, les niveaux d'indice inférieur à `m` sont en mémoire,
les autres sur disque (ou vides).

**Application d'un lot.** Le niveau cible est choisi comme aujourd'hui (premier niveau capable d'accueillir le
lot et tout ce qui est plus récent ; fusion complète quand les suppressions en attente dépassent le quart des
clés visibles).

- Cible inférieure à `m` : fusion en mémoire, par le code existant.
- Cible sur disque : les parties en mémoire sont d'abord fusionnées entre elles, puis une **fusion en flux**
  lit les niveaux concernés (lecteurs séquentiels) et écrit deux nouvelles tranches.

**Fusion en flux.** Pour une clé donnée, les opérations des niveaux fusionnés alternent (invariant de
normalisation). Le résultat ne dépend que de la plus ancienne et de la plus récente : identiques, l'opération
est conservée ; différentes, elles s'annulent. La fusion parcourt donc les flux triés, regroupe les opérations
par clé et applique cette règle. Quand il n'existe aucun niveau plus ancien non vide, les suppressions
résultantes sont vides par construction.

**Vidage** (`flush_volatile`) : fusion des niveaux volatils dans le premier niveau sur disque. Utilisé par les
points de contrôle et par les validations qui doivent rendre une famille d'index entièrement durable (D4.8).

**Lecture.**

| Opération | En mémoire | Sur disque |
|---|---|---|
| `contains` | dichotomie | rang puis comparaison : 2 accès au cache |
| `count_range` | deux dichotomies | deux rangs : au plus 4 accès au cache |
| `range` | tranches de tableau | curseurs de rang à rang |
| sonde triée (`prober`) | recherche par pas exponentiels | curseur qui n'avance que vers l'avant : un bloc n'est lu qu'une fois |

Un parcours (`Scan`) garde sa forme actuelle quand tous les niveaux concernés sont en mémoire ; sinon il passe
par une forme mixte, où chaque niveau est une tranche de tableau ou un curseur. L'algorithme de fusion des
niveaux à la lecture ne change pas.

**Erreurs.** Une écriture qui échoue remonte comme `StorageError` jusqu'à la transaction, qui est abandonnée
(CD-R3). Une lecture qui échoue pendant un parcours ne peut pas remonter par l'itérateur : elle arme le
**verrou de défaillance** du contexte et le parcours s'arrête. La façade consulte ce verrou à la fin de chaque
opération et la transaction avant de valider : le résultat partiel est remplacé par l'erreur (CD-R2).

## D4.6 Dictionnaire

### Textes : `strings.dat`

Le fichier est une suite de **pages** de 16 Kio. Une page contient des enregistrements `longueur · texte` ; la
longueur est écrite en chiffres de 5 bits dans des octets ASCII imprimables (0x20 à 0x7F), si bien qu'une page
est du texte UTF-8 valide et se partage telle quelle (`Arc<str>`). Un texte ne chevauche jamais deux pages : s'il
ne tient pas dans la page courante, celle-ci est complétée par des octets nuls. Les 8 derniers octets d'une
page portent son CRC-32 en hexadécimal. Un texte plus long qu'une page occupe seul une suite de pages entières.

**L'identifiant d'une chaîne est la position de son enregistrement dans le fichier** (39 bits : 512 Gio). Le
décodage est un accès au cache : page `id / 16 384`, position `id mod 16 384`.

La **page de fin**, incomplète, vit en mémoire : l'écrivain la complète, la publie par remplacement d'une
référence partagée, et l'écrit dans le fichier quand elle est pleine. Un lecteur ne reçoit que des identifiants
publiés ; il les lit dans la page de fin publiée ou, en deçà, dans le fichier.

### Index texte → identifiant

Un `LsmIndex<2>` de clés `(hachage du texte, identifiant)`, semblable aux autres index : niveaux volatils en
mémoire, niveaux sur disque en tranches. La graine du hachage est tirée au hasard à la création du magasin et
conservée dans le manifeste. Chercher un texte, c'est parcourir le préfixe `(hachage)` et comparer le texte de
chaque candidat.

L'écrivain garde en plus, pour la durée de sa session : les couples créés depuis leur dernière application à
l'index, et une petite table à accès direct des derniers textes rencontrés, qui évite la recherche pour les
termes répétés (prédicats, classes, sujet courant).

### Ce qui reste en mémoire

Types de données et langues (bornés), termes-triplets (première livraison), compteur de nœuds anonymes.
Les termes-triplets sont en outre écrits à la suite dans `triples.dat` (24 octets par terme) et relus à
l'ouverture.

### Interface

`Dictionary::text(id)` rend un texte emprunté (mode mémoire) ou une vue sur une page partagée (mode disque) ;
`TermDict`, seul intermédiaire du moteur SPARQL, la transmet par une nouvelle variante de `StrRef`.

## D4.7 Fichiers et manifeste

```
LOCK              verrou du répertoire
MANIFEST          état durable de référence (remplacé atomiquement)
wal-<n>.log       segments du journal
run-<n>.dat       tranches triées
strings.dat       textes du dictionnaire
triples.dat       termes-triplets
```

Le **manifeste** (binaire, CRC-32 global) contient : version de format ; prochain numéro de fichier ; numéro du
segment de journal courant ; graine de hachage ; fin durable de `strings.dat`, nombre de chaînes, CRC de la
page de fin ; nombre de termes-triplets ; compteur de nœuds anonymes ; listes des types de données et des
langues ; pour chacun des douze index, son nombre de clés et ses niveaux sur disque (indice, numéro et taille
des tranches d'ajouts et de suppressions) ; pour chaque **famille**, son repère de rejeu.

Un répertoire qui contient `MANIFEST` est en mode disque ; un répertoire qui contient `checkpoint.bin` ou des
journaux sans manifeste est en mode mémoire (EF-DSK-MODE-03).

## D4.8 Journal, validation et reprise

### Familles et repères de rejeu

Les index sont groupés en quatre **familles** qui évoluent ensemble : graphe par défaut (SPO, POS, OSP),
graphes nommés (six permutations), ensemble des graphes, index du dictionnaire. À chaque famille est attaché un
**repère de rejeu** : le numéro du premier segment de journal dont les enregistrements ne sont pas encore
contenus dans ses fichiers. Le journal est conservé à partir du plus petit repère.

### Enregistrement de journal

`longueur u32 | CRC-32 u32 | charge`, comme en mode mémoire. La charge porte :

- pour le dictionnaire : les octets ajoutés à `strings.dat` (position, contenu), les couples (hachage,
  identifiant) créés, les types, langues et termes-triplets nouveaux avec leur indice de départ, les compteurs ;
- les modifications normalisées de la transaction (format existant).

Une transaction qui modifie plus de 2²⁰ quads, ou crée plus de 16 Mio de textes ou plus de 2²⁰ chaînes, n'est
pas journalisée : elle est validée par le manifeste seul.

### Validation

1. Pour chaque famille dont les fichiers ont changé depuis le dernier manifeste, **vider ses niveaux volatils**
   sur disque. Pour toutes les familles si la transaction n'est pas journalisable ou si le journal conservé
   dépasse 64 Mio.
2. Si la transaction est journalisable, écrire son enregistrement dans le segment courant et le synchroniser.
3. Si des fichiers ont changé : compléter et synchroniser `strings.dat` et `triples.dat` ; écrire le manifeste
   (fichier temporaire, synchronisation, renommage, synchronisation du répertoire) avec, pour chaque famille
   vidée, un repère égal au numéro du **nouveau** segment ; ouvrir ce segment ; supprimer les segments
   antérieurs au plus petit repère ; marquer vivantes les tranches nouvelles, périmées les tranches remplacées.
4. Publier l'état.

La règle du point 1 garantit l'exactitude du rejeu : les fichiers d'une famille ne changent qu'en absorbant
tous ses niveaux volatils, donc ou bien une famille n'a pas changé de fichiers depuis que son repère a été
posé, ou bien son repère vient d'être avancé.

### Reprise

1. Verrouiller le répertoire ; lire le manifeste ; ouvrir les tranches ; supprimer les fichiers orphelins.
2. Ramener `strings.dat` à sa fin durable ; vérifier la page de fin.
3. Rejouer les segments à partir du plus petit repère. Pour chaque enregistrement valide du segment `s` :
   réécrire les octets de `strings.dat` (idempotent) ; ajouter types, langues et termes-triplets d'indice
   nouveau (idempotent) ; appliquer les couples du dictionnaire si `s` ≥ repère du dictionnaire ; appliquer
   chaque modification si `s` ≥ repère de sa famille.
4. S'arrêter au premier enregistrement invalide et y couper le segment.

La durée d'ouverture dépend du nombre de tranches et de la taille du journal conservé, non du volume des
données (EF-DSK-DUR-03).

### Cas de panne

| Instant de la panne | État restitué |
|---|---|
| Pendant une fusion | Ancien manifeste ; les tranches inachevées sont orphelines et supprimées ; la transaction, non acquittée, est absente |
| Après l'enregistrement de journal, avant le renommage du manifeste | Ancien manifeste + journal complet : la transaction est rejouée sur les anciens fichiers |
| Après le renommage, avant la suppression des anciens fichiers | Nouveau manifeste ; anciens fichiers orphelins, supprimés |
| Enregistrement de journal tronqué | Transaction non acquittée, ignorée |

## D4.9 Transactions

- **Application automatique** : au-delà de `P` quads en attente, la transaction les applique à son état de
  travail. Un chargement de taille arbitraire n'accumule donc rien ; son atomicité tient au fait que l'état de
  travail n'est publié qu'à la validation, et les fichiers qu'il a créés supprimés s'il est abandonné.
- **Vidage d'un graphe nommé** par tranches de `P` clés.
- **Échec** : après une erreur d'écriture, la transaction ignore les opérations suivantes et sa validation
  rend l'erreur.
- **Point de contrôle** (`Store::checkpoint`, `rusted checkpoint`) : vide toutes les familles, écrit le
  manifeste, supprime tous les segments antérieurs.
- **Compactage** (`Store::optimize`) : fusionne tous les niveaux de chaque index en une tranche.

## D4.10 Façade, ligne de commande, serveur

- `StoreOptions` gagne `storage` (`StorageMode::Memory` ou `Disk`, `None` : d'après le répertoire, sinon
  mémoire) et `storage_memory` (octets).
- `rusted load | query | update | dump | serve | stats | checkpoint` acceptent `--storage` et
  `--storage-memory`.
- `Store::stats` et `rusted stats` rapportent le mode, la taille des fichiers, le nombre de tranches et de
  niveaux, le budget et l'occupation du cache.
- Après chaque opération de lecture, la façade consulte le verrou de défaillance.

## D4.11 Vérification

Voir D3.8. Les essais de reprise emploient des points d'arrêt injectés dans la validation ; les essais de
propriété réduisent `m`, `K` et les capacités de niveau pour multiplier fusions et blocs sur de petits jeux.

## D4.12 Évolutions identifiées

| Évolution | Bénéfice |
|---|---|
| Filtres de Bloom par tranche (index primaire, index du dictionnaire) | Test de présence sans lecture : chargements dans un magasin non vide, création de chaînes |
| Chargement massif par tri externe | Débit proche de celui du disque pour un premier chargement |
| Compression des blocs (delta, entiers de longueur variable) et des pages de texte | Espace disque et efficacité du cache × 3 à 5 |
| Niveaux partitionnés en fichiers d'intervalles disjoints, fusions partielles | Pauses d'écriture bornées, espace transitoire réduit |
| Fusions en arrière-plan | Écritures non bloquées par les fusions |
| Termes-triplets sur disque (fichier + index LSM) | EF-DSK-MEM-07 |
| `COPY`, `MOVE`, `ADD` par tranches | EF-DSK-OPS-07 |
| Lecture anticipée des parcours séquentiels | Débit des parcours complets |
