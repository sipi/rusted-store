# 3. Contraintes techniques

> Document 3/5. Ce document fixe le cadre dans lequel l'architecture (document 4) doit s'inscrire : contraintes
> imposées, objectifs chiffrés, limites assumées de la version 1.

## 3.1 Langage, outillage et dépendances

| Id | Contrainte | Origine |
|---|---|---|
| CT-01 | **Rust stable**, édition 2024. Version de développement : 1.95.0 ; version minimale (MSRV) : **1.89**, première version où le verrouillage de fichier (`File::try_lock`), qui protège le répertoire de données, est stable. | Demande initiale ; outillage disponible |
| CT-02 | **Aucune dépendance externe** : seule la bibliothèque standard (`std`) est utilisée, y compris pour les tests. | Voir ci-dessous |
| CT-03 | Construction par `cargo build` sans étape préalable, sans script de construction (`build.rs`), sans code C. | Simplicité, reproductibilité |
| CT-04 | Les suites de tests W3C ne sont pas copiées dans le dépôt : elles sont récupérées à une révision épinglée par `scripts/fetch-w3c-tests.sh`. Les tests de conformité sont ignorés proprement si elles sont absentes. | Taille du dépôt, licences |

### Pourquoi « zéro dépendance »

C'est à la fois une contrainte subie et un choix assumé.

- **Subie** : l'environnement de développement de ce projet est un bac à sable dont le réseau sortant est limité
  à GitHub, npm et PyPI. `crates.io` y est inaccessible : aucune *crate* ne peut être téléchargée.
- **Assumée** : pour un moteur de base de données, maîtriser l'intégralité du code exécuté a une valeur propre —
  surface d'audit réduite, pas de risque de chaîne d'approvisionnement, temps de compilation courts, performances
  ajustables au cas d'usage (interneur, index, expressions rationnelles à temps borné).

Coût : il faut écrire ce que l'écosystème fournit d'ordinaire — expressions rationnelles, SHA/MD5, décimaux, dates,
JSON, XML, HTTP. Ces briques sont listées et dimensionnées au document 4. Conséquence fonctionnelle directe :
**pas de TLS** (ni serveur HTTPS, ni `SERVICE`/`LOAD` vers `https://`).

### Chaîne d'outils dans le bac à sable

Le compilateur n'était pas installé et `static.rust-lang.org` est inaccessible. La chaîne officielle Rust 1.95.0 a
été obtenue via un miroir tiers (paquet npm) **sans lui accorder de confiance** : aucun de ses scripts n'est
exécuté, et chaque archive est vérifiée par SHA-256 contre les empreintes publiées dans le dépôt officiel
`rust-lang/rust` (fichier `src/stage0` du tag `1.96.0`). La procédure est automatisée et documentée dans
`scripts/bootstrap-toolchain.sh`. Sur un poste normal, `rustup` suffit.

Limite connue : seuls `rustc`, `cargo` et `rust-std` ont pu être vérifiés ; **`rustfmt` et `clippy` ne sont pas
disponibles** dans le bac à sable. Le code suit manuellement le style `rustfmt` par défaut ; un passage de
`cargo fmt` et `cargo clippy` est à prévoir sur un poste équipé.

## 3.2 Plateformes

| Id | Contrainte |
|---|---|
| CT-10 | Cible de référence : Linux x86-64. Le code n'utilise que `std` : il doit compiler sans modification sur macOS, Windows et aarch64 (non vérifié dans le bac à sable). |
| CT-11 | Architecture 64 bits requise (identifiants et tailles sur 64 bits). |
| CT-12 | Matériel de référence pour les mesures : celui du bac à sable — **2 cœurs virtuels, 3,8 Go de RAM**. Les objectifs ci-dessous sont exprimés pour cette configuration modeste. |

## 3.3 Objectifs de performance

Mesurés par le banc fourni (`rusted bench`), compilation `--release`, données synthétiques. **Les résultats
sont publiés dans [`performances.md`](performances.md)** : sept objectifs sur huit sont atteints ; CP-08 ne l'est
pas (1,6 à 3,0 s pour 10 millions de triplets, selon les exécutions).

