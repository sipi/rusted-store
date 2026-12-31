# Rapport de conformité

> Résultats de l'exécution des suites de tests du W3C par le harnais `rusted-testsuite`. Ce rapport se
> régénère : `scripts/fetch-w3c-tests.sh`, puis `cargo run -p rusted-testsuite -- all`.

## 1. Synthèse

| | Tests | Réussis | Échecs | Ignorés |
|---|---:|---:|---:|---:|
| RDF 1.1 — N-Triples, N-Quads, Turtle, TriG, RDF/XML, sémantique | 1041 | 1041 | 0 | 0 |
| RDF 1.2 — N-Triples, N-Quads, Turtle, TriG, RDF/XML, sémantique | 380 | 380 | 0 | 0 |
| SPARQL 1.0 — syntaxe, évaluation | 487 | 487 | 0 | 0 |
| SPARQL 1.1 — syntaxe, évaluation, mises à jour, formats de résultats, fédération, régimes d'inférence, protocoles HTTP | 651 | 621 | 0 | 30 |
| SPARQL 1.2 — syntaxe, évaluation, termes-triplets, direction de base | 271 | 271 | 0 | 0 |
| **Total** | **2830** | **2800** | **0** | **30** |

Tous les tests exécutés réussissent. Les 30 tests ignorés sont des tests des régimes d'inférence de
SPARQL 1.1 (`sparql11/entailment`) qui ne valent que sous un régime **OWL** (26) ou **RIF** (4), hors du
périmètre du projet.

Les tests d'**inférence** sont exécutés depuis l'ajout de l'inférence
([`inference/`](inference/01-specifications-fonctionnelles.md)) :

- 77 tests de sémantique RDF (`rdf11/rdf-mt` : 48 ; `rdf12/rdf-semantics` : 29) — conséquence logique
  simple, RDF et RDFS entre deux graphes, types de données reconnus à la demande du test, détection des
  graphes incohérents ;
- 40 tests des régimes d'inférence de SPARQL 1.1 (`sparql11/entailment`) valables sous RDF, RDFS ou D. Un
  test qui admet plusieurs régimes est évalué sous RDFS s'il est du nombre, sinon sous RDF, sinon sous D.

Référentiel : dépôt `w3c/rdf-tests`, révision `202a74e`, épinglée par `scripts/fetch-w3c-tests.sh`.
Le détail par suite figure au § 6.

**Les deux modes de stockage rendent le même décompte.** Le tableau ci-dessus est celui du mode mémoire, où le
magasin de chaque test est en mémoire vive. Avec `cargo run -p rusted-testsuite -- --storage disk all`, chaque
magasin d'un test est créé en mode disque dans un dossier temporaire, puis fermé et rouvert avant d'être
interrogé ou comparé : 2800 réussis, 0 échec, 30 ignorés. Ces magasins sont ouverts sous des réglages réduits,
pour que les quelques triplets d'un test passent par les fichiers d'index et non par les seuls niveaux en
mémoire. Les suites de syntaxe RDF n'emploient pas de magasin : ce sont, parmi les 1 379 tests SPARQL exécutés,
les tests d'évaluation, de mise à jour et de protocole qui éprouvent le stockage. `cargo test` rejoue les
suites SPARQL dans les deux modes quand elles sont présentes et vérifie que les décomptes sont égaux.

## 2. Ce que vérifie chaque type de test

