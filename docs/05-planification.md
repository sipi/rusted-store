# 5. Planification des développements

> Document 5/5. Découpage en lots, ordre, critères de fin, risques. Le tableau du § 5.5 est **l'état
> d'avancement réel** ; il est mis à jour à chaque itération.

## 5.1 Principes

1. **Tranche verticale d'abord** : obtenir au plus tôt un chemin complet « fichier → store → requête → résultat »,
   puis élargir. Chaque lot laisse le projet dans un état compilable et testé.
2. **La conformité pilote la réalisation** : dès qu'un composant existe, il est branché sur la suite de tests W3C
   correspondante ; les échecs constituent la liste de travail.
3. **Mesurer avant d'optimiser** : le banc de performance arrive avec le premier chemin complet.
4. **Priorités** : P1 (cœur RDF 1.2 / SPARQL 1.2) avant P2 (confort, protocoles secondaires) avant P3.

## 5.2 Lots

Charges indicatives en jours-personne pour un développeur expérimenté du domaine.

| Lot | Contenu | Livrables | Critère de fin | Charge | Dépend de |
|---|---|---|---|---|---|
| **L0 Socle** | Espace de travail Cargo, chaîne d'outils vérifiée, scripts (tests W3C), conventions | `Cargo.toml`, `scripts/` | `cargo build` et `cargo test` passent | 0,5 | — |
| **L1 Modèle** | Termes RDF 1.2, IRI, langues, vocabulaires, types XSD | `rusted-model` | Tests unitaires ; résolution d'IRI sur les exemples de la RFC 3986 | 3 | L0 |
| **L2 Syntaxes** | N-Triples, N-Quads, Turtle, TriG 1.2 (lecture, écriture) | `rusted-io` | Suites W3C RDF 1.1 et 1.2 de ces quatre syntaxes | 5 | L1 |
| **L3 Stockage** | Identifiants, dictionnaire, index LSM, instantanés, transactions, chargement massif | `rusted-storage` | Tests d'invariants contre modèle de référence ; chargement de 1 M de triplets | 6 | L1 |
| **L4 SPARQL – analyse** | Analyseur lexical et syntaxique complet (requêtes et mises à jour), validation | `rusted-sparql::parser` | Tests de syntaxe W3C SPARQL 1.0/1.1/1.2 positifs et négatifs | 5 | L1 |
| **L5 SPARQL – évaluation** | Algèbre, optimiseur, opérateurs, expressions, fonctions, agrégats, chemins, formats de résultats | `rusted-sparql` | Tests d'évaluation W3C | 12 | L3, L4 |
| **L6 SPARQL – mises à jour** | Toutes les opérations Update, atomicité | `rusted-sparql::update` | Tests de mise à jour W3C | 3 | L5 |
| **L7 Façade et CLI** | API `Store`, exécutable `rusted` | `rusted-store`, `rusted-cli` | Scénarios de bout en bout | 2 | L2, L5 |
| **L8 Conformité** | Harnais des manifestes, isomorphisme, rapport | `rusted-testsuite`, `docs/conformite.md` | Rapport généré ; écarts justifiés | 3 | L2, L5 |
| **L9 Persistance** | WAL, points de contrôle, reprise, verrou | `rusted-storage::persist` | Tests de reprise (troncature à chaque octet) | 4 | L3 |
| **L10 Serveur HTTP** | HTTP/1.1, SPARQL Protocol, Graph Store Protocol | `rusted-server` | Tests d'intégration HTTP | 4 | L7 |
| **L11 Performance** | Banc, profilage, optimisations ciblées | `rusted bench`, `docs/performances.md` | Objectifs CP-01 à CP-08 mesurés | 4 | L7 |
| **L12 RDF/XML** | Analyseur XML, RDF/XML 1.2 | `rusted-io::rdfxml` | Suite W3C RDF/XML | 3 | L2 |
| **L13 Fédération** | Client HTTP, `SERVICE`, `LOAD` distant | `rusted-sparql::service` | Tests `service` | 2 | L5, L10 |

Total indicatif : ~56 jours-personne.

## 5.3 Ordonnancement

```
L0 ─▶ L1 ─┬─▶ L2 ──────────────┬─▶ L7 ─┬─▶ L10 ─▶ L13
          ├─▶ L3 ─┬────────────┤       ├─▶ L11
          │       └─▶ L9       │       │
          └─▶ L4 ─▶ L5 ─▶ L6 ──┴─▶ L8 ─┘
                                   L12 (indépendant après L2)
```

Jalons :

