# 1. Spécifications fonctionnelles détaillées

> Projet **rusted-store** — triple store haute performance en Rust, conforme à RDF 1.2 et SPARQL 1.2.
> Document 1/5 de la phase de conception. Voir aussi : [état de l'art](02-etat-de-l-art.md),
> [contraintes techniques](03-contraintes-techniques.md), [architecture](04-architecture-et-specifications-techniques.md),
> [planification](05-planification.md).

## 1.1 Objet et périmètre

rusted-store est un système de gestion de données RDF (« triple store », plus exactement *quad store* : il
gère des jeux de données RDF composés d'un graphe par défaut et de graphes nommés). Il doit :

1. stocker, modifier et restituer des jeux de données **RDF 1.2**, y compris les nouveautés de cette version
   (termes-triplets, réificateurs, direction de base des littéraux, annonce de version) ;
2. évaluer des requêtes et des mises à jour **SPARQL 1.2** ;
3. le faire avec un niveau de performance élevé (chargement massif, requêtes interactives, lectures concurrentes) ;
4. être utilisable de trois façons : bibliothèque Rust, outil en ligne de commande, serveur HTTP.

### Acteurs

| Acteur | Besoin principal | Interface |
|---|---|---|
| Développeur intégrateur | Embarquer le store dans une application Rust | API Rust (`rusted-store`) |
| Opérateur / data engineer | Charger, interroger, exporter, administrer | CLI `rusted` |
| Client applicatif | Interroger et mettre à jour à distance | HTTP : SPARQL Protocol, Graph Store Protocol |

### Glossaire

- **Terme RDF** : IRI, nœud anonyme (*blank node*), littéral ou **terme-triplet** (*triple term*, RDF 1.2).
- **Triplet affirmé** (*asserted triple*) : triplet appartenant à un graphe. Un terme-triplet n'est pas affirmé du
  seul fait d'être utilisé comme objet.
- **Réificateur** : sujet d'un triplet `rdf:reifies` dont l'objet est un terme-triplet.
- **Jeu de données** (*dataset*) : un graphe par défaut et zéro ou plusieurs graphes nommés.
- **Quad** : triplet accompagné du nom de son graphe.
- **Solution** : association partielle variables → termes RDF produite par l'évaluation d'un motif SPARQL.

## 1.2 Référentiel normatif

Les spécifications 1.2 sont en cours de normalisation au W3C (groupe *RDF & SPARQL*). À la date de conception
(novembre 2026), *RDF 1.2 Concepts* est en **Candidate Recommendation** (instantané du 7 avril 2026) ; les autres
documents sont à l'état de *Working Draft* avancé. Le référentiel du projet est donc **épinglé** sur un état précis des
sources officielles (dépôts `w3c/*` sur GitHub), afin que la conformité soit vérifiable et reproductible.

| Domaine | Spécification | Source épinglée (commit, date) |
|---|---|---|
| Modèle | RDF 1.2 Concepts and Abstract Data Model | `w3c/rdf-concepts@cc221c7` (2026-09-12) |
| Sémantique | RDF 1.2 Semantics (information ; pas de raisonnement) | `w3c/rdf-semantics@462a149` |
| Syntaxes | RDF 1.2 N-Triples / N-Quads / Turtle / TriG | `w3c/rdf-n-triples@4c662aa`, `rdf-n-quads@0d17f99`, `rdf-turtle@050e039`, `rdf-trig@046001b` (2026-11-05) |
| Syntaxe | RDF 1.2 XML Syntax | `w3c/rdf-xml@7b8bf2d` |
| Requête | SPARQL 1.2 Query Language | `w3c/sparql-query@11d7e9d` (2026-11-01) |
| Mise à jour | SPARQL 1.2 Update | `w3c/sparql-update@ffae21f` |
| Résultats | SPARQL 1.2 Query Results JSON / XML / CSV-TSV | `w3c/sparql-results-json@d2d8798`, `-xml@a963b8a`, `-csv-tsv@c86791f` |
| Protocoles | SPARQL 1.2 Protocol, Graph Store Protocol, Service Description | `w3c/sparql-protocol@3afabce`, `sparql-graph-store-protocol@e66c9f0`, `sparql-service-description@001f48d` |
| Fédération | SPARQL 1.2 Federated Query | `w3c/sparql-federated-query@c877e57` |
| **Tests** | Suites de tests officielles RDF et SPARQL | `w3c/rdf-tests@202a74e` (2026-11-04) |

Règle de gestion : toute divergence entre ce document et les spécifications se résout en faveur des spécifications ;
toute évolution du référentiel passe par la mise à jour de ce tableau.

## 1.3 Exigences fonctionnelles

Niveaux de priorité : **P1** indispensable (cœur RDF 1.2 / SPARQL 1.2), **P2** important, **P3** souhaitable.

### 1.3.1 Modèle de données RDF 1.2 (EF-RDF)

| Id | Exigence | Prio |
|---|---|---|
| EF-RDF-01 | Représenter les quatre sortes de termes : IRI, nœud anonyme, littéral, terme-triplet. | P1 |
| EF-RDF-02 | Un triplet a pour sujet une IRI ou un nœud anonyme, pour prédicat une IRI, pour objet un terme quelconque. Les termes-triplets ne sont admis qu'en **position objet** et peuvent être imbriqués ; aucun cycle n'est possible par construction. | P1 |
| EF-RDF-03 | Un littéral comporte une forme lexicale, une IRI de type de données et, selon le type, une étiquette de langue (`rdf:langString`) puis une direction de base `ltr`/`rtl` (`rdf:dirLangString`). Un littéral « simple » est de type `xsd:string`. | P1 |
| EF-RDF-04 | Égalité des termes conforme à RDF 1.2 : formes lexicales comparées exactement ; **étiquettes de langue comparées sans tenir compte de la casse** (`"chat"@fr` et `"chat"@FR` sont le même terme) ; la direction fait partie de l'identité. Les étiquettes sont normalisées en minuscules. | P1 |
| EF-RDF-05 | Les littéraux mal typés (`"a"^^xsd:integer`) et de type inconnu sont acceptés et conservés tels quels. | P1 |
| EF-RDF-06 | Les IRI stockées sont absolues (résolues) ; les références relatives sont résolues par les analyseurs par rapport à l'IRI de base. | P1 |
| EF-RDF-07 | Jeu de données : un graphe par défaut et des graphes nommés par IRI ou nœud anonyme. | P1 |
| EF-RDF-08 | Portée des nœuds anonymes : les identifiants lus dans un document sont locaux à ce document ; deux chargements distincts ne fusionnent jamais leurs nœuds anonymes. | P1 |
| EF-RDF-09 | Le RDF « symétrique » ou « généralisé » (termes-triplets en sujet, littéraux en sujet…) n'est pas stocké. Les motifs SPARQL correspondants sont acceptés et ne produisent aucune correspondance, comme l'exige la spécification. | P1 |
| EF-RDF-10 | Étiquettes de version reconnues : `"1.1"`, `"1.2-basic"`, `"1.2"`. Une étiquette inconnue produit un avertissement, pas un rejet. | P2 |

### 1.3.2 Lecture et écriture des syntaxes RDF (EF-IO)

| Id | Exigence | Prio |
|---|---|---|
| EF-IO-01 | Lire **N-Triples 1.2** : termes-triplets `<<( s p o )>>`, étiquettes `@lang--dir`, directive `VERSION`. | P1 |
| EF-IO-02 | Lire **N-Quads 1.2** (mêmes extensions, quatrième position = nom de graphe). | P1 |
| EF-IO-03 | Lire **Turtle 1.2** : préfixes, base, collections, listes de propriétés, littéraux numériques et booléens abrégés, chaînes longues, **triplets réifiés** `<< s p o >>` et `<< s p o ~ r >>`, **annotations** `{| … |}` et `~ r`, termes-triplets, directives `VERSION` / `@version`. | P1 |
| EF-IO-04 | Lire **TriG 1.2** (Turtle + blocs de graphes, mot-clé `GRAPH` optionnel). | P1 |
| EF-IO-05 | Lire **RDF/XML 1.2** (`rdf:parseType="Triple"`, `rdf:annotation`, `its:dir`, `rdf:version`). | P2 |
| EF-IO-06 | Écrire N-Triples et N-Quads sous forme canonique (une déclaration par ligne, échappements minimaux). | P1 |
| EF-IO-07 | Écrire Turtle et TriG lisibles : préfixes, regroupement par sujet et prédicat, abréviations numériques. | P2 |
| EF-IO-08 | Les erreurs de syntaxe indiquent la ligne et la colonne et un message explicite ; un document invalide est rejeté **en totalité** (aucun chargement partiel). | P1 |
| EF-IO-09 | Lecture en flux : la mémoire consommée par l'analyse ne dépend pas de la taille du document. | P1 |
| EF-IO-10 | Détection du format par extension (`.nt`, `.nq`, `.ttl`, `.trig`, `.rdf`) et par type de média (`application/n-triples`, `application/n-quads`, `text/turtle`, `application/trig`, `application/rdf+xml`). | P1 |
| EF-IO-11 | En écriture, la version n'est annoncée que si le contenu utilise des fonctionnalités propres à RDF 1.2 (principe de robustesse de la spécification). | P2 |

Hors périmètre : JSON-LD, RDFa (non révisés pour RDF 1.2 par le groupe de travail ; voir § 1.5).

### 1.3.3 Stockage et transactions (EF-STO)

| Id | Exigence | Prio |
|---|---|---|
| EF-STO-01 | Ajouter et supprimer des quads ; tester la présence ; énumérer par motif (chaque position constante ou libre). L'ajout d'un quad déjà présent et la suppression d'un quad absent sont sans effet (sémantique ensembliste). | P1 |
| EF-STO-02 | Gérer les graphes nommés : lister, créer, vider, supprimer. Un graphe nommé créé explicitement existe même vide. | P1 |
| EF-STO-03 | **Atomicité** : une transaction (une requête de mise à jour SPARQL complète, un chargement de fichier) est appliquée entièrement ou pas du tout. | P1 |
| EF-STO-04 | **Isolation par instantané** : toute lecture observe un état cohérent, celui du dernier *commit* au moment où elle débute. Les lectures ne bloquent pas les écritures et réciproquement. | P1 |
| EF-STO-05 | **Durabilité** (mode persistant) : une transaction validée survit à un arrêt brutal du processus. | P1 |
| EF-STO-06 | Reprise après incident automatique à l'ouverture ; un journal tronqué ou corrompu en fin de fichier est ignoré à partir du dernier enregistrement valide. | P1 |
| EF-STO-07 | Chargement massif optimisé (fichiers de plusieurs millions de triplets). | P1 |
| EF-STO-08 | Export complet ou par graphe dans les formats d'écriture pris en charge. | P1 |
| EF-STO-09 | Mode purement en mémoire (sans répertoire de données). | P1 |
| EF-STO-10 | Statistiques : nombre de quads, de graphes, de termes, occupation mémoire estimée. | P2 |
| EF-STO-11 | Point de contrôle (*checkpoint*) et compactage déclenchables explicitement. | P2 |
| EF-STO-12 | **Erreurs d'écriture** (mode persistant) : sur un disque plein ou une erreur d'écriture, la transaction ou le point de contrôle en cours échoue, et lui seul ; le magasin reste dans l'état de la dernière transaction acquittée, continue de servir les lectures, et accepte les écritures suivantes sans réouverture, hors les cas où il exige d'être rouvert (document 4, § 4.4.6). *Ajoutée avec les essais d'erreurs d'écriture du mode mémoire ; le mode disque a la sienne, EF-DSK-DUR-05 ([`disque/01-…`](disque/01-specifications-fonctionnelles.md)).* | P1 |

### 1.3.4 SPARQL 1.2 — requêtes (EF-SQ)

| Id | Exigence | Prio |
|---|---|---|
| EF-SQ-01 | Les quatre formes : `SELECT` (dont `DISTINCT`, `REDUCED`, expressions projetées, `*`), `CONSTRUCT` (dont forme abrégée `CONSTRUCT WHERE`), `ASK`, `DESCRIBE`. | P1 |
| EF-SQ-02 | Motifs de graphe : motifs de base, groupes, `OPTIONAL`, `UNION`, `MINUS`, `GRAPH`, `FILTER`, `BIND`, `VALUES`, sous-requêtes. | P1 |
| EF-SQ-03 | Chemins de propriétés : séquence `/`, alternative `\|`, inverse `^`, `?`, `*`, `+`, ensembles de propriétés niés `!(…)`, avec la sémantique de comptage de la spécification. | P1 |
| EF-SQ-04 | Agrégats : `COUNT`, `SUM`, `MIN`, `MAX`, `AVG`, `SAMPLE`, `GROUP_CONCAT`, avec `DISTINCT`, `GROUP BY`, `HAVING`, et les restrictions de projection. | P1 |
| EF-SQ-05 | Modificateurs : `ORDER BY` (dont l'ordre entre sortes de termes : non lié < nœuds anonymes < IRI < littéraux < **termes-triplets**), `LIMIT`, `OFFSET`. | P1 |
| EF-SQ-06 | Jeu de données de la requête : `FROM`, `FROM NAMED`, et paramètres de protocole équivalents. | P1 |
| EF-SQ-07 | **Termes-triplets** : motifs `<<( s p o )>>` imbriqués, y compris avec variables ; en position sujet, le motif est accepté et ne correspond à rien. | P1 |
| EF-SQ-08 | **Triplets réifiés** `<< s p o >>`, `<< s p o ~ ?r >>` et **syntaxe d'annotation** `{| … |}`, `~ r`, développés selon les règles de la spécification (un nœud anonyme neuf par réificateur implicite). | P1 |
| EF-SQ-09 | Fonctions sur termes-triplets : `TRIPLE`, `SUBJECT`, `PREDICATE`, `OBJECT`, `isTRIPLE`, et forme expression `<<( … )>>`. | P1 |
| EF-SQ-10 | Fonctions de langue et direction : `LANG`, `LANGDIR`, `hasLANG`, `hasLANGDIR`, `STRLANG`, `STRLANGDIR`, `LANGMATCHES`. | P1 |
| EF-SQ-11 | Toutes les fonctions et formes de SPARQL 1.1 : formes fonctionnelles (`BOUND`, `IF`, `COALESCE`, `IN`, `NOT IN`, `EXISTS`, `NOT EXISTS`, `\|\|`, `&&`, `!`), termes (`isIRI`, `isBLANK`, `isLITERAL`, `isNUMERIC`, `STR`, `DATATYPE`, `IRI`, `BNODE`, `STRDT`, `UUID`, `STRUUID`, `sameTerm`), chaînes (`STRLEN`, `SUBSTR`, `UCASE`, `LCASE`, `STRSTARTS`, `STRENDS`, `CONTAINS`, `STRBEFORE`, `STRAFTER`, `CONCAT`, `ENCODE_FOR_URI`, `REGEX`, `REPLACE`), numériques (`ABS`, `ROUND`, `CEIL`, `FLOOR`, `RAND`), dates (`NOW`, `YEAR`, `MONTH`, `DAY`, `HOURS`, `MINUTES`, `SECONDS`, `TIMEZONE`, `TZ`), hachage (`MD5`, `SHA1`, `SHA256`, `SHA384`, `SHA512`). | P1 |
| EF-SQ-12 | Opérateurs : arithmétique et comparaisons avec promotion numérique XPath (`integer` → `decimal` → `float` → `double`), comparaison de chaînes, booléens, dates ; égalité `=` selon **`sameValue`** (SPARQL 1.2), appliquée composante par composante aux termes-triplets. | P1 |
| EF-SQ-13 | Conversions de type : `xsd:string`, `xsd:boolean`, `xsd:integer`, `xsd:decimal`, `xsd:float`, `xsd:double`, `xsd:dateTime`. | P1 |
| EF-SQ-14 | Sémantique des erreurs d'expression : une erreur dans un `FILTER` élimine la solution ; dans un `BIND` ou une projection, la variable reste non liée ; logique à trois valeurs pour `\|\|` et `&&`. | P1 |
| EF-SQ-15 | `EXISTS` / `NOT EXISTS` selon la **définition formelle de SPARQL 1.2** (évaluation corrélée : la solution courante est injectée au début de chaque groupe du motif). | P1 |
| EF-SQ-16 | Directive `VERSION` ; nouvelles règles lexicales 1.2 (échappements traités pendant l'analyse, substituts Unicode interdits, variables dupliquées interdites dans `VALUES`, `!!` autorisé). | P1 |
| EF-SQ-17 | `SERVICE` (requêtes fédérées), dont `SILENT`. Limité aux points d'accès `http://` (voir contraintes). | P3 |
| EF-SQ-18 | Fonctions d'extension : un appel à une IRI de fonction inconnue est une erreur d'évaluation, pas de syntaxe. | P1 |
| EF-SQ-19 | Option « graphe par défaut = union de tous les graphes ». | P3 |
| EF-SQ-20 | Garde-fous : délai maximal d'évaluation, plafond de mémoire de travail, annulation coopérative. | P2 |
| EF-SQ-21 | `EXPLAIN` : restitution du plan retenu (algèbre optimisée, ordre des jointures, cardinalités estimées). | P2 |

### 1.3.5 SPARQL 1.2 — mises à jour (EF-SU)

| Id | Exigence | Prio |
|---|---|---|
| EF-SU-01 | `INSERT DATA`, `DELETE DATA` (y compris quads, termes-triplets, syntaxe d'annotation). | P1 |
| EF-SU-02 | `DELETE … INSERT … WHERE` avec `WITH`, `USING`, `USING NAMED` ; `DELETE WHERE`. | P1 |
| EF-SU-03 | Gestion de graphes : `CLEAR`, `DROP`, `CREATE`, `COPY`, `MOVE`, `ADD`, avec `SILENT`, `DEFAULT`, `NAMED`, `ALL`. | P1 |
| EF-SU-04 | `LOAD [SILENT] <iri> [INTO GRAPH <g>]` depuis `file://` et `http://` ; un document contenant un jeu de données (TriG, N-Quads) est traité selon la révision 1.2 de `LOAD`. | P2 |
| EF-SU-05 | Une requête de mise à jour comportant plusieurs opérations séparées par `;` est exécutée dans l'ordre et de façon atomique ; chaque opération voit l'effet des précédentes. | P1 |
| EF-SU-06 | Les nœuds anonymes des gabarits `INSERT` sont neufs pour chaque solution ; ils sont interdits dans `DELETE`. | P1 |

### 1.3.6 Formats de résultats (EF-RES)

| Id | Exigence | Prio |
|---|---|---|
| EF-RES-01 | Écrire les résultats `SELECT`/`ASK` en **JSON**, **XML**, **CSV**, **TSV** selon les versions 1.2 : termes-triplets (`"type": "triple"`, `<triple>`, `<<( … )>>`) et direction de base (`"its:dir"`, attribut `its:dir`, `@lang--dir`). | P1 |
| EF-RES-02 | Lire les résultats JSON et XML (nécessaire à la fédération et aux tests de conformité). | P2 |
| EF-RES-03 | Écrire les résultats `CONSTRUCT`/`DESCRIBE` dans tout format RDF d'écriture pris en charge. | P1 |
| EF-RES-04 | Écriture en flux : la première ligne de résultat est émise sans attendre la dernière. | P2 |

### 1.3.7 Accès HTTP (EF-HTTP)

| Id | Exigence | Prio |
|---|---|---|
| EF-HTTP-01 | **SPARQL Protocol** — requête : `GET ?query=`, `POST` formulaire, `POST` direct (`application/sparql-query`) ; paramètres `default-graph-uri`, `named-graph-uri`. | P1 |
| EF-HTTP-02 | **SPARQL Protocol** — mise à jour : `POST` formulaire (`update=`), `POST` direct (`application/sparql-update`) ; `using-graph-uri`, `using-named-graph-uri`. | P1 |
| EF-HTTP-03 | Négociation de contenu (`Accept`) pour les formats de résultats et de graphes ; codes d'état conformes (400 requête mal formée, 406, 413 requête trop volumineuse, 415, 500, 503 dépassement du délai ou du plafond de mémoire). | P1 |
| EF-HTTP-04 | **Graph Store Protocol** : `GET`, `PUT`, `POST`, `DELETE`, `HEAD` sur `?default` et `?graph=<iri>`. | P2 |
| EF-HTTP-05 | Description de service (SPARQL Service Description) à la racine du point d'accès. | P3 |
| EF-HTTP-06 | Mode lecture seule ; limites configurables (taille de corps, délai, nombre de connexions). | P2 |
| EF-HTTP-07 | Traitement concurrent des requêtes ; connexions persistantes (HTTP/1.1 *keep-alive*). | P1 |

### 1.3.8 Ligne de commande (EF-CLI)

| Commande | Rôle | Prio |
|---|---|---|
| `rusted load --location DIR FICHIER… [--graph IRI] [--format F]` | Charger des fichiers RDF | P1 |
| `rusted query --location DIR [--file F \| REQUÊTE] [--results-format F]` | Exécuter une requête | P1 |
| `rusted update --location DIR [--file F \| REQUÊTE]` | Exécuter une mise à jour | P1 |
| `rusted dump --location DIR [--graph IRI] --format F` | Exporter | P1 |
| `rusted serve --location DIR --bind HÔTE:PORT [--read-only]` | Serveur HTTP | P1 |
| `rusted convert --from F --to F` | Convertir un fichier RDF sans store | P2 |
| `rusted stats`, `rusted checkpoint` | Administration | P2 |
| `rusted bench [--triples N]` | Banc de mesure (document 3, § 3.3) | P2 |
| `rusted help [COMMANDE]` | Aide détaillée de chaque commande | P1 |

Sans `--location`, le store est en mémoire (utile avec `query --data FICHIER`). `query`, `update` et `serve`
acceptent `--timeout` et `--memory-limit` (garde-fous EF-SQ-20) ; `serve` les fixe par défaut à 60 s et 512 Mio.

### 1.3.9 API Rust (EF-API)

L'API publique expose : l'ouverture d'un store (mémoire ou répertoire), le chargement et l'export de documents,
l'insertion et la suppression de quads, l'énumération par motif, l'exécution de requêtes (résultats itérables :
solutions, booléen ou triplets) et de mises à jour, la prise d'instantané explicite. Les types de termes sont ceux du
modèle RDF 1.2 ; toutes les opérations faillibles retournent un `Result` typé (aucune panique sur entrée invalide).

## 1.4 Exigences de qualité de service (rappel ; détaillées au document 3)

- **Performance** : chargement massif de l'ordre de plusieurs centaines de milliers de triplets par seconde sur un cœur ;
  requêtes ponctuelles (accès par clé, petites étoiles) en moins d'une milliseconde hors sérialisation.
- **Robustesse** : aucune entrée (document, requête, corps HTTP) ne doit provoquer de panique ni de corruption.
- **Conformité mesurée** : taux de réussite publiés sur les suites de tests W3C (voir § 1.6).

## 1.5 Hors périmètre de la version 1

| Sujet | Justification |
|---|---|
| Régimes d'inférence (RDFS, OWL, SPARQL Entailment) | Extension orthogonale ; le store applique l'appariement de graphe simple. *Levé depuis pour RDF, RDFS, ρdf et les types de données (régime D), par un chantier spécifié à part : [`inference/`](inference/01-specifications-fonctionnelles.md). OWL et RIF restent hors périmètre.* |
| JSON-LD, RDFa | Pas de version alignée sur RDF 1.2 dans le lot de documents du groupe de travail. |
| Canonicalisation RDF (RDFC-1.0) | Non requise par RDF 1.2 / SPARQL 1.2. |
| Recherche plein texte, GeoSPARQL | Extensions hors standard visé. |
| Données plus grandes que la mémoire vive | La v1 est un store **en mémoire avec durabilité sur disque** (voir document 3). *Levé depuis par un second mode de stockage, le mode disque, spécifié à part : [`disque/01-specifications-fonctionnelles.md`](disque/01-specifications-fonctionnelles.md).* |
| TLS natif (HTTPS serveur et `SERVICE` vers `https://`) | Contrainte « zéro dépendance » ; un frontal TLS (proxy inverse) est recommandé. |
| Authentification, contrôle d'accès | Délégués au frontal ; seul un mode lecture seule est fourni. |

## 1.6 Critères d'acceptation

1. **Conformité** — exécution automatisée des suites `w3c/rdf-tests` épinglées :
   - syntaxe et évaluation N-Triples, N-Quads, Turtle, TriG en versions 1.1 et 1.2 : objectif 100 % ;
   - SPARQL 1.0 / 1.1 / 1.2, syntaxe positive et négative, requêtes et mises à jour : objectif ≥ 98 %, tout écart
     documenté et justifié ;
   - formats de résultats JSON, CSV/TSV.
2. **Non-régression** — tests unitaires et d'intégration exécutés par `cargo test` ; tests de reprise après incident.
3. **Performance** — banc de mesure reproductible fourni (génération de données synthétiques, chargement, requêtes
   types) et résultats publiés avec la configuration matérielle.
4. **Documentation** — guide d'utilisation (README), rapport de conformité, présente série de documents à jour.

## 1.7 État de réalisation

État au terme des lots L0 à L13 (document 5, § 5.5). Les exigences non citées ci-dessous sont réalisées et
couvertes par des tests ; les résultats de conformité et de performance sont publiés dans
[`conformite.md`](conformite.md) et [`performances.md`](performances.md).

| Exigence | État | Précision |
|---|---|---|
| EF-RDF-10 Étiquettes de version | Partiel | Les directives `VERSION` sont lues et acceptées ; il n'existe pas de canal d'avertissement pour une étiquette inconnue. |
| EF-IO-07 Turtle et TriG lisibles | Réalisé | Les préfixes écrits sont `rdf:`, `rdfs:` et `xsd:` ; les préfixes d'un document lu ne sont pas conservés. |
| EF-IO-09 Lecture en flux | Partiel | N-Triples et N-Quads sont lus ligne à ligne, à mémoire constante. Turtle, TriG et RDF/XML sont lus en entier avant analyse. |
| EF-IO-11 Annonce de version en écriture | Non réalisé | Aucune directive de version n'est écrite (elle est facultative). |
| — Écriture RDF/XML | Non prévu | RDF/XML est un format de lecture : il n'est proposé ni par le serveur (406), ni par la ligne de commande, ni par l'API (`RdfFormat::supports_writing`). |
| EF-STO-11 Compactage | Réalisé | `Store::optimize` ; la commande `rusted optimize`, ajoutée avec le mode disque, n'agit que sur un magasin de ce mode. Sans appel explicite, les suppressions en attente sont fusionnées dès qu'elles dépassent le quart des quads du magasin. |
| EF-STO-12 Erreurs d'écriture | Réalisé | Exigence ajoutée après ces lots, avec les essais d'erreurs d'écriture du mode mémoire. Deux limites (document 4, § 4.4.6) : une transaction refusée dont l'enregistrement est resté entier dans un journal qui n'a pas pu être rétabli reparaît à la réouverture que le magasin exige alors ; les termes d'une transaction refusée partent avec l'écriture suivante, qui échoue aussi tant que la place manque pour eux. |
| EF-SQ-17 `SERVICE` | Réalisé | Vers `http://` seulement, sur autorisation explicite (`allow_network`). |
| EF-SQ-19 Graphe par défaut « union » | Non réalisé | |
| EF-SQ-20 Garde-fous | Réalisé | Délai d'évaluation ; plafond de mémoire de travail par requête et par mise à jour, de l'analyse à l'évaluation, `SERVICE` et `LOAD` compris (document 4, § 4.5.9) ; bornes de taille des requêtes (document 3, § 3.4). L'annulation se fait par l'échéance ; il n'y a pas d'annulation à la demande. Le plafond est une estimation, étalonnée sur la mémoire réellement allouée ; il ne couvre ni les chargements hors SPARQL, ni les opérations de gestion de graphes (`COPY`, `MOVE`, `ADD`, `CLEAR GRAPH`, `DROP GRAPH`), ni les fusions de niveaux de l'index qu'une écriture peut déclencher. |
| EF-SQ-21 `EXPLAIN` | Non réalisé | |
| EF-SU-04 `LOAD` | Réalisé | `file://` et `http://`, sur autorisation explicite. Avec `INTO GRAPH`, tout le document va dans le graphe indiqué ; sans, les quads d'un document TriG ou N-Quads gardent leur graphe. Ce comportement n'a pas été confronté à la rédaction en cours de `LOAD` dans SPARQL 1.2 Update. |
| EF-RES-02 Lecture de résultats | Réalisé | JSON, XML, et TSV pour le harnais. |
| EF-HTTP-01 à 07 | Réalisé | Vérifié par les 50 tests de protocole du W3C et 38 tests propres. En extension : identification directe des graphes, création de graphe par `POST /store`, jeu de données entier par `GET`/`POST /store`, refus des écritures d'autres origines Web. |
| EF-CLI | Réalisé | Commandes du § 1.3.8. |
| EF-API Instantané explicite | Partiel | Chaque appel de l'API publique travaille sur son propre instantané ; l'instantané explicite n'est exposé que par l'API de bas niveau (`Store::storage`). |
| § 1.5 TLS | Hors périmètre, confirmé | Ni HTTPS serveur, ni `SERVICE`/`LOAD` vers `https://`. |
| § 1.6 Critères d'acceptation | Atteints | Conformité : 2683 tests W3C réussis sur 2683 exécutés, 147 ignorés (inférence) au terme de ces lots ; 2800 réussis et 30 ignorés (régimes OWL et RIF) depuis l'ajout de l'inférence. Non-régression : 240 tests au terme de ces lots, 334 depuis l'ajout du mode disque, 439 depuis celui de l'inférence. Performance : banc et résultats publiés (sept objectifs sur huit atteints). Documentation : README, rapport de conformité, présents documents. |
