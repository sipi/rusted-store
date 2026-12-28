# I3. Inférence RDFS — contraintes techniques

> Chantier « inférence », document 3/7. Le cadre dans lequel l'architecture ([I4](04-architecture-et-specifications-techniques.md))
> doit tenir : contraintes héritées, compatibilité, objectifs, limites assumées, moyens de vérification. Les
> contraintes générales du projet restent celles de [`03-contraintes-techniques.md`](../03-contraintes-techniques.md).

## I3.1 Contraintes héritées

| Id | Contrainte | Conséquence pour ce chantier |
|---|---|---|
| CT-01, CT-02 | Rust stable (version minimale 1.89), **aucune dépendance externe** | Pas de raisonneur ni de moteur Datalog tiers : le moteur de règles est écrit dans le dépôt. |
| — | `#![forbid(unsafe_code)]` dans toutes les *crates* | S'applique à la nouvelle *crate* `rusted-inference`. |
| CD-C1 | Le mode mémoire ne change pas ; `Scan::next` (index à niveaux) n'est pas modifié | L'inférence ne touche pas à `rusted-storage`, à deux méthodes d'accès près, qui ne font que lire : `Snapshot::shared_state` (l'identité d'un instantané) et `TermDict::local_iri` (le nom local qu'une requête a donné à une IRI). |
| — | Banc en Python, bibliothèque standard seule | Le générateur de type LUBM est écrit ainsi. |

## I3.2 Compatibilité