- **J1 — premier chemin complet** (L0-L3, noyau de L4/L5, L7) : charger un fichier Turtle et répondre à un
  `SELECT` avec motifs de base et filtres.
- **J2 — SPARQL 1.2 complet en mémoire** (L4-L6, L8) : conformité mesurée.
- **J3 — store durable et serveur** (L9, L10).
- **J4 — version 1.0** (L11-L13, documentation finale).

## 5.4 Risques

| Risque | Probabilité | Impact | Parade |
|---|---|---|---|
| Spécifications 1.2 encore mouvantes (documents en *Working Draft*) | Moyenne | Moyen | Référentiel épinglé ; harnais rejouable sur une révision plus récente |
| Sémantique fine de SPARQL (portée des variables, `EXISTS`, erreurs) | Élevée | Élevé | Repli systématique sur l'évaluation indépendante + jointure par hachage ; tests W3C |
| Absence de bibliothèques (expressions rationnelles, dates, décimaux) | Certaine | Moyen | Briques dimensionnées au document 4, vérifiées par les tests de fonctions W3C |
| `unsafe` du vecteur ajout-seul | — | — | **Risque levé** : le vecteur ajout-seul a été écrit en Rust sûr ; aucune crate ne contient d'`unsafe` |
| Entrées hostiles (requêtes très imbriquées ou très longues) provoquant un débordement de pile | Constatée en L10 | Élevé (arrêt du processus) | Bornes à l'analyse, pile dimensionnée par requête, tests d'entrées pathologiques (document 4, § 4.5.8) |
| Requêtes, réponses de service ou documents de quelques kilooctets demandant des gigaoctets de mémoire, ou un temps de lecture quadratique | Constatée après L13 | Élevé (arrêt du processus, serveur figé) | Plafond de mémoire de travail (document 4, § 4.5.9), lecteurs à coût linéaire, tests sous espace d'adressage limité |
| Mémoire limitée du bac à sable (3,8 Go) pour les mesures | Certaine | Faible | Jeux de données de 1 à 10 M de triplets ; extrapolation prudente |
| Pas de `rustfmt` / `clippy` dans le bac à sable | Certaine | Faible | Style manuel ; passe d'outillage à faire sur un poste équipé |
| Ampleur totale (≈ 56 j-p) supérieure à une itération | Certaine | Moyen | Priorités P1 > P2 > P3 ; état d'avancement tenu à jour ci-dessous |

## 5.5 État d'avancement

Légende : ✅ réalisé et testé · 🟡 partiel (préciser) · ⬜ à faire.

