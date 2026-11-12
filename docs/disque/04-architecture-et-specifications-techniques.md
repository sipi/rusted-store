# D4. Stockage sur disque à mémoire bornée — architecture et spécifications techniques

> Chantier « mode disque », document 4/5. Il décrit les structures, les formats et les algorithmes du mode
> disque, à un niveau suffisant pour les réaliser et les vérifier. Il prolonge le document
> [`04-architecture-et-specifications-techniques.md`](../04-architecture-et-specifications-techniques.md), dont le
> § 4.4 décrit le stockage en mémoire : identifiants, dictionnaire, index LSM, état, transactions, persistance.
>
> **État.** Ce document décrit ce qui est réalisé (lots LD1 à LD8). Les points où la réalisation s'est écartée
> de la conception initiale sont récapitulés au § D4.13.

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
| Cache de blocs | `disk::cache` | Blocs de clés et pages de texte, capacité en octets, remplacement à horloge, fragmenté ; réserve de tampons réemployés |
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
- la taille des **tampons de fusion** : `E / 64`, entre 32 Kio et 512 Kio par fichier lu ou écrit ;
- les **seuils de journalisation** : une transaction passe par le journal si elle modifie au plus
  `min(P, 2²⁰)` quads, crée au plus `min(E / 4, 16 Mio)` de textes et au plus `min(P, 2²⁰)` termes-triplets ;
  au-delà, elle est validée par le manifeste seul (D4.8).

| Budget `B` | Écriture `E` | Cache `C` | Niveaux volatils `m` | Seuil `P` | Tampon de fusion | Textes journalisés |
|---|---|---|---|---|---|---|
| 16 Mio (minimum) | 4 Mio | 12 Mio | 1 | 8 192 quads | 64 Kio | 1 Mio |
| 64 Mio | 16 Mio | 48 Mio | 1 | 57 344 | 256 Kio | 4 Mio |
| 256 Mio (défaut) | 64 Mio | 192 Mio | 2 | 180 224 | 512 Kio | 16 Mio |
| 2 Gio | 256 Mio | 1 792 Mio | 2 | 966 656 | 512 Kio | 16 Mio |

Le budget n'est pas enregistré. Un index rouvert sous un budget qui lui donnerait plus de niveaux volatils
qu'il n'en avait garde en mémoire les seuls niveaux qui précèdent son premier niveau sur disque : un niveau
écrit dans un fichier n'en revient pas.

Dans le code, la répartition est la structure `Tuning` (`disk::context`), dérivée du budget par
`Tuning::from_budget`. Les essais l'imposent directement — avec deux réglages qui ne servent qu'à eux, la
capacité du niveau 0 et le rapport entre niveaux — pour faire passer quelques clés par tous les chemins.

**Hors budget**, avec leur borne :

| Poste | Borne |
|---|---|
| Mémoire de travail des requêtes et des mises à jour | plafond par requête (`--memory-limit`), inchangé |
| Blocs retenus par les parcours en cours | un bloc (16 Kio) par niveau sur disque et par parcours ouvert |
| Structures fixes par tranche ouverte | sommet de l'index : 8·N octets par bloc d'index, c'est-à-dire par K² clés — 122 octets par million de clés pour N = 4, 52 pour N = 3 |
| Types de données, langues | en mémoire, bornés à 2¹⁹ entrées chacun |
| Termes-triplets | en mémoire dans la première livraison (144 octets par terme-triplet distinct) — exigence EF-DSK-MEM-07 différée |
| Table des nœuds anonymes d'un document en cours de chargement | une entrée par étiquette distincte du document |
| Document Turtle, TriG ou RDF/XML en cours de chargement | lu en entier avant analyse — exigence EF-DSK-OPS-08 différée ; borné par `--max-body-size` au serveur, par le plafond de la mise à jour pour `LOAD` ; N-Triples et N-Quads sont lus ligne à ligne |
| Allocateur | fragmentation et mémoire retenue par l'allocateur du système (voir ci-dessous) |