| Id | Objectif | Cible (2 vCPU) |
|---|---|---|
| CP-01 | Débit de chargement massif N-Triples (analyse + dictionnaire + index) | ≥ 300 000 triplets/s |
| CP-02 | Recherche d'un motif à préfixe constant (premier résultat) | ≤ 2 µs |
| CP-03 | Requête ponctuelle (étoile de 3 à 5 motifs autour d'une constante), hors sérialisation | ≤ 1 ms |
| CP-04 | Débit de parcours d'un motif non sélectif | ≥ 20 millions de triplets/s |
| CP-05 | Prise d'instantané pour une lecture | O(1), ≤ 1 µs |
| CP-06 | *Commit* d'une petite transaction en mémoire (hors `fsync`) | ≤ 100 µs, indépendant de la taille du store (amorti) |
| CP-07 | Empreinte mémoire des index du graphe par défaut | ≤ 80 octets par triplet (3 permutations × 24 octets + marges) |
| CP-08 | Temps de réouverture d'un store persistant | de l'ordre de la seconde par 10 millions de triplets |

Principes de conception qui en découlent :

- aucune chaîne de caractères manipulée sur le chemin chaud des jointures (identifiants 64 bits uniquement) ;
- aucune allocation par solution intermédiaire dans l'évaluation d'un motif de base ;
- parcours séquentiels de tableaux contigus (localité de cache) plutôt que structures chaînées ;
- parallélisme pour la construction des permutations lors des chargements massifs.

## 3.4 Capacités et limites dimensionnelles

| Grandeur | Limite v1 | Raison |
|---|---|---|
| Taille du jeu de données | En mode mémoire : doit tenir en mémoire vive, avec une marge pour les écritures — jusqu'à une fois la taille des index en plus pendant une validation qui fusionne des niveaux. En mode disque : bornée par l'espace disque et par les limites de [`disque/03-contraintes-techniques.md`](disque/03-contraintes-techniques.md), § D3.4 ; essayée jusqu'à 10 millions de triplets | Store en mémoire avec durabilité (§ 3.6) ; index à niveaux immuables (document 4, § 4.4.3) |
| Chaînes distinctes (IRI, formes lexicales) | 2³⁹ | Champ de 40 bits, dont 1 bit réservé aux termes locaux à une requête |
| Types de données distincts, étiquettes de langue distinctes | 2¹⁹ chacun | Champ auxiliaire de 20 bits, dont 1 bit local |
| Termes-triplets distincts, nœuds anonymes | 2⁵⁹ | Charge utile de 60 bits, dont 1 bit local pour les termes-triplets |
| `xsd:integer` | 64 bits signés ; au-delà : erreur d'évaluation (le terme reste stockable) | Performance ; pratique courante |
| `xsd:decimal` | Virgule fixe 128 bits, 18 chiffres après la virgule | Exactitude sans bibliothèque de grands nombres |
| Taille d'un document ou d'une requête | Non bornée par conception ; bornes configurables côté serveur (taille du corps ; le texte d'une requête compte dans son plafond de mémoire) | Robustesse |
| Mémoire de travail d'une requête ou d'une mise à jour | Plafond réglable : aucun par défaut dans la bibliothèque et la ligne de commande, 512 Mio dans le serveur | Une requête de quelques lignes, ou une réponse de service de quelques kilooctets, peut demander des gigaoctets |
| Imbrication des constructions d'une requête (groupes, parenthèses, appels, sous-requêtes) | 128 niveaux | L'analyse est récursive : la borne limite la pile |
| Hauteur de l'arbre d'une requête, chaînes d'opérateurs comprises (`OPTIONAL`, `BIND`, groupes ou additions successifs) | 1024 ; les opérations associatives (`\|\|`, `&&`, `UNION`, alternatives et séquences de chemins) forment des arbres équilibrés et ne sont pas limitées en longueur | Les parcours de l'arbre sont récursifs |
| Motifs d'une requête ou d'une opération de mise à jour (triplets, chemins, éléments de groupe ; données de `INSERT DATA` et de `VALUES` non comprises) | 100 000 | Un motif de base de *n* triplets s'évalue par *n* appels emboîtés |
| Imbrication des termes-triplets | 64, dans toutes les syntaxes et à l'évaluation (`TRIPLE()`, gabarits) | Tout terme enregistré doit pouvoir être exporté puis relu |
| Imbrication des structures d'un document | Turtle, TriG : 128 ; RDF/XML : 136 éléments ; résultats JSON : 144 ; résultats XML : 152 | Analyses récursives |
| Groupes imbriqués d'une expression rationnelle ; taille du motif compilé | 64 ; 50 000 instructions | Idem ; temps de recherche borné |
| Pile demandée à l'appelant de l'API | 256 Kio libres. Une requête dont le besoin estimé dépasse ce seuil est analysée ou évaluée dans un fil créé pour elle, avec une pile à sa mesure | Aucune requête ne peut épuiser la pile du processus |

## 3.5 Concurrence

| Id | Contrainte |
|---|---|
| CC-01 | **Un seul écrivain à la fois** (les transactions d'écriture sont sérialisées), **lecteurs illimités**. |
| CC-02 | Les lecteurs ne prennent aucun verrou durable : ils clonent une référence vers l'état publié (verrou tenu quelques nanosecondes). |
| CC-03 | Niveau d'isolation : *snapshot isolation* ; avec un écrivain unique, elle équivaut à la sérialisabilité. |
| CC-04 | Évaluation d'une requête sur un seul fil en v1 ; le parallélisme est inter-requêtes (serveur) et intra-chargement. |
| CC-05 | Tous les types partagés sont `Send + Sync` ; aucun état global mutable. |

## 3.6 Persistance et durabilité

| Id | Contrainte |
|---|---|
| CD-01 | Modèle : **store en mémoire, durable sur disque** — journal d'écriture anticipée (WAL) + points de contrôle. Les index ne sont pas paginés sur disque en v1. *Un second mode, où index et dictionnaire résident dans des fichiers lus à la demande, a été ajouté ensuite ; ses contraintes sont dans [`disque/03-contraintes-techniques.md`](disque/03-contraintes-techniques.md). Attention aux identifiants : ce document-là numérote ses propres objectifs chiffrés CD-01 à CD-12, sans rapport avec les contraintes CD-01 à CD-06 de la présente section.* |
| CD-02 | Un *commit* n'est acquitté qu'après écriture du journal ; la synchronisation physique (`fsync`) est configurable : activée par défaut (durabilité stricte), désactivable (`StoreOptions::sync`, option `--no-sync` : laissée au système, pour les chargements). |
| CD-03 | Chaque enregistrement du journal porte longueur et somme de contrôle (CRC-32) ; la reprise s'arrête au premier enregistrement invalide. |
| CD-04 | Un point de contrôle est écrit dans un fichier temporaire, synchronisé, puis renommé : il est soit complet, soit absent. |
| CD-05 | Format de fichier versionné (nombre magique + numéro de version) ; ouverture refusée si la version est inconnue. |
| CD-06 | Un répertoire de données est protégé contre l'ouverture simultanée par deux processus (fichier verrou). |

## 3.7 Sûreté, sécurité, robustesse

| Id | Contrainte |
|---|---|
| CS-01 | `unsafe` interdit (`#![forbid(unsafe_code)]`) dans **toutes** les crates, sans exception. Le module de structures de base à blocs `unsafe` envisagé à l'origine n'a pas été nécessaire : les chaînes du dictionnaire sont rangées dans des blocs immuables partagés. |
| CS-02 | Aucune panique sur donnée externe : pas d'`unwrap`/`expect` sur des valeurs issues d'entrées ; arithmétique vérifiée (`checked_*`) dans l'évaluation des expressions. |
| CS-03 | Complexité bornée face aux entrées hostiles : expressions rationnelles en temps linéaire (et interruptibles) ; imbrication, hauteur et nombre de motifs bornés (§ 3.4) ; pile dimensionnée par requête ; délai d'évaluation vérifié partout, y compris hors des parcours d'index (`VALUES`, tables intermédiaires, expressions rationnelles) ; tri borné à la tranche demandée ; **mémoire de travail plafonnée** par requête et par mise à jour, de l'analyse du texte à l'évaluation, réponses de `SERVICE` et documents de `LOAD` compris (document 4, § 4.5.9) ; lecture des documents en temps linéaire quelle que soit leur forme (document XML sur une seule ligne, dizaines de milliers de préfixes ou d'attributs) ; tailles maximales des en-têtes et des corps HTTP. Ces protections sont vérifiées par des tests d'entrées pathologiques (`crates/rusted-store/tests/limits.rs`, `tests/memory.rs`), dont certains s'exécutent dans un processus à espace d'adressage limité. **Limites connues** : le plafond de mémoire est une estimation étalonnée, non une mesure (`docs/performances.md`, § 4) ; il ne couvre pas les chargements hors SPARQL (API de chargement, `rusted load`, Graph Store Protocol), bornés par la seule taille du corps, ni les opérations de gestion de graphes (`COPY`, `MOVE`, `ADD`, `CLEAR GRAPH`, `DROP GRAPH`), ni les données que le magasin conserve, ni les fusions de niveaux de l'index qu'une écriture peut déclencher (jusqu'à une fois la taille des index, le temps de la validation). |
| CS-04 | `LOAD` et `SERVICE` peuvent provoquer des accès réseau et fichier depuis le serveur : désactivés par défaut en mode serveur, activables explicitement. |
| CS-05 | Le serveur n'offre ni TLS ni authentification : il écoute par défaut sur `127.0.0.1` et doit être exposé derrière un frontal. |
| CS-06 | Erreurs typées par couche (syntaxe avec position, évaluation, stockage, E/S) ; les messages ne divulguent pas de chemins internes côté HTTP. |
| CS-07 | Le serveur refuse les écritures qu'un navigateur émet pour le compte d'une page d'une autre origine (en-tête `Origin` étranger), sauf option `cors` : sans cela, toute page Web visitée pourrait modifier un magasin servi sur `localhost`. Les réponses portent `X-Content-Type-Options: nosniff`. |

## 3.8 Qualité et vérification

| Id | Contrainte |
|---|---|
| CQ-01 | `cargo build` et `cargo test` sans avertissement. |
| CQ-02 | Tests unitaires par module ; tests d'intégration de bout en bout (API, CLI, HTTP, reprise après incident). |
| CQ-03 | Conformité vérifiée par un harnais exécutant les manifestes W3C ; les écarts sont listés nommément dans un rapport versionné (pas de liste d'exclusion silencieuse). |
| CQ-04 | Toute optimisation de performance est accompagnée d'une mesure avant/après par le banc fourni. |
| CQ-05 | Documentation des API publiques (`///`) ; documents de conception tenus à jour avec le code. |

## 3.9 Licence

Aucune licence n'est définie dans le dépôt à ce stade : le choix appartient au propriétaire du projet (la pratique
de l'écosystème Rust est la double licence MIT / Apache-2.0). Le code produit ne reprend aucun code tiers ; les
grammaires et suites de tests W3C sont référencées, non copiées.
