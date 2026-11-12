# D1. Stockage sur disque à mémoire bornée — spécifications fonctionnelles

> Projet **rusted-store**, chantier « mode disque ». Document 1/5 de la conception de ce chantier. Voir aussi :
> [état de l'art](02-etat-de-l-art.md), [contraintes techniques](03-contraintes-techniques.md),
> [architecture](04-architecture-et-specifications-techniques.md), [planification](05-planification.md).
> Les documents `docs/01` à `docs/05` décrivent le projet dans son ensemble et restent la référence pour tout
> ce que ce chantier ne modifie pas.

## D1.1 Objet et périmètre

Dans sa version 0.1.0, rusted-store garde **tout le jeu de données en mémoire vive** : dictionnaire et index.
Le disque n'assure que la durabilité (journal des transactions, points de contrôle). La mémoire résidente
mesurée va de 85 octets par triplet du graphe par défaut à plus de 120 octets par quad quand une partie des
données est dans des graphes nommés ([`performances.md`](../performances.md), [`banc-comparatif.md`](../banc-comparatif.md)).
Un jeu de données plus grand que la mémoire disponible ne peut pas être ouvert.

Ce chantier ajoute un second **mode de stockage**, dit « disque », dans lequel :

1. les données (index et dictionnaire) résident dans des fichiers et ne sont lues qu'à la demande ;
2. la mémoire vive consacrée au stockage est **bornée par un budget que l'utilisateur fixe**, quelle que soit la
   taille du jeu de données ;
3. le comportement observable — réponses aux requêtes, transactions, durabilité, interfaces — est celui du mode
   en mémoire.

Le mode en mémoire actuel est conservé tel quel : il reste le plus rapide quand les données tiennent en mémoire.

### Acteurs

| Acteur | Besoin propre à ce chantier | Interface |
|---|---|---|
| Opérateur | Héberger un jeu de données plus grand que la mémoire de la machine ; fixer et vérifier l'empreinte mémoire du serveur | CLI `rusted`, options du serveur |
| Développeur intégrateur | Embarquer le magasin dans une application dont la mémoire est comptée | API Rust (`StoreOptions`) |
| Client applicatif | Aucun changement : mêmes protocoles, mêmes réponses | HTTP |

### Glossaire

- **Mode de stockage** : `memory` (tout en mémoire vive, comportement de la version 0.1.0) ou `disk` (objet de
  ce chantier). Il est fixé à la création d'un répertoire de données.
- **Budget mémoire du stockage** : nombre d'octets de mémoire vive que le moteur de stockage s'autorise en mode
  disque. Il se distingue du **plafond de mémoire de travail d'une requête** (`--memory-limit`), qui existe
  déjà et borne ce qu'une requête ou une mise à jour alloue pour s'évaluer.
- **Cache de blocs** : partie du budget qui conserve en mémoire les blocs de fichier lus récemment.
- **Tranche triée** (*run*) : fichier immuable contenant des clés d'index triées.
- **Niveau volatil** : niveau d'index récent tenu en mémoire, protégé par le journal.
- **Manifeste** : fichier qui liste les tranches composant le magasin ; son remplacement atomique valide un
  changement de fichiers.

## D1.2 Exigences fonctionnelles

Priorités : **P1** indispensable à la première livraison du mode disque ; **P2** attendu ensuite ; **P3** souhaitable.

### D1.2.1 Choix du mode (EF-DSK-MODE)

| Id | Exigence | Prio |
|---|---|---|
| EF-DSK-MODE-01 | Le mode de stockage se choisit à la **création** d'un répertoire de données : option `--storage memory\|disk` des commandes qui ouvrent un magasin, champ `storage` de `StoreOptions`. | P1 |
| EF-DSK-MODE-02 | À défaut d'indication, un répertoire neuf est créé en mode `memory` : le comportement de la version 0.1.0 ne change pas. | P1 |
| EF-DSK-MODE-03 | À l'ouverture d'un répertoire existant, le mode est **reconnu d'après son contenu** ; il n'a pas à être répété. | P1 |
| EF-DSK-MODE-04 | Demander un mode différent de celui du répertoire est **refusé** avec un message qui nomme le mode trouvé et la marche à suivre pour convertir. | P1 |
| EF-DSK-MODE-05 | Conversion d'un mode à l'autre par export puis chargement (`rusted dump`, `rusted load`), documentée. | P1 |
| EF-DSK-MODE-06 | Le mode disque exige un répertoire de données : un magasin sans répertoire (`rusted serve` sans `--location`, `Store::new`) reste en mémoire. | P1 |
| EF-DSK-MODE-07 | Commande de conversion en place d'un répertoire. | P3 |

### D1.2.2 Budget mémoire (EF-DSK-MEM)

| Id | Exigence | Prio |
|---|---|---|
| EF-DSK-MEM-01 | Le budget mémoire du stockage est réglable à l'ouverture : option `--storage-memory <octets>` (suffixes `K`, `M`, `G`), champ `storage_memory` de `StoreOptions`. Valeur par défaut : 256 Mio. Minimum accepté : 16 Mio ; une valeur inférieure est refusée. | P1 |
| EF-DSK-MEM-02 | Le budget n'est pas enregistré dans le répertoire : il peut changer d'une ouverture à l'autre sans conversion. | P1 |
| EF-DSK-MEM-03 | La mémoire vive que le stockage emploie **ne dépend pas de la taille du jeu de données** : cache de blocs, niveaux volatils, tampons d'écriture et de fusion restent sous le budget. | P1 |
| EF-DSK-MEM-04 | La documentation dit précisément ce que le budget **couvre** et ce qu'il **ne couvre pas** (mémoire de travail des requêtes, blocs retenus par les parcours en cours, structures fixes), avec pour chaque exclusion sa borne ou l'option qui la règle. | P1 |
| EF-DSK-MEM-05 | L'empreinte totale du serveur se déduit des réglages : budget du stockage + plafond par requête × requêtes simultanées + part fixe. La part fixe est mesurée et publiée. | P1 |
| EF-DSK-MEM-06 | Le dictionnaire de termes obéit au même budget : ni les textes ni la table texte → identifiant ne sont tenus entièrement en mémoire. | P1 |
| EF-DSK-MEM-07 | Les termes-triplets (RDF 1.2) obéissent au même budget. | P2 |

### D1.2.3 Équivalence fonctionnelle (EF-DSK-EQ)

| Id | Exigence | Prio |
|---|---|---|
| EF-DSK-EQ-01 | Toute requête et toute mise à jour SPARQL rend en mode disque **le même résultat** qu'en mode mémoire sur les mêmes données. | P1 |
| EF-DSK-EQ-02 | Les exigences de stockage et de transactions du document 1 (EF-STO-01 à 06, 08, 10, 11) valent en mode disque : sémantique ensembliste, graphes nommés vides, atomicité, isolation par instantané, lectures et écritures qui ne se bloquent pas, durabilité, reprise automatique. | P1 |
| EF-DSK-EQ-03 | L'API Rust, la ligne de commande et le serveur HTTP sont les mêmes ; seules s'ajoutent les options de D1.2.1 et D1.2.2 et les mesures de D1.2.6. | P1 |
| EF-DSK-EQ-04 | Les garde-fous existants restent en vigueur : délai d'évaluation, plafond de mémoire de travail par requête, taille maximale des corps HTTP. | P1 |

### D1.2.4 Durabilité et reprise (EF-DSK-DUR)

| Id | Exigence | Prio |
|---|---|---|
| EF-DSK-DUR-01 | Une transaction acquittée survit à l'arrêt brutal du processus ; avec la synchronisation activée (réglage par défaut), elle survit aussi à l'arrêt du système. `--no-sync` garde le sens qu'il a en mode mémoire. *Réalisé autrement : `--no-sync` ne désactive que la synchronisation du journal ; les fichiers de données restent synchronisés avant d'être cités par le manifeste, faute de quoi un arrêt du système pouvait rendre le répertoire illisible.* | P1 |
| EF-DSK-DUR-02 | Après un arrêt brutal à n'importe quel instant — y compris pendant une fusion de fichiers ou l'écriture du manifeste — l'ouverture restitue exactement l'état de la dernière transaction acquittée. Les fichiers incomplets ou orphelins sont supprimés. | P1 |
| EF-DSK-DUR-03 | La durée d'ouverture **ne dépend pas de la taille des données**, seulement du journal à rejouer, lui-même borné. | P1 |
| EF-DSK-DUR-04 | Chaque bloc lu sur disque est vérifié par somme de contrôle. Un bloc altéré produit une **erreur explicite** ; le magasin ne répond jamais à partir de données qu'il sait altérées. | P1 |
| EF-DSK-DUR-05 | Disque plein ou erreur d'écriture : la transaction en cours échoue, le magasin reste dans l'état de la dernière transaction acquittée et continue de servir les lectures. | P1 |
| EF-DSK-DUR-06 | Un répertoire ne peut être ouvert que par un processus à la fois (verrou existant). | P1 |
| EF-DSK-DUR-07 | Le format des fichiers porte un numéro de version ; une version inconnue est refusée à l'ouverture. | P1 |

### D1.2.5 Opérations à mémoire bornée (EF-DSK-OPS)

| Id | Exigence | Prio |
|---|---|---|
| EF-DSK-OPS-01 | **Requêtes** : un parcours d'index ne retient en mémoire qu'un nombre de blocs fixe par niveau, quelle que soit la longueur du parcours. | P1 |
| EF-DSK-OPS-02 | **Chargement** de N-Triples et de N-Quads de taille arbitraire, en une transaction atomique, sous le budget. | P1 |
| EF-DSK-OPS-03 | **Export** complet ou par graphe sous le budget. | P1 |
| EF-DSK-OPS-04 | **Mises à jour SPARQL** : l'écriture de leurs effets se fait sous le budget ; leur évaluation reste bornée par le plafond de mémoire de travail. | P1 |
| EF-DSK-OPS-05 | **Vidage et suppression** d'un graphe nommé de taille arbitraire (`CLEAR`, `DROP`, remplacement par le Graph Store Protocol) sous le budget. | P1 |
| EF-DSK-OPS-06 | **Point de contrôle** et **compactage** déclenchables explicitement, sous le budget. | P1 |
| EF-DSK-OPS-07 | `COPY`, `MOVE` et `ADD` d'un graphe de taille arbitraire sous le budget. | P2 |
| EF-DSK-OPS-08 | Chargement de Turtle, TriG et RDF/XML de taille arbitraire sous le budget (aujourd'hui ces documents sont lus en entier, dans les deux modes). | P3 |
| EF-DSK-OPS-09 | Chargement massif par tri externe : débit proche de celui du disque pour un premier chargement volumineux. | P2 |

### D1.2.6 Observabilité et exploitation (EF-DSK-OBS)

| Id | Exigence | Prio |
|---|---|---|
| EF-DSK-OBS-01 | `rusted stats` et `Store::stats` indiquent : mode de stockage, taille des fichiers sur disque, nombre de fichiers et de niveaux, budget, occupation du cache. | P1 |
| EF-DSK-OBS-02 | Compteurs d'activité : blocs lus sur disque, succès et échecs du cache, octets écrits par les fusions. | P2 |
| EF-DSK-OBS-03 | Les messages d'erreur du mode disque nomment le fichier et la cause (somme de contrôle, version, fichier manquant, espace disque). | P1 |
| EF-DSK-OBS-04 | Le banc comparatif (`scripts/benchmark.sh`) sait mesurer rusted-store en mode disque, comme un moteur de plus. | P1 |

## D1.3 Hors périmètre de la première livraison

- **Compression** des tranches et des textes : le format la prévoit (numéro de version), elle n'est pas réalisée.
- **Compactage en arrière-plan** : les fusions sont faites par l'écrivain, pendant sa transaction. Une écriture
  qui déclenche la fusion d'un grand niveau attend la fin de cette fusion ; les lectures ne sont pas bloquées.
- **Filtres de Bloom** et autres accélérateurs de recherche négative.
- Réplication, sauvegarde à chaud, chiffrement des fichiers, stockage distant.
- Ouverture en lecture seule par plusieurs processus.
- Plates-formes autres que Linux : le code n'emploie que la bibliothèque standard, mais n'est essayé que sous Linux.

## D1.4 Critères d'acceptation

1. **Équivalence** — les suites `w3c/rdf-tests` passent en mode disque avec le même décompte qu'en mode
   mémoire ; le banc comparatif ne relève aucun écart entre rusted-store en mode disque et la référence.
2. **Mémoire bornée** — pour un jeu de données dont les fichiers pèsent au moins dix fois le budget, la mémoire
   résidente du serveur au repos, en chargement et sous requêtes reste sous la borne annoncée (D1.2.2,
   EF-DSK-MEM-05). La mesure est reproductible par un script du dépôt.
3. **Reprise** — des essais automatisés interrompent le magasin à chaque étape d'une validation (journal,
   fichiers de fusion, manifeste) et vérifient l'état restitué.
4. **Non-régression** — tous les tests existants passent ; les mesures du mode mémoire (`rusted bench`) ne se
   dégradent pas au-delà du bruit de mesure.
5. **Performances** — mesurées et publiées avec la configuration matérielle, objectifs du document D3.
6. **Documentation** — README, limites connues, présente série de documents à jour, état de réalisation tenu.

## D1.5 État de réalisation

Tenu à jour dans [`05-planification.md`](05-planification.md) : lots (§ D5.5), valeurs mesurées (§ D5.6),
exigences une à une (§ D5.7), critères d'acceptation (§ D5.8).

En bref, à la première livraison : toutes les exigences **P1** sont réalisées, avec une réserve sur
EF-DSK-DUR-01 (sens de `--no-sync`, ci-dessus). Parmi les exigences **P2** et **P3**, une est réalisée —
`COPY`, `MOVE` et `ADD` sous le budget (EF-DSK-OPS-07) —, une l'est en partie — les compteurs d'activité
(EF-DSK-OBS-02), présents dans l'API et non exposés par le serveur — et quatre ne le sont pas : termes-triplets
sous le budget (EF-DSK-MEM-07), tri externe (EF-DSK-OPS-09), documents Turtle, TriG et RDF/XML en flux
(EF-DSK-OPS-08), conversion en place (EF-DSK-MODE-07). Les six critères d'acceptation sont satisfaits, deux
avec une réserve : un objectif chiffré sur douze n'est pas atteint (CD-05, quand le cache est plus petit que
les données), et un autre l'est avec une réserve (CD-11, seuil de 10 % : le parcours brut de l'index en mode
mémoire est mesuré de 2 à 7 % plus lent qu'avant le chantier sur une machine, et de 13 % sur une série courte,
sans écart sur une seconde machine ; les requêtes ponctuelles y sont plus lentes de 3 % environ).