| Lot | État | Commentaire |
|---|---|---|
| L0 Socle | ✅ | Espace de travail de huit crates ; chaîne d'outils vérifiée par empreintes ; scripts de mise en place. |
| L1 Modèle | ✅ | 15 tests. |
| L2 Syntaxes | ✅ | Suites W3C N-Triples, N-Quads, Turtle, TriG en 1.1 et 1.2 : 100 %. Lecture en flux pour N-Triples et N-Quads seulement. |
| L3 Stockage | ✅ | 46 tests avec L9 ; aucun `unsafe`. L'étalonnage du plafond de mémoire a révélé puis corrigé deux défauts : les index gardaient la mémoire des clés supprimées et la capacité laissée par la constitution des lots ; les suppressions en attente n'étaient jamais fusionnées d'office. |
| L4 SPARQL – analyse | ✅ | Tests de syntaxe W3C 1.0, 1.1, 1.2 : 100 %. |
| L5 SPARQL – évaluation | ✅ | Tests d'évaluation W3C : 100 % (hors régimes d'inférence). `EXPLAIN` et graphe par défaut « union » non réalisés. |
| L6 SPARQL – mises à jour | ✅ | Tests de mise à jour W3C : 100 %. |
| L7 Façade et CLI | ✅ | API `Store` ; exécutable `rusted` (dix commandes depuis l'ajout d'`optimize`), 10 tests lançant l'exécutable. |
| L8 Conformité | ✅ | 2683 tests réussis, 0 échec, 147 ignorés (inférence) ; rapport dans `docs/conformite.md` ; sensibilité du harnais vérifiée ; suites exécutées par `cargo test` quand elles sont présentes. |
| L9 Persistance | ✅ | Journal, points de contrôle, reprise, verrou ; journal tronqué à chaque octet. |
| L10 Serveur HTTP | ✅ | SPARQL Protocol, Graph Store Protocol, description de service ; 38 tests propres et les 50 tests de protocole du W3C. A révélé puis corrigé la vulnérabilité aux requêtes démesurées (débordement de pile, temps de planification). |
| L11 Performance | 🟡 | Banc `rusted bench` ; résultats dans `docs/performances.md`. Sept objectifs sur huit atteints ; **CP-08 non atteint** (réouverture : 1,6 à 3,0 s pour 10 millions de triplets selon les exécutions, contre 1 s visée). |
| L12 RDF/XML | ✅ | Lecture seule : suites W3C RDF/XML 1.1 et 1.2 à 100 %. Pas d'écriture. |
| L13 Fédération | ✅ | Client HTTP/1.1 sans TLS ; `SERVICE` et `LOAD` distants testés entre deux serveurs. |
| Garde-fous de mémoire (hors lots initiaux) | ✅ | Plafond de mémoire de travail par requête et par mise à jour (document 4, § 4.5.9) : analyse, planification, évaluation, résultats rendus en mémoire, réponses de `SERVICE`, documents de `LOAD`, quads à écrire. 19 tests dédiés et deux tests lançant l'exécutable dans un espace d'adressage limité ; coûts unitaires étalonnés sur la mémoire réellement allouée (`docs/performances.md`, § 4) et tenus par des tests. N'y sont pas soumis : les chargements hors SPARQL et les opérations de gestion de graphes ; n'est pas comptée : la fusion des niveaux de l'index qu'une écriture peut déclencher. |
| Banc comparatif (hors lots initiaux) | ✅ | `scripts/benchmark.sh` et `bench/` : sondes de complétude, comparaison différentielle des réponses (corpus, requêtes et mises à jour aléatoires) et mesures face à Oxigraph, rusted-store y figurant dans ses deux modes de stockage ; rapport dans `docs/banc-comparatif.md`. Aucun écart de réponse constaté, dans aucun des deux modes ; les sept sondes non réussies portent sur des manques déjà documentés (écriture RDF/XML, JSON-LD, références arrière des expressions rationnelles) et sur N3, hors périmètre. |
| Mode disque (hors lots initiaux) | 🟡 | Second mode de stockage : données dans des fichiers lus à la demande, mémoire du stockage bornée par un budget (`--storage disk`, `--storage-memory`). Chantier conçu et suivi dans [`disque/`](disque/05-planification.md) : lots LD0 à LD8 livrés, suites du W3C et banc comparatif passés en mode disque, mémoire résidente mesurée sous la borne annoncée. **Un objectif chiffré sur douze non atteint** (objectif CD-05 du mode disque, [`disque/03-…`](disque/03-contraintes-techniques.md), § D3.3 : requête ponctuelle à moins de 3 fois le mode mémoire, tenu seulement quand les données tiennent dans le cache). Évolutions LD9 à LD13 non commencées. |
| Inférence (hors lots initiaux) | 🟡 | Régimes `rdf`, `rdfs`, `rhodf` et `d` de *SPARQL 1.1 Entailment Regimes*, graphe par graphe (`--entailment`). Chantier conçu et suivi dans [`inference/`](inference/05-planification.md) : **version simple** livrée — fermeture par point fixe naïf, recalculée après chaque écriture, tenue en mémoire — ; les 117 tests d'inférence du W3C passent, dans les deux modes de stockage. **Version optimisée** : première étape livrée ([`inference/06-…`](inference/06-maintenance-incrementale.md)) — les triplets déduits sont tenus à jour à partir de ce que chaque écriture change, la version simple restant disponible comme moteur de référence ; deuxième étape livrée ([`inference/07-…`](inference/07-sauvegarde-des-triplets-deduits.md)) — ils sont sauvegardés dans un magasin durable, et relus au redémarrage ; troisième étape livrée ([`inference/08-…`](inference/08-chainage-arriere.md)) — un moteur arrière, au choix de l'exploitant, n'en garde aucun et prouve à la demande ceux qu'un motif demande ; restent les requêtes nommées et la réécriture de requêtes. |

Restent à faire, par ordre d'intérêt : réouverture plus rapide du mode mémoire (CP-08) ; jointures par fusion ou
hachage sur les parcours non sélectifs — elles pèsent plus encore en mode disque ; évolutions du mode disque
(compression des blocs, filtres de Bloom, chargement par tri externe, fusions en arrière-plan, termes-triplets
sur disque : [`disque/05-planification.md`](disque/05-planification.md), lots LD9 à LD13) ; lecture en flux de
Turtle, TriG et RDF/XML, et chargements du Graph Store Protocol soumis au plafond de mémoire ;
ramasse-miettes du dictionnaire ; écriture RDF/XML ; `EXPLAIN` ; graphe
par défaut « union » ; passage de `rustfmt` et `clippy` sur un poste équipé ; choix d'une licence.