| Type de test | Vérification |
|---|---|
| Syntaxe RDF positive / négative | Le document est accepté / rejeté par l'analyseur. |
| Évaluation RDF (`…Eval`) | Le graphe ou le jeu de données lu est **isomorphe** à celui du fichier N-Triples ou N-Quads attendu (les nœuds anonymes sont appariés). |
| Inférence RDF positive / négative (`PositiveEntailmentTest`, `NegativeEntailmentTest`) | Sous le régime et avec les types de données reconnus que nomme le test, les prémisses entraînent / n'entraînent pas le graphe conclu ; ou, quand le résultat est `false`, sont / ne sont pas incohérentes. Un test positif n'est pas tenu pour réussi parce que les prémisses seraient jugées incohérentes. |
| Syntaxe SPARQL positive / négative (requêtes, mises à jour) | Le texte est accepté / rejeté. |
| `QueryEvaluationTest` | La requête est évaluée sur un magasin neuf chargé des données du test. `SELECT` : même multiensemble de solutions à une bijection des nœuds anonymes près, dans le même ordre si la requête comporte `ORDER BY`. `ASK` : même booléen. `CONSTRUCT`, `DESCRIBE` : graphe isomorphe. Les résultats attendus sont lus aux formats XML, JSON, TSV, Turtle, RDF/XML. |
| `UpdateEvaluationTest` | Après la mise à jour, graphe par défaut et graphes nommés isomorphes à ceux attendus ; la liste des graphes nommés est comparée quand le manifeste la donne. |
| `CSVResultFormatTest` | La sortie CSV produite est comparée au fichier attendu. |
| Fédération (`SERVICE`) | Chaque point d'accès du test est un magasin distinct, interrogé à travers l'interface de service. |
| `ProtocolTest` (34), `GraphStoreProtocolTest` (13) | Les requêtes HTTP décrites par le manifeste sont envoyées, par TCP, à un **serveur `rusted-server` réel** démarré pour chaque test avec un magasin neuf ; le harnais vérifie l'état de la réponse, la nature du résultat, la valeur des `ASK`, les en-têtes attendus et le graphe du corps (à isomorphisme près). |
| `ServiceDescriptionTest` (3) | Voir § 4, point 6. |

## 3. Statut d'approbation des tests

Le harnais exécute tous les tests listés par les manifestes (`mf:entries`), quel que soit leur statut.

| Statut dans les manifestes | Réussis | Échecs | Ignorés |
|---|---:|---:|---:|
| `Approved` | 1823 | 0 | 109 |
| `Proposed` | 357 | 0 | 0 |
| sans statut | 503 | 0 | 0 |
| `NotClassified` (sémantique RDF) | 0 | 0 | 38 |

Quelques tests figurent dans les dossiers sans être listés par leur manifeste (mis en commentaire par
le groupe de travail : `rdfms-xml-literal-namespaces-test001/002`, `dawg-optional-filter-005-simplified`,
`head_non_existing_direct`) : ils ne sont pas exécutés.

## 4. Tolérances du harnais

Pour qu'un taux de 100 % ne soit pas lu au-delà de ce qu'il établit, voici ce que le harnais admet.

1. **Forme lexicale des nombres calculés.** Les nombres produits par un calcul (somme, moyenne,
   conversion) sont comparés **par valeur**. Les fichiers attendus ne s'accordent pas entre eux sur la
   forme lexicale (`"2100"^^xsd:double` ici, `"2.5E0"` là) et la spécification ne l'impose pas. En
   mode strict (`RUSTED_TEST_STRICT=1`, comparaison terme à terme), 15 tests diffèrent sur ce seul
   point : `expr-ops` (`add-`, `subtract-`, `multiply-`, `divide-numbers-cast`, `unminus-2`),
   `aggregates` (`agg-avg-02`, `agg-err-02`, `agg-avg-distinct`, `agg-sum-distinct`), `cast`
   (`cast-float`, `cast-double`, `cast-decimal`), `tsv03`, `plus-1-corrected`, `coalesce01`.
2. **Nœuds anonymes.** Graphes et solutions sont comparés à une bijection près des nœuds anonymes.
3. **IRI de base.** Les fichiers de test sont lus avec pour base
   `https://w3c.github.io/rdf-tests/<chemin relatif>`, comme le prescrivent les manifestes.
4. **Graphes vides après mise à jour.** Quand l'état attendu est donné par un fichier TriG ou N-Quads,
   qui ne peut pas représenter un graphe vide, la liste des graphes nommés n'est pas comparée.
5. **Protocoles.** Les chemins des manifestes sont transposés à ceux du serveur (`/gsp` → `/store` ;
   `/sparql/` tel quel) et l'en-tête `Host` vaut `www.example`, comme l'autorisent les manifestes.
6. **Description de service.** Les trois tests ne sont décrits que par leur intitulé. Le harnais
   vérifie : qu'un `GET` sans paramètre sur le point d'accès rend du RDF (`returns-rdf`) ; qu'il
   contient `?service sd:endpoint <point d'accès>` (`has-endpoint-triple`) ; qu'il n'emploie de
   l'espace de noms `sd:` que des termes du vocabulaire et respecte les domaines et codomaines des
   propriétés employées (`conforms-to-schema`). Cette dernière vérification est définie par le projet,
   non par le W3C.