| Id | Contrainte |
|---|---|
| CI-C1 | **Sans inférence, rien ne change** : mêmes résultats, mêmes formats de fichiers, mêmes performances. Le régime par défaut est `simple`. |
| CI-C2 | Les changements d'API sont **additifs** : nouveaux champs d'options munis de valeurs par défaut, nouvelles commandes, deux variantes d'erreur (`EvalError::Inconsistent`, `EvalError::EntailmentMemory`). Aucune signature publique de `rusted-store` n'est retirée. Un code qui construit `QueryOptions` ou `UpdateOptions` champ par champ, sans `..Default::default()`, doit nommer les nouveaux champs. |
| CI-C3 | L'inférence **n'écrit rien dans les données** : ni triplet déduit, ni terme dans le dictionnaire. Un magasin interrogé sous inférence reste lisible par une version antérieure. Dans la version simple, elle n'écrivait aucun fichier non plus ; depuis la deuxième étape de la version optimisée, elle écrit *à côté* des données, dans le dossier d'un magasin durable, des fichiers `closure-*.bin` ([I7.4](07-sauvegarde-des-triplets-deduits.md#le-fichier)). Une version antérieure les ignore, et ce qu'elle écrit entre-temps est rattrapé par le journal, ou fait écarter ces fichiers : vérifié à la main dans les deux modes de stockage, en faisant servir un même magasin tour à tour par l'exécutable d'avant cette étape et par le nouveau. |
| CI-C4 | Le moteur de règles ne connaît ni SPARQL ni le stockage ; le stockage ne connaît pas l'inférence. La jonction se fait dans `rusted-sparql` (évaluation) et `rusted-store` (options, cache). |

## I3.3 Objectifs

### Justesse

| Id | Objectif |
|---|---|
| CI-J1 | **Correction** : tout triplet déduit découle du graphe. Chaque règle est un schéma d'inférence de la norme ; chaque axiome est recopié de la norme. |
| CI-J2 | **Complétude** dans le domaine de EF-INF-LIM-01 : tout triplet bien formé qui découle du graphe et satisfait les conditions de réponse est rendu. |
| CI-J3 | **Indépendance** : la fermeture ne dépend ni de l'ordre des triplets, ni de l'ordre des règles, ni du nom des nœuds anonymes, ni du mode de stockage. |
| CI-J4 | **Monotonie et idempotence** : ajouter des triplets n'en retire aucun de la fermeture ; fermer une fermeture ne l'agrandit pas. |

### Chiffres

| Id | Objectif | Seuil |
|---|---|---|
| CI-N1 | Tests W3C d'inférence exécutés et réussis | 117 (48 + 29 + 40), dans les deux modes pour les 40 |
| CI-N2 | Tests W3C laissés ignorés | 30 au plus (26 OWL, 4 RIF) |
| CI-N3 | Tests d'avant le chantier | 334 réussis, 2683 tests W3C réussis, inchangés |
| CI-N4 | Banc sans inférence, avant et après (`bench/compare_bench.py`) | pas de requête ralentie au-delà du seuil habituel de 10 %, moyenne géométrique dans le bruit |
| CI-N5 | Coût de la version simple sur un jeu de type LUBM | **mesuré et publié**, sans seuil : cette version n'a pas d'objectif de vitesse |

## I3.4 Capacités et limites dimensionnelles

| Id | Limite | Valeur |
|---|---|---|
| CI-L1 | Mémoire des triplets déduits, par magasin | plafond réglable, 1 Gio par défaut ; 72 octets par triplet déduit (trois ordres de 24 octets) |
| CI-L2 | Dépassement du plafond | la requête échoue (`EvalError::EntailmentMemory`), le magasin reste utilisable |
| CI-L3 | Graphe explicite | lu dans les index du magasin, jamais recopié (régimes `rdf`, `rdfs`, `rhodf`) ; recopié en mémoire sous le régime `d` |
| CI-L4 | Temps de calcul | soumis à l'échéance de la requête (`timeout`) : un calcul trop long s'interrompt |
| CI-L5 | Nombre de tours de la saturation | borné par la taille de la fermeture ; en pratique par la profondeur des hiérarchies |
| CI-L6 | Graphes nommés | une fermeture par graphe interrogé ; la part commune à tous (celle du graphe vide) n'est calculée et gardée qu'une fois |

## I3.5 Concurrence

| Id | Contrainte |
|---|---|
| CI-P1 | Le calcul d'une fermeture se fait dans le fil de la requête, sur l'instantané de la requête : il ne bloque ni les écrivains ni les autres lecteurs. |
| CI-P2 | Le cache des fermetures est attaché à un instantané. Deux requêtes concurrentes sur le même instantané peuvent calculer deux fois la même fermeture ; le résultat est le même, une seule est gardée. |
| CI-P3 | Une requête en cours garde sa fermeture même si une écriture survient : elle répond sur son instantané. |

## I3.6 Robustesse

| Id | Contrainte |
|---|---|
| CI-R1 | Aucune donnée ne peut faire boucler le calcul : les règles ne créent pas de termes, la fermeture est finie. |
| CI-R2 | Aucune donnée ne peut épuiser la mémoire du processus : le plafond CI-L1 s'applique pendant le calcul. |
| CI-R3 | Une lecture en échec du mode disque pendant le calcul fait échouer la requête, comme sans inférence. Le magasin refuse ensuite toute requête jusqu'à sa réouverture, qui abandonne les fermetures gardées en mémoire : une fermeture calculée dans ces conditions ne sert jamais. Depuis que les triplets déduits sont sauvegardés, cela demande en outre qu'aucun fichier ne soit écrit après une lecture en échec ([I7.4](07-sauvegarde-des-triplets-deduits.md#quand-un-fichier-est-écrit), EF-INF-SAU-12). |
| CI-R4 | Un graphe incohérent n'est jamais interrogé silencieusement (EF-INF-COH-02). |

## I3.7 Vérification

| Id | Moyen | Ce qu'il établit |
|---|---|---|
| CI-V1 | Suites du W3C | La lecture des normes, par une autorité extérieure. |
| CI-V2 | Contrôle par le modèle (CA-INF-03) | La complétude : la fermeture est un modèle. Écrit d'après les conditions normatives, sans les règles. |
| CI-V3 | Second calcul par le moteur SPARQL (CA-INF-04) | L'application des règles : deux moteurs d'appariement indépendants, une même table de règles. |
| CI-V4 | ρdf face à RDFS (CA-INF-05) | Deux tables de règles indépendantes, mêmes conclusions là où elles doivent coïncider. |
| CI-V5 | Propriétés (CI-J3, CI-J4) sur graphes aléatoires | L'absence d'effet d'ordre, de nommage, de stockage. |
| CI-V6 | Mutations (CA-INF-06) | Que les tests voient chaque règle, chaque axiome, chaque condition de réponse. |
| CI-V7 | Exemples des normes | Les exemples de *Entailment Regimes* (§ 1.2, 3.1, 3.2, 3.4, 3.5, 9, 10) sont des tests, à la lettre. |
| CI-V8 | Banc avant/après | CI-C1. |
| CI-V9 | La version simple comme oracle ([I6.6](06-maintenance-incrementale.md#i66-vérification)) | Que la version optimisée rend ce que rend la version simple : mêmes triplets, mêmes réponses, mêmes refus, à chaque état d'un magasin que l'on modifie. |

Les graphes aléatoires sont tirés sur un petit vocabulaire (quelques classes, propriétés, individus,
littéraux, nœuds anonymes, plus le vocabulaire RDFS lui-même, y compris en sujet et en objet), pour que les
règles se déclenchent souvent et se combinent. Les graines sont fixes : un échec se rejoue.

## I3.8 Plates-formes

Celles du projet. Le code ajouté n'a pas de partie propre à un système.
