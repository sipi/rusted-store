# D3. Stockage sur disque à mémoire bornée — contraintes techniques

> Chantier « mode disque », document 3/5. Il fixe le cadre de l'architecture (document D4) : contraintes
> héritées du projet, objectifs chiffrés, limites assumées. Les contraintes générales du projet restent celles
> de [`03-contraintes-techniques.md`](../03-contraintes-techniques.md).

## D3.1 Contraintes héritées

| Id | Contrainte | Conséquence pour ce chantier |
|---|---|---|
| CT-01, CT-02 | Rust stable, **aucune dépendance externe**, bibliothèque standard seule | Pas de moteur clé-valeur tiers, pas de bibliothèque de compression, pas de `libc` : tout le stockage est écrit dans le dépôt. |
| — | `#![forbid(unsafe_code)]` dans toutes les *crates* | **Pas de projection de fichier en mémoire** (`mmap`), pas d'entrées-sorties directes ni asynchrones du noyau : les seuls accès possibles sont les lectures et écritures de `std::fs`. Pas de conversion sans copie d'octets en entiers : un bloc lu est décodé. |
| CT-03 | Construction par `cargo build`, sans script de construction ni code C | Idem. |
| CT-01 | Version minimale de Rust 1.89 | Lectures positionnées par `std::os::unix::fs::FileExt` (stable depuis longtemps) ; verrou de répertoire par `File::try_lock` (1.89). |

## D3.2 Compatibilité

| Id | Contrainte |
|---|---|
| CD-C1 | Le **mode mémoire ne change pas** : mêmes formats de fichiers, mêmes API, mêmes résultats. Un répertoire créé par la version 0.1.0 s'ouvre sans conversion. |
| CD-C2 | Les changements d'API sont **additifs** : nouveaux champs d'options munis de valeurs par défaut, nouvelles commandes ou options. Aucune signature publique de `rusted-store` n'est retirée. |
| CD-C3 | Le format du mode disque porte un **numéro de version** dans le manifeste et dans chaque fichier ; il peut encore changer tant que le projet est en version 0.x, auquel cas l'ancienne version est refusée avec un message clair. |
| CD-C4 | Le code du mode disque vit dans la *crate* `rusted-storage` ; le moteur SPARQL n'en connaît rien. Il ne voit que les parcours d'index et le dictionnaire, comme aujourd'hui. |

## D3.3 Objectifs chiffrés

Mesurés sur la machine de développement décrite dans [`performances.md`](../performances.md) (2 cœurs virtuels,
3,8 Gio de mémoire, disque du bac à sable), avec les données synthétiques de `rusted bench`. « Budget » désigne
le budget mémoire du stockage (`--storage-memory`).

Les identifiants CD-01 à CD-12 ci-dessous sont ceux des **objectifs chiffrés du mode disque**. Ils n'ont pas de
rapport avec les contraintes de durabilité que le document 3 du projet numérote aussi CD-01 à CD-06 (§ 3.6) :
hors de la présente série de documents, ils sont cités comme « objectif CD-05 du mode disque ».