**Ce que la mesure a montré** (`bench/disk_memory.py`, résultats dans [`mesures/`](mesures/)). L'allocateur du
système tient une réserve de mémoire par fil ; la mémoire qu'un fil libère n'est réemployée que par lui.

1. Dans la première réalisation, chaque bloc lu recevait sa propre allocation. Un bloc lu par un fil et chassé
   du cache par un autre faisait passer sa mémoire d'une réserve à l'autre, et la mémoire résidente du serveur
   croissait avec le nombre de fils, jusqu'à une capacité de cache par fil : 79,5 Mio sous un budget de 16 Mio
   et 8 fils, pour 26 Mio avec une seule réserve (`MALLOC_ARENA_MAX=1`).
2. Réemployer les tampons, avec une réserve par nature de bloc, n'a pas suffi : un cache dont le contenu bascule
   des blocs d'index vers les pages de texte libérait les uns pour allouer les autres. 149,5 Mio sous un budget
   de 64 Mio et 4 fils.
3. Blocs de clés et pages de texte tiennent désormais dans les mêmes tampons (D4.4), et la mémoire résidente ne
   dépend plus du nombre de fils : 31,2 Mio en fin de mesures sous 16 Mio et 16 fils, 70,0 Mio sous 64 Mio et
   4 fils, pour des fichiers de 14 fois le budget.

Reste, hors budget, la mémoire de travail des requêtes, que l'allocateur peut garder un temps après elles ; elle
est bornée par le plafond par requête et le nombre de requêtes simultanées.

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
accumule les premières clés, écrit les blocs d'index et le sommet. Une tranche vide n'a pas de fichier. Une
tranche n'est **synchronisée qu'au moment où un manifeste va la citer** : celles qu'une transaction crée puis
remplace avant de valider ne le sont jamais.

**Cycle de vie d'un fichier.** Une tranche naît *non validée* : si sa dernière référence disparaît (transaction
abandonnée), le fichier est supprimé. Quand un manifeste qui la cite est écrit, elle devient *vivante*. Quand
un manifeste ultérieur ne la cite plus, elle devient *périmée* et son fichier est supprimé à la disparition de
sa dernière référence — c'est-à-dire quand plus aucun instantané ne la lit (CD-K3).

## D4.4 Cache de blocs

- Clé : (numéro de fichier, numéro de bloc). Les numéros de fichier ne sont jamais réutilisés : une entrée ne
  peut pas désigner un autre contenu.
- Valeur : un bloc de clés (`KeyBlock` : les octets du fichier, lus comme des mots de 64 bits petit-boutistes,
  sans décodage) ou une page de texte validée (`TextPage`). L'un et l'autre sont des références partagées vers
  un tampon d'octets.
- Capacité en octets, répartie sur 16 **fragments** choisis par hachage de la clé ; chaque fragment a son verrou.
- Remplacement **à horloge** : chaque entrée porte un bit de référence, mis à chaque lecture ; l'aiguille libère
  la première entrée dont le bit est nul et efface les bits qu'elle croise. Une entrée neuve entre avec un bit
  nul : un long parcours séquentiel ne chasse pas les blocs souvent lus.
- Deux fils qui manquent le même bloc le lisent chacun ; le second dépôt remplace le premier.
- Un bloc sorti du cache reste vivant tant qu'un curseur le référence (hors budget, voir D4.2).
- **Réserve de tampons.** Le tampon d'un bloc abandonné par son dernier détenteur n'est pas rendu à
  l'allocateur : il rejoint une réserve où la lecture suivante le reprend, quel que soit le fil. Blocs de clés
  et pages de texte ont le même gabarit (16 Kio et 4 octets de somme de contrôle) et se passent les mêmes
  tampons : un cache dont le contenu bascule des index vers les textes — un export après des recherches —
  n'alloue rien. La réserve garde toujours jusqu'à 32 tampons (0,5 Mio, pris sur la capacité du cache), et
  au-delà tant que cache et réserve tiennent ensemble dans la capacité, ce qui retient les tampons d'un fichier
  retiré d'un seul coup après une fusion. Un tampon hors gabarit (bloc long de texte, fichier écrit sous une
  autre taille de bloc) est rendu à l'allocateur.