7. **Délai et paniques.** Chaque évaluation est bornée à 20 s ; une panique du moteur compte pour un
   échec du test.

## 5. Sensibilité du harnais

Un harnais qui ne saurait pas échouer ne prouverait rien. Deux vérifications ont été faites, en
altérant volontairement le système testé puis en rétablissant le code.

**Évaluation SPARQL** — résultats du moteur altérés avant comparaison (sur les 1289 tests d'évaluation
et de syntaxe alors exécutés) :

| Altération | Tests en échec |
|---|---:|
| aucune | 0 |
| une solution retirée | 580 |
| une solution dupliquée | 578 |
| un terme remplacé | 575 |
| ordre des solutions inversé | 42 (l'ordre n'est comparé que pour les requêtes à `ORDER BY`) |

**Protocoles HTTP** — serveur altéré (50 tests) :

| Altération du serveur | Tests en échec |
|---|---:|
| jeu de données du protocole ignoré | 9 |
| création de graphe annoncée par 204 au lieu de 201 | 4 |
| `GET` rendant toujours le graphe par défaut | 7 |
| type de contenu des requêtes non vérifié | 1 |
| plusieurs opérations admises dans une requête HTTP | 2 |
| IRI de base absente des mises à jour | 1 |
| description de service sans le point d'accès | 2 |
| `POST` remplaçant le graphe au lieu de le compléter | 2 |

## 6. Détail par suite