| Id | Objectif | Cible | Mesure |
|---|---|---|---|
| CD-01 | Mémoire résidente au repos : magasin ouvert, puis après des requêtes traitées une à la fois | ≤ 1,25 × budget + 32 Mio, pour des fichiers pesant ≥ 10 × le budget | `VmRSS` du serveur après ouverture puis après une série de requêtes (`bench/disk_memory.py`) |
| CD-02 | Mémoire résidente au plus haut pendant un chargement de N-Quads | même borne | `VmHWM` de `rusted load` (même script) |
| CD-03 | Mémoire résidente sous requêtes simultanées, au plus haut puis après elles (l'allocateur du système peut garder une part de leur mémoire de travail) | ≤ borne de CD-01 + plafond par requête × requêtes simultanées | `VmHWM` et `VmRSS` du serveur pendant et après une charge à plusieurs clients (même script) |
| CD-04 | Durée d'ouverture, journal vide | ≤ 200 ms, indépendante du nombre de quads (vérifiée de 1 à 10 millions) | `rusted bench`, mode disque |
| CD-05 | Requête ponctuelle (étoile de 4 motifs), cache chaud | ≤ 3 × la durée du mode mémoire | `rusted bench` |
| CD-06 | Lectures de blocs par recherche ponctuelle, cache froid | ≤ 2 par niveau sur disque et par motif | compteurs du cache |
| CD-07 | Parcours complet d'un index sur disque | ≥ 10 millions de clés par seconde | `rusted bench` |
| CD-08 | Chargement de 10 millions de triplets dans un magasin vide, budget de 256 Mio | ≥ 100 000 triplets par seconde | `rusted bench` |
| CD-09 | Espace disque au repos | ≤ 110 octets par triplet du graphe par défaut (jeu de mesure) ; ≤ 2 × ce volume pendant une fusion | taille du répertoire |
| CD-10 | Transaction durable d'un triplet | même ordre de grandeur qu'en mode mémoire (≤ 1 ms) | `rusted bench` |
| CD-11 | Mode mémoire, objectifs CP-01 à CP-07 | pas de dégradation au-delà de 10 %, bruit de mesure compris | `rusted bench`, avant et après |
| CD-12 | Mémoire fixe par fichier de tranche ouvert | ≤ 1 Kio + 128 octets par million de clés | par construction |

Ces cibles sont des engagements de mesure : l'état d'avancement (document D5, § D5.6) rapporte les valeurs
obtenues, atteintes ou non, comme le document 3 du projet l'a fait pour CP-08. Les sorties des outils de mesure
sont conservées dans [`mesures/`](mesures/).

## D3.4 Capacités et limites dimensionnelles

| Grandeur | Limite | Origine |
|---|---|---|
| Budget mémoire du stockage | 16 Mio au moins | Il faut loger les niveaux volatils et quelques dizaines de blocs. |
| Volume des textes du dictionnaire | 512 Gio | L'identifiant d'une chaîne est sa position, sur 39 bits (document 4, § 4.4.1). |
| Clés par tranche | 2⁴⁰ | Rangs sur 64 bits ; borne pratique très en deçà. |
| Niveaux par index | 8 (inchangé) | Le dernier niveau n'a pas de limite de taille. |
| Descripteurs de fichier ouverts | deux par niveau sur disque et par index, soit moins de 200 | Un descripteur par tranche (ajouts, suppressions). |
| Taille d'une transaction journalisée | au plus 2²⁰ quads modifiés et 16 Mio de textes nouveaux, moins sous un petit budget (8 192 quads et 1 Mio de textes sous 16 Mio : document D4, § D4.2) ; au-delà, la transaction est validée par le manifeste, sans passer par le journal | L'enregistrement de journal est construit en mémoire, dans la part d'écriture du budget. |
| Types de données et étiquettes de langue distincts | 2¹⁹ chacun (inchangé), tenus en mémoire | Document 4, § 4.4.1. |

## D3.5 Concurrence

| Id | Contrainte |
|---|---|
| CD-K1 | Les lectures restent **sans verrou global** : un instantané est une liste de références vers des niveaux immuables, en mémoire ou sur disque. Le seul état partagé modifié par les lecteurs est le cache de blocs, fragmenté, dont chaque fragment a son verrou tenu le temps d'une recherche. |
| CD-K2 | **Écrivain unique** (inchangé). Les fusions vers le disque sont faites par l'écrivain pendant sa transaction ; elles ne bloquent aucune lecture. |
| CD-K3 | Un fichier remplacé n'est supprimé qu'une fois le nouveau manifeste écrit **et** le dernier instantané qui le référence abandonné. |
| CD-K4 | Les permutations d'une même famille sont fusionnées en parallèle (inchangé), chacune écrivant ses propres fichiers. |

## D3.6 Durabilité

| Id | Contrainte |
|---|---|
| CD-D1 | Ordre d'écriture d'une validation : fichiers de tranches complets → enregistrement de journal synchronisé → tranches nouvelles synchronisées → manifeste écrit dans un fichier temporaire, synchronisé, renommé, répertoire synchronisé → nouveau segment de journal. Une panne entre deux étapes laisse un état que l'ouverture sait restituer. |
| CD-D2 | Toute donnée lue sur disque est couverte par une **somme de contrôle** (CRC-32) : bloc de tranche, page de texte, enregistrement de journal, manifeste. |
| CD-D3 | Sans synchronisation du journal (`--no-sync`), l'ordre des écritures est conservé et le journal n'est plus synchronisé ; fichiers de données et manifeste le restent. L'arrêt du processus ne perd rien ; l'arrêt du système peut perdre les dernières transactions journalisées, mais ne rend pas le répertoire illisible. (Le moteur sait aussi ne rien synchroniser — réglage `sync_files` de `DiskOptions`, réservé aux essais.) |
| CD-D4 | À l'ouverture, tout fichier du répertoire que le manifeste ne cite pas et qui porte un nom du mode disque est supprimé. |

## D3.7 Robustesse

| Id | Contrainte |
|---|---|
| CD-R1 | Un fichier tronqué, altéré ou d'une version inconnue produit une `StorageError` explicite, jamais une panique ni une réponse fausse. |
| CD-R2 | Une erreur de lecture pendant une requête fait échouer la requête ; le magasin refuse ensuite de répondre tant qu'il n'a pas été rouvert (arrêt sur défaillance), plutôt que de risquer une réponse partielle. |
| CD-R3 | Une erreur d'écriture (disque plein) fait échouer la transaction en cours et elle seule ; les fichiers qu'elle avait créés sont supprimés ; les lectures continuent et les écritures reprennent sans réouverture. Exception : une erreur après le remplacement du manifeste met le magasin en défaillance jusqu'à sa réouverture. |
| CD-R4 | Les limites de mémoire du mode disque ne reposent sur aucune hypothèse sur les données : ni la longueur des textes, ni le nombre de graphes, ni la répartition des clés. |

## D3.8 Vérification

| Niveau | Moyen |
|---|---|
| Unitaire | Cache de blocs, format des tranches, curseurs, fichier de textes, manifeste : lecture, écriture, cas limites, fichiers altérés. |
| Propriété | L'index LSM à niveaux sur disque est confronté à un modèle (`BTreeSet`) sous des suites aléatoires d'opérations, avec des seuils réduits pour multiplier les fusions. |
| Reprise | Interruption simulée à chaque étape d'une validation ; l'état rouvert est comparé à l'état attendu. |
| Équivalence | Les tests d'intégration du magasin, les suites du W3C et le banc comparatif sont exécutés aussi en mode disque. |
| Mémoire | Script reproductible (`bench/disk_memory.py`) : chargement et requêtes sous un petit budget, relevé de `VmRSS` et `VmHWM`. |
| Non-régression | `cargo test --workspace` ; `rusted bench` en mode mémoire avant et après, comparés par `bench/compare_bench.py`. |

Le détail de ce qui est vérifié, objet par objet, est au document D4, § D4.11.

## D3.9 Plates-formes

Linux x86-64, comme le reste du projet. Les lectures positionnées emploient l'extension Unix de la bibliothèque
standard ; ailleurs, un repli par verrou et déplacement du curseur de fichier est prévu, **non essayé**.