Compteurs : succès, échecs, évictions, octets en réserve, tampons demandés à l'allocateur ; blocs et octets lus
dans les fichiers, octets écrits.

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
(CD-R3) : elle seule échoue, l'index reste dans l'état précédent, les lectures continuent et la transaction
suivante peut réussir sans réouverture. Une lecture qui échoue pendant un parcours ne peut pas remonter par
l'itérateur : elle arme le **verrou de défaillance** du contexte et le parcours s'arrête. La façade consulte ce
verrou à la fin de chaque requête et de chaque export, et la transaction avant de valider : le résultat partiel
est remplacé par l'erreur, qui nomme le fichier, et le magasin reste en défaillance jusqu'à sa réouverture
(CD-R2). Les accès qui ne rendent pas d'erreur (`Store::contains`, `quads_matching`, `named_graphs`) ne font
pas ce contrôle : l'appelant dispose de `Store::health`.

## D4.6 Dictionnaire

### Textes : `strings.dat`

Le fichier est une suite de **pages** de 16 Kio. Une page contient des enregistrements `longueur · texte` ; la
longueur est écrite en chiffres de 5 bits, poids faibles d'abord, dans des octets ASCII de 0x40 à 0x7F (le bit
0x20 annonce un chiffre de plus), si bien qu'une page est du texte UTF-8 valide, qu'elle se partage telle
quelle et qu'un octet nul ne peut être que du remplissage. Un texte ne chevauche jamais deux pages : s'il ne
tient pas dans la page courante, celle-ci est complétée par des octets nuls. Les 8 derniers octets d'une page
portent le CRC-32 du reste, en hexadécimal. Un texte plus long qu'une page occupe seul un *bloc long* : une
suite de pages entières, close par la même somme de contrôle.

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

Types de données et langues (bornés) : ils sont tenus en mémoire **avec leurs textes**, qui ne passent pas par
`strings.dat` ; le manifeste en porte la liste et le journal les ajouts. Termes-triplets (première livraison),
compteur de nœuds anonymes. Les termes-triplets sont en outre écrits à la suite dans `triples.dat` — 28 octets
par terme : ses trois composants et un CRC-32 — et relus à l'ouverture.

Conséquence visible : en mode disque, le décompte des chaînes du dictionnaire (`rusted stats`) ne comprend pas
les IRI des types de données.

### Interface

`Dictionary::text(id)` rend un texte emprunté (mode mémoire) ou une vue sur une page partagée (mode disque) ;
`TermDict`, seul intermédiaire du moteur SPARQL, la transmet par une nouvelle variante de `StrRef`. En mode
disque, `Dictionary::str` n'a pas de sens (elle rend une référence empruntée au dictionnaire) : le code qui lit
un texte passe par `text`.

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
langues ; pour chacun des onze index (neuf permutations, ensemble des graphes, index du dictionnaire), le
nombre de clés que tiennent ses fichiers et ses niveaux sur disque (indice, numéro et taille des tranches
d'ajouts et de suppressions) ; pour chaque **famille**, son repère de rejeu. Les clés des niveaux volatils ne
sont pas comptées : le rejeu du journal les rétablit.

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

- pour le dictionnaire : les octets ajoutés à `strings.dat` (position, contenu), les types, langues et
  termes-triplets nouveaux avec leur indice de départ, les compteurs. Les couples (hachage, identifiant) ne sont
  pas écrits : le rejeu les recalcule en relisant les textes ajoutés ;
- les modifications normalisées de la transaction (format existant).

Une transaction qui dépasse l'un des seuils de journalisation (D4.2 : quads modifiés, octets de texte créés,
termes-triplets créés) n'est pas journalisée : elle est validée par le manifeste seul.