| Suite | Réussis | Échecs | Ignorés | Taux |
|---|---:|---:|---:|---:|
| `rdf/rdf11/rdf-mt` | 48 | 0 | 0 | 100.0 % |
| `rdf/rdf11/rdf-n-quads` | 87 | 0 | 0 | 100.0 % |
| `rdf/rdf11/rdf-n-triples` | 70 | 0 | 0 | 100.0 % |
| `rdf/rdf11/rdf-trig` | 357 | 0 | 0 | 100.0 % |
| `rdf/rdf11/rdf-turtle` | 313 | 0 | 0 | 100.0 % |
| `rdf/rdf11/rdf-xml` | 166 | 0 | 0 | 100.0 % |
| `rdf/rdf12/rdf-n-quads` | 72 | 0 | 0 | 100.0 % |
| `rdf/rdf12/rdf-n-triples` | 75 | 0 | 0 | 100.0 % |
| `rdf/rdf12/rdf-semantics` | 29 | 0 | 0 | 100.0 % |
| `rdf/rdf12/rdf-trig` | 64 | 0 | 0 | 100.0 % |
| `rdf/rdf12/rdf-turtle` | 109 | 0 | 0 | 100.0 % |
| `rdf/rdf12/rdf-xml` | 31 | 0 | 0 | 100.0 % |
| `sparql/sparql10/algebra` | 14 | 0 | 0 | 100.0 % |
| `sparql/sparql10/ask` | 4 | 0 | 0 | 100.0 % |
| `sparql/sparql10/basic` | 28 | 0 | 0 | 100.0 % |
| `sparql/sparql10/bnode-coreference` | 1 | 0 | 0 | 100.0 % |
| `sparql/sparql10/boolean-effective-value` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql10/bound` | 1 | 0 | 0 | 100.0 % |
| `sparql/sparql10/cast` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql10/construct` | 5 | 0 | 0 | 100.0 % |
| `sparql/sparql10/dataset` | 12 | 0 | 0 | 100.0 % |
| `sparql/sparql10/distinct` | 11 | 0 | 0 | 100.0 % |
| `sparql/sparql10/expr-builtin` | 25 | 0 | 0 | 100.0 % |
| `sparql/sparql10/expr-equals` | 15 | 0 | 0 | 100.0 % |
| `sparql/sparql10/expr-ops` | 18 | 0 | 0 | 100.0 % |
| `sparql/sparql10/graph` | 21 | 0 | 0 | 100.0 % |
| `sparql/sparql10/i18n` | 5 | 0 | 0 | 100.0 % |
| `sparql/sparql10/open-world` | 18 | 0 | 0 | 100.0 % |
| `sparql/sparql10/optional` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql10/optional-filter` | 5 | 0 | 0 | 100.0 % |
| `sparql/sparql10/reduced` | 2 | 0 | 0 | 100.0 % |
| `sparql/sparql10/regex` | 21 | 0 | 0 | 100.0 % |
| `sparql/sparql10/solution-seq` | 13 | 0 | 0 | 100.0 % |
| `sparql/sparql10/sort` | 14 | 0 | 0 | 100.0 % |
| `sparql/sparql10/syntax-sparql1` | 81 | 0 | 0 | 100.0 % |
| `sparql/sparql10/syntax-sparql2` | 53 | 0 | 0 | 100.0 % |
| `sparql/sparql10/syntax-sparql3` | 51 | 0 | 0 | 100.0 % |
| `sparql/sparql10/syntax-sparql4` | 12 | 0 | 0 | 100.0 % |
| `sparql/sparql10/syntax-sparql5` | 2 | 0 | 0 | 100.0 % |
| `sparql/sparql10/triple-match` | 4 | 0 | 0 | 100.0 % |
| `sparql/sparql10/type-promotion` | 30 | 0 | 0 | 100.0 % |
| `sparql/sparql11/add` | 8 | 0 | 0 | 100.0 % |
| `sparql/sparql11/aggregates` | 47 | 0 | 0 | 100.0 % |
| `sparql/sparql11/basic-update` | 13 | 0 | 0 | 100.0 % |
| `sparql/sparql11/bind` | 10 | 0 | 0 | 100.0 % |
| `sparql/sparql11/bindings` | 30 | 0 | 0 | 100.0 % |
| `sparql/sparql11/cast` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/clear` | 4 | 0 | 0 | 100.0 % |
| `sparql/sparql11/construct` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql11/copy` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/csv-tsv-res` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql11/delete` | 19 | 0 | 0 | 100.0 % |
| `sparql/sparql11/delete-data` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/delete-insert` | 17 | 0 | 0 | 100.0 % |
| `sparql/sparql11/delete-where` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/drop` | 4 | 0 | 0 | 100.0 % |
| `sparql/sparql11/entailment` | 40 | 0 | 30 | 100.0 % |
| `sparql/sparql11/exists` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/functions` | 76 | 0 | 0 | 100.0 % |
| `sparql/sparql11/grouping` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/http-rdf-update` | 13 | 0 | 0 | 100.0 % |
| `sparql/sparql11/json-res` | 4 | 0 | 0 | 100.0 % |
| `sparql/sparql11/move` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql11/negation` | 12 | 0 | 0 | 100.0 % |
| `sparql/sparql11/project-expression` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql11/property-path` | 33 | 0 | 0 | 100.0 % |
| `sparql/sparql11/protocol` | 34 | 0 | 0 | 100.0 % |
| `sparql/sparql11/service` | 7 | 0 | 0 | 100.0 % |
| `sparql/sparql11/service-description` | 3 | 0 | 0 | 100.0 % |
| `sparql/sparql11/subquery` | 16 | 0 | 0 | 100.0 % |
| `sparql/sparql11/syntax-fed` | 3 | 0 | 0 | 100.0 % |
| `sparql/sparql11/syntax-query` | 97 | 0 | 0 | 100.0 % |
| `sparql/sparql11/syntax-update-1` | 54 | 0 | 0 | 100.0 % |
| `sparql/sparql11/syntax-update-2` | 1 | 0 | 0 | 100.0 % |
| `sparql/sparql11/update-silent` | 13 | 0 | 0 | 100.0 % |
| `sparql/sparql12/codepoint-escapes` | 14 | 0 | 0 | 100.0 % |
| `sparql/sparql12/eval-triple-terms` | 41 | 0 | 0 | 100.0 % |
| `sparql/sparql12/expression` | 5 | 0 | 0 | 100.0 % |
| `sparql/sparql12/grouping` | 2 | 0 | 0 | 100.0 % |
| `sparql/sparql12/lang-basedir` | 13 | 0 | 0 | 100.0 % |
| `sparql/sparql12/rdf11` | 3 | 0 | 0 | 100.0 % |
| `sparql/sparql12/syntax` | 6 | 0 | 0 | 100.0 % |
| `sparql/sparql12/syntax-triple-terms-negative` | 65 | 0 | 0 | 100.0 % |
| `sparql/sparql12/syntax-triple-terms-positive` | 113 | 0 | 0 | 100.0 % |
| `sparql/sparql12/version` | 9 | 0 | 0 | 100.0 % |
| **Total** | **2800** | **0** | **30** | **100.0 %** |
| Raison | Nombre |
|---|---:|
| régime d'inférence non pris en charge : OWL-Direct | 18 |
| régime d'inférence non pris en charge : OWL-Direct, OWL-RDF-Based | 8 |
| régime d'inférence non pris en charge : RIF | 4 |

## 7. Écarts connus, hors de la portée des tests

Ces points ne font échouer aucun test mais s'écartent des spécifications ou les restreignent.

| Sujet | État |
|---|---|
| Écriture RDF/XML | Non réalisée : RDF/XML est lu, jamais produit (le serveur répond 406, la ligne de commande refuse). |
| Expressions rationnelles | Moteur propre au projet, à temps linéaire. Les références arrière (`\1`) ne sont pas prises en charge ; `\w`, `\d` et `\p{…}` suivent des approximations des classes Unicode. |
| `DESCRIBE` | Description concise bornée : triplets dont la ressource est le sujet, étendus récursivement aux nœuds anonymes objets. Le choix est laissé à l'implémentation par la spécification. |
| Graphe par défaut du jeu de données | Le graphe par défaut du magasin ; l'union des graphes nommés n'est pas proposée en option. |
| `BNODE(chaîne)` | La correspondance entre chaînes et nœuds est remise à zéro une fois par solution parvenant à la projection. |
| `FROM` / `FROM NAMED` | Désignent des graphes du magasin ; rien n'est téléchargé. |
| Entiers | Un dépassement de capacité (au-delà de 64 bits signés) est une erreur d'expression ; les littéraux entiers plus grands sont traités comme des décimaux. |
| HTTPS | Ni le serveur ni le client (`SERVICE`, `LOAD`) ne chiffrent : `https://` est refusé avec un message explicite. |
| Bornes | Imbrication des constructions d'une requête : 128 ; hauteur de l'arbre d'une requête : 1024 ; motifs par requête : 100 000 ; imbrication des termes-triplets : 64 ; imbrication des structures Turtle/TriG : 128 ; groupes imbriqués d'une expression rationnelle : 64. Au-delà, l'entrée est refusée avec une erreur. |