### Ce que le budget couvre (EF-DSK-MEM-04, EF-DSK-MEM-05)

Le détail et les règles de répartition sont au document D4, § D4.2. En résumé :

| | Poste | Borne |
|---|---|---|
| **Sous le budget** | part d'écriture : niveaux volatils des index, lot en attente d'une transaction, tampons des fusions | un quart du budget, entre 4 et 256 Mio |
| | cache de blocs (blocs d'index, pages de texte du dictionnaire) | le reste du budget |
| **Hors budget** | mémoire de travail des requêtes et des mises à jour | `--memory-limit`, par requête |
| | blocs retenus par les parcours en cours | 16 Kio par niveau sur disque et par parcours ouvert |
| | structures fixes par fichier d'index | 132 à 276 octets par fichier mesurés jusqu'à 10 millions de triplets ; 52 à 122 octets de plus par million de clés |
| | types de données, langues | 2¹⁹ entrées chacun |
| | termes-triplets (RDF 1.2) | **non bornés** : 144 octets par terme-triplet distinct |
| | étiquettes de nœuds anonymes d'un document en cours de chargement | **non bornées** : une entrée par étiquette distincte du document |
| | document Turtle, TriG ou RDF/XML en cours de chargement | **non borné** : lu en entier avant analyse (N-Triples et N-Quads sont lus ligne à ligne) ; le serveur le borne par `--max-body-size`, ou par le plafond de la mise à jour pour `LOAD` |
| | part fixe du processus | mesurée : 3,5 à 3,9 Mio |
| | marge de l'allocateur du système | couverte par la borne annoncée |

Borne annoncée de la mémoire résidente d'un serveur, hors les trois postes non bornés :

> 1,25 × budget + 32 Mio + plafond par requête × requêtes simultanées

Elle est vérifiée par `bench/disk_memory.py` ; les valeurs mesurées en sont loin (D5, § D5.6). Le nombre de
requêtes simultanées est borné par `--threads`.