Seul le dernier segment peut finir par un enregistrement incomplet. Un enregistrement de longueur nulle met
fin au rejeu : c'est la trace d'un fichier allongé sans ses données lors d'une panne, non un enregistrement.

### Validation

1. Pour chaque famille dont les fichiers ont changé depuis le dernier manifeste, **vider ses niveaux volatils**
   sur disque. Pour toutes les familles si la transaction n'est pas journalisable ou si le journal conservé
   dépasse 64 Mio.
2. Si la transaction est journalisable, écrire son enregistrement dans le segment courant et le synchroniser.
3. Si des fichiers ont changé : compléter et synchroniser `strings.dat` et `triples.dat` ; synchroniser les
   tranches nouvelles ; écrire le manifeste (fichier temporaire, synchronisation, renommage, synchronisation du
   répertoire) avec, pour chaque famille **sans entrée volatile**, un repère égal au numéro du **nouveau**
   segment ; ouvrir ce segment ; supprimer les segments antérieurs au plus petit repère ; marquer vivantes les
   tranches nouvelles, périmées les tranches remplacées.
4. Publier l'état.

Si le manifeste d'une transaction **journalisée** ne peut pas être écrit, la transaction est tout de même
acquise — son enregistrement de journal est durable — et le manifeste est refait à la validation suivante ; le
segment préparé et le fichier temporaire sont retirés. Si l'écriture échoue **après** le renommage, l'état en
mémoire et l'état sur disque ne s'accordent plus : le magasin se met en défaillance jusqu'à sa réouverture.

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
| Disque plein pendant une fusion, un enregistrement de journal ou un manifeste | La transaction échoue seule ; ses fichiers sont supprimés ; les lectures continuent ; les écritures reprennent quand la place revient |

## D4.9 Transactions

- **Application automatique** : au-delà de `P` quads en attente, la transaction les applique à son état de
  travail. Un chargement de taille arbitraire n'accumule donc rien ; son atomicité tient au fait que l'état de
  travail n'est publié qu'à la validation, et les fichiers qu'il a créés supprimés s'il est abandonné.
- **Vidage d'un graphe nommé** par tranches de `P` clés.
- **`COPY`, `MOVE`, `ADD`** : le graphe source est parcouru sur un instantané de l'état de travail pendant que
  la transaction écrit la destination, dont les ajouts sont appliqués par lots de `P`. Source et destination
  diffèrent toujours — transférer un graphe sur lui-même est sans effet —, si bien que ce qui reste à lire ne
  change pas. La destination de `COPY` et de `MOVE` est d'abord vidée, la source de `MOVE` ensuite, toutes
  deux par tranches. Rien n'est tenu en mémoire au-delà d'un lot : 18 Mio résidents pour 3 millions de triplets
  sous un budget de 16 Mio, contre 85 Mio quand le graphe source était lu d'abord en entier. En contrepartie,
  l'instantané retient jusqu'à la fin du transfert les fichiers que la transaction avait écrits avant lui, même
  remplacés par une fusion : l'espace disque transitoire d'une requête qui enchaîne de gros transferts en est
  accru (D5, § D5.6).
- **Échec** : après une erreur d'écriture, la transaction ignore les opérations suivantes et sa validation
  rend l'erreur. L'échec ne touche que cette transaction : la suivante repart de l'état publié, et l'écrivain du
  dictionnaire oublie l'erreur en gardant ce qu'il avait à écrire.
- **Point de contrôle** (`Store::checkpoint`, `rusted checkpoint`) : une transaction vide, tenue pour non
  journalisable — elle vide toutes les familles, écrit le manifeste, supprime tous les segments antérieurs.
- **Compactage** (`Store::optimize`, `rusted optimize`) : fusionne tous les niveaux de chaque index en une
  tranche. L'opération lit et écrit toutes les données et demande, le temps de la réécriture, un espace libre
  égal à celui qu'elles occupent.

## D4.10 Façade, ligne de commande, serveur