## 8. Tests propres au projet

`cargo test --workspace` exécute 591 tests, dont les suites W3C ci-dessus (deux tests, un par mode de
stockage, sans objet si elles ne sont pas téléchargées) ; deux tests de plus, ignorés par défaut, sont des
campagnes de deux à trois minutes chacune (`cargo test -p rusted-storage --lib -- --ignored`) : en mode
disque, transactions aléatoires, réouvertures et pannes d'écriture simulées, sur 60 graines ; en mode mémoire,
pannes d'écriture simulées — tous les plans d'au plus quatre pannes sur une suite de neuf pas, puis 600
graines de pannes tirées au hasard. L'intégration continue exécute les premiers, suites du W3C téléchargées, à
chaque pull request, et les campagnes chaque semaine (README, « Intégration continue ») :

| Crate | Tests | Objet |
|---|---:|---|
| `rusted-model` | 15 | termes, IRI (exemples de la RFC 3986), langues, types XSD |
| `rusted-io` | 33 | analyseurs et sérialiseurs, XML, JSON ; lectures sous borne de mémoire |
| `rusted-storage` | 132 | identifiants, dictionnaire (dont le parcours de ses chaînes depuis une marque, dans les deux modes), index (dont la mémoire, qui doit suivre le contenu après doublons et suppressions), transactions, instantanés ; journal et points de contrôle (journal tronqué à chaque octet, enregistrement altéré, point de contrôle endommagé ou interrompu, point de contrôle installé sans son journal) ; **erreurs d'écriture en mode mémoire** (7 tests, la campagne ignorée non comprise : chacune des dix opérations de fichier qui écrivent le journal et les points de contrôle refusée à son tour, seule puis avec une autre — 862 plans de pannes, sous lesquels un client écrit, demande des points de contrôle et rouvre —, puis au hasard ; à chaque pas, le magasin montre ce qui a été acquitté et ses fichiers, copiés et ouverts ailleurs, le rendent ; journal ramené à sa longueur, fichier inachevé d'un point de contrôle supprimé, magasin à rouvrir quand le journal n'a pas pu être rétabli ; point de contrôle sur un périphérique plein ; et les deux limites du document 4, § 4.4.6 — la transaction refusée que la réouverture retrouve, les chaînes d'une transaction refusée) ; **positions du journal** (11 tests, dans les deux modes : ce que le journal rapporte d'un état à un autre, confronté à l'histoire des écritures ; positions d'une autre histoire ou d'un autre magasin non reconnues ; ce que le journal ne tient plus, signalé perdu) ; **mode disque** (50 tests des modules `disk::*`, la campagne ignorée non comprise, et ceux des index et du dictionnaire sur disque) : cache de blocs et réserve de tampons, tranches triées, fichiers altérés ou tronqués, journal rejoué par-dessus des fichiers d'index abîmés, fusions, index confronté à un modèle sous opérations aléatoires, fichier de textes, manifeste, arrêt à chaque étape d'une validation, disque plein |
| `rusted-inference` | 72 | moteur de règles, tables des régimes, types de données, contradictions, « S entraîne E » sur les exemples des normes ; contrôle par le modèle ; propriétés sur graphes aléatoires, dont l'indifférence à l'ordre des règles ; fermeture tenue à jour comparée à la fermeture recalculée, au fil de changements tirés au sort ; **recherche de preuves** (10 tests : réponses comparées à la fermeture pour des buts de toutes formes, buts qui la demandent, récursion, recherche interrompue, table de règles étrangère à RDFS — [I8.6](inference/08-chainage-arriere.md#i86-vérification)) (voir [`inference/`](inference/04-architecture-et-specifications-techniques.md#i410-vérification)) |
| `rusted-sparql` | 71 | analyse, expressions rationnelles, empreintes, formats de résultats (dont leur lecture sous borne de mémoire) ; évaluation de bout en bout ; régimes d'inférence, budget des triplets déduits ; requêtes sous les moteurs d'inférence, deux à deux, au fil d'écritures tirées au sort — moteur incrémental puis moteur arrière face au moteur de référence ; image d'une fermeture, écrite, relue, altérée, épinglée |
| `rusted-store` | 200 | API ; durabilité ; lectures concurrentes ; dépôt des fermetures et fichiers de triplets déduits, dont le refus d'en écrire après une lecture en échec et celui de relire le fichier d'une autre construction du logiciel ; empreinte des sources ; **les 62 scénarios d'intégration — dont 46 d'inférence, parmi lesquels les 15 de la sauvegarde des triplets déduits, les 2 de magasins abîmés ([I7.6](inference/07-sauvegarde-des-triplets-deduits.md#i76-vérification)) et les 2 du moteur arrière ([I8.6](inference/08-chainage-arriere.md#i86-vérification)) — joués dans chacun des deux modes de stockage** (en mode disque sous des réglages réduits, un test vérifiant qu'ils passent bien par les fichiers), et 8 tests propres au mode disque : requêtes et mises à jour comparées au mode mémoire, réouverture, lecteurs pendant une écriture, mode choisi à la création puis reconnu, mode discordant et budget trop petit refusés, fichier altéré signalé et non servi ; **entrées pathologiques** (imbrications et longueurs démesurées, expressions rationnelles coûteuses, échéances, documents dont la lecture naïve coûte un temps quadratique) ; **plafond de mémoire** (19 tests : chaque structure que l'évaluation conserve, résultats rendus en mémoire, analyse et planification des requêtes, réponses de `SERVICE`, documents de `LOAD`, quads à écrire et termes ajoutés au dictionnaire ; coûts unitaires confrontés aux capacités réelles) |
| `rusted-server` | 40 | HTTP (analyse, corps, réponses, négociation) ; protocoles de bout en bout, dont `SERVICE` et `LOAD` entre deux serveurs ; requêtes refusées pour leur taille (413) ou leur mémoire (503) |
| `rusted-cli` | 14 | l'exécutable `rusted`, lancé pour de bon — options de stockage, `optimize` et `bench --storage disk` compris — dont un test du mode disque dans un processus limité à 32 Mio d'espace d'adressage (600 000 triplets chargés, comptés, copiés d'un graphe à l'autre puis supprimés sous un budget de 16 Mio, là où le mode mémoire ne peut pas les charger), et deux tests dans un processus limité à 64 Mio d'espace d'adressage, où une requête ou une réponse de service démesurée doit échouer proprement sous plafond (et où, sans plafond, le processus meurt) ; et un test d'erreurs d'écriture réelles en mode mémoire, sous une taille de fichier limitée par le système : une mise à jour trop grande pour le journal, une autre que valide un point de contrôle trop grand, puis un point de contrôle demandé, refusés seuls — rien n'en reste dans les fichiers, et le serveur comme la commande écrivent ensuite |
| `rusted-testsuite` | 14 | isomorphisme ; magasins de test en mode disque ; suites W3C dans les deux modes ; contrôles croisés de l'inférence (triplets axiomatiques, second calcul par le moteur SPARQL, moteur de requêtes contre procédure de la norme) |

## 9. Confrontation à un autre moteur

Les suites du W3C comparent rusted-store à des résultats attendus. Le banc comparatif (`scripts/benchmark.sh`,
[`bench/README.md`](../bench/README.md)) y ajoute deux épreuves indépendantes du harnais, passées par HTTP sur
rusted-store — dans chacun de ses deux modes de stockage — et sur Oxigraph 0.5.13 ; rapport d'une exécution :
[`banc-comparatif.md`](banc-comparatif.md). Les décomptes qui suivent valent pour les deux modes : le rapport
les donne à l'identique.

- **285 sondes de fonctionnalités**, chacune portant son résultat attendu : 278 réussies. Six des sept autres
  recoupent des manques déjà documentés : écriture RDF/XML (deux sondes), JSON-LD en lecture et en écriture
  (trois), références arrière des expressions rationnelles (une, § 7). La septième porte sur N3, format hors du
  périmètre du projet. Seules les références arrière sont un écart de conformité ; les formats sont une
  couverture qu'aucune spécification n'impose.
- **Comparaison différentielle** : mêmes données, mêmes requêtes et mêmes mises à jour sur rusted-store et sur
  Oxigraph, résultats comparés par valeur. Aucun écart sur les 221 requêtes écrites, les 3 000 requêtes et les
  600 mises à jour aléatoires du rapport, en mode mémoire comme en mode disque. Deux campagnes plus longues, de
  20 000 requêtes et 2 000 mises à jour aléatoires chacune (graines 7 et 11), n'ont pas montré d'écart non
  plus ; elles ont été menées en mode mémoire seulement, avant l'ajout du mode disque. Une dernière, de 500
  requêtes et 3 000 mises à jour aléatoires (graine 23, dont 286 `COPY`, `MOVE` et `ADD`), a été menée dans les
  deux modes sur le code final, après que ces trois opérations ont été réécrites : aucun écart.
- **Portée de cet accord.** Il vaut pour le générateur et les données tels qu'ils sont versionnés. Leur mise
  au point avait d'abord fait apparaître des écarts, dont aucun, après examen, ne désignait un défaut de
  rusted-store : points que les spécifications laissent aux moteurs (ordre entre termes que rien n'ordonne,
  existence des graphes vides), comportements propres à Oxigraph (littéraux numériques normalisés au stockage,
  doublons des chemins alternatifs, comparaison de booléens) et une forme de tri qui a une fois arrêté
  Oxigraph. Le banc évite désormais ces cas (`bench/README.md`, « Ce que le banc a appris d'Oxigraph
  0.5.13 ») : ils ne sont donc plus couverts par la comparaison, seulement par des sondes et par les suites du
  W3C. Un accord n'est pas une preuve — deux moteurs peuvent se tromper de la même façon. Un essai a vérifié
  que l'épreuve est sensible : trois quads altérés dans le jeu d'un seul moteur ont été vus par l'export et par
  huit requêtes du corpus.

La mise au point des sondes a rappelé qu'elles se vérifient contre la spécification visée : la valeur
booléenne effective d'un littéral numérique mal formé est « faux » en SPARQL 1.1 et une erreur en SPARQL 1.2
(§ 17.2.2 ; test `sparql12/expression#not-not`). rusted-store suit SPARQL 1.2.