- `StoreOptions` gagne `storage` (`StorageMode::Memory` ou `Disk`, `None` : d'après le répertoire, sinon
  mémoire) et `storage_memory` (octets ; 256 Mio par défaut ; moins de 16 Mio est refusé par
  `StorageError::Options`, sans rien créer). Un répertoire ouvert dans un autre mode que le sien est refusé par
  `StorageError::Mode`, dont le message donne la procédure de conversion.
- `Store::storage_mode_of(répertoire)`, `Store::storage_mode()`, `Store::health()` ;
  `Store::from_storage(moteur, options)` pose la façade sur un moteur ouvert sous des réglages plus fins
  (essais).
- `rusted load | query | update | dump | serve | stats | checkpoint | optimize | bench` acceptent `--storage`
  et `--storage-memory` ; `rusted help storage` décrit les deux modes ; `rusted optimize` est nouveau (sans
  effet, et signalé, sur un magasin en mode mémoire).
- `Store::stats` rapporte le mode et, en mode disque (`Stats::disk`), le budget, la taille des fichiers, le
  nombre de tranches et de niveaux, les entrées tenues par le journal, l'état du cache (capacité, occupation,
  réserve, succès, échecs, évictions, allocations) et l'activité des fichiers. `rusted stats` en affiche
  l'essentiel.
- `--no-sync` (`StoreOptions::sync`) ne dispense de synchroniser que le journal : fichiers de données et
  manifeste restent synchronisés, pour qu'un arrêt du système ne laisse pas un répertoire illisible.
- Après chaque requête et chaque export, la façade consulte le verrou de défaillance. Le serveur répond 500 à
  une requête interrompue par une lecture défaillante.

## D4.11 Vérification

Voir D3.8. Les essais de reprise emploient des points d'arrêt injectés dans la validation ; les essais de
propriété réduisent `m`, `K` et les capacités de niveau pour multiplier fusions et blocs sur de petits jeux.

| Objet | Où | Ce qui est vérifié |
|---|---|---|
| Cache, réserve de tampons | `disk::cache` | capacité tenue, horloge, accès simultanés ; réemploi des tampons, gabarits, bascule clés/texte |
| Tranches | `disk::run` | toutes tailles, curseurs, rangs, fichiers altérés ou tronqués, cycle de vie des fichiers, lecteurs simultanés sur un jeu fixe de tampons |
| Fusions, index à niveaux | `disk::merge`, `lsm` | confrontation à un modèle sous opérations aléatoires, niveaux en mémoire et sur disque mêlés |
| Textes, dictionnaire | `disk::strings`, `dict` | pages, blocs longs, page de fin, collisions de hachage, erreurs d'écriture sans perte |
| Manifeste, journal, reprise | `disk::manifest`, `disk::store` | arrêt à chaque étape d'une validation, journalisée ou non ; journal tronqué ; fichiers orphelins ; instantanés qui retiennent les fichiers remplacés ; disque plein (écritures refusées après *n*) ; campagne aléatoire à graines multiples, avec pannes d'écriture (essai ignoré par défaut, 2 minutes) |
| Façade | `rusted-store/tests/disk.rs` | 46 requêtes et 14 mises à jour comparées à un magasin en mémoire ; modes refusés ; budget ; blocs altérés |
| Façade, scénarios communs | `rusted-store/tests/scenarios` | les scénarios d'intégration du mode mémoire, rejoués en mode disque sous des réglages qui font passer quelques triplets par les fichiers |
| Exécutable | `rusted-cli/tests/cli.rs` | options de stockage, refus, `optimize`, `stats`, `bench --storage disk` |
| Suites du W3C | `rusted-testsuite --storage disk` | 2 683 tests, magasins créés dans des fichiers, fermés et rouverts avant lecture |
| Mémoire | `bench/disk_memory.py` | mémoire résidente du chargement et du serveur contre la borne annoncée |

## D4.12 Évolutions identifiées

| Évolution | Bénéfice |
|---|---|
| Filtres de Bloom par tranche (index primaire, index du dictionnaire) | Test de présence sans lecture : chargements dans un magasin non vide, création de chaînes |
| Chargement massif par tri externe | Débit proche de celui du disque pour un premier chargement |
| Compression des blocs (delta, entiers de longueur variable) et des pages de texte | Espace disque et efficacité du cache × 3 à 5 |
| Niveaux partitionnés en fichiers d'intervalles disjoints, fusions partielles | Pauses d'écriture bornées, espace transitoire réduit |
| Fusions en arrière-plan | Écritures non bloquées par les fusions |
| Termes-triplets sur disque (fichier + index LSM) | EF-DSK-MEM-07 |
| Lecture anticipée des parcours séquentiels | Débit des parcours complets |

## D4.13 Écarts entre la conception initiale et la réalisation

Les sections qui précèdent décrivent la réalisation. Cette liste en retient ce qui diffère de la première
version du document, pour qui l'aurait lue.

| Sujet | Conception initiale | Réalisation | Raison |
|---|---|---|---|
| Seuils de journalisation | 2²⁰ quads, 16 Mio de textes, 2²⁰ chaînes | `min(P, 2²⁰)` quads, `min(E/4, 16 Mio)` de textes, `min(P, 2²⁰)` termes-triplets | L'enregistrement de journal est construit en mémoire : il doit tenir dans la part d'écriture du budget |
| Valeur du cache | bloc de clés décodé, page de texte, chacun dans son allocation | références vers des tampons d'octets réemployés, communs aux deux natures | La mémoire résidente croissait avec le nombre de fils (D4.2) |
| Synchronisation des tranches | à la fin de l'écriture de chaque tranche | quand un manifeste va la citer | Une transaction crée puis remplace des tranches qu'il est inutile de rendre durables |
| `--no-sync` | aucun `fsync` | le journal seul n'est plus synchronisé | Sans synchronisation des fichiers de données, un arrêt du système pouvait rendre le répertoire illisible |
| Chiffres de longueur dans `strings.dat` | octets 0x20 à 0x7F | octets 0x40 à 0x7F, bit de suite 0x20 | Un octet de longueur ne se confond ni avec le remplissage ni avec un début de texte |
| Types de données et langues | dans `strings.dat`, comme les autres chaînes | en mémoire avec leurs textes, listés par le manifeste | Ils sont peu nombreux, bornés, et lus par chaque littéral décodé |
| Couples (hachage, identifiant) du journal | écrits dans l'enregistrement | recalculés au rejeu | Ils se déduisent des textes ajoutés |
| `triples.dat` | 24 octets par terme | 28 octets : somme de contrôle par terme | CD-D2 |
| Manifeste | douze index ; nombre de clés de l'index | onze index ; nombre de clés tenues par les fichiers | L'ensemble des graphes est un seul index ; les niveaux volatils sont rétablis par le journal |
| Repères de rejeu | avancés pour les familles vidées | avancés pour toute famille sans entrée volatile | Une famille que la transaction n'a pas touchée n'a rien à rejouer non plus |
| Erreur d'écriture | la transaction échoue | la transaction échoue seule et les écritures reprennent sans réouverture ; un manifeste impossible à écrire après un enregistrement de journal est refait plus tard | CD-R3, précisé par les essais de disque plein |
| Point de contrôle | opération propre | transaction vide non journalisable | Même chemin de code que toute validation |
| Compactage | `Store::optimize` | aussi la commande `rusted optimize` | Exploitation sans programme |
| Budget refusé | — | `StorageError::Options` sous 16 Mio | EF-DSK-MEM-01 |
| Index rouvert sous un autre budget | non traité | garde en mémoire les seuls niveaux qui précèdent son premier niveau sur disque | Un niveau écrit dans un fichier n'en revient pas |
| Mode mémoire | inchangé | deux retouches : le rejeu du journal s'arrête à un enregistrement de longueur nulle ; l'ouverture refuse un répertoire du mode disque | Robustesse à un fichier allongé sans ses données ; protection contre l'effacement des journaux de l'autre mode |
