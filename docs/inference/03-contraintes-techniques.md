# I3. Inférence RDFS — contraintes techniques

> Chantier « inférence », document 3/8. Le cadre dans lequel l'architecture ([I4](04-architecture-et-specifications-techniques.md))
> doit tenir : contraintes héritées, compatibilité, objectifs, limites assumées, moyens de vérification. Les
> contraintes générales du projet restent celles de [`03-contraintes-techniques.md`](../03-contraintes-techniques.md).

## I3.1 Contraintes héritées

| Id | Contrainte | Conséquence pour ce chantier |
|---|---|---|
| CT-01, CT-02 | Rust stable (version minimale 1.89), **aucune dépendance externe** | Pas de raisonneur ni de moteur Datalog tiers : le moteur de règles est écrit dans le dépôt. |
| — | `#![forbid(unsafe_code)]` dans toutes les *crates* | S'applique à la nouvelle *crate* `rusted-inference`. |
| CD-C1 | Le mode mémoire ne change pas ; `Scan::next` (index à niveaux) n'est pas modifié | L'inférence ne touche pas à `rusted-storage`, à deux méthodes d'accès près, qui ne font que lire : `Snapshot::shared_state` (l'identité d'un instantané) et `TermDict::local_iri` (le nom local qu'une requête a donné à une IRI). La version optimisée y a ajouté ce que ses étapes décrivent — numéros d'état, observateur des validations, positions du journal ([I6.4](06-maintenance-incrementale.md#i64-architecture), [I7.4](07-sauvegarde-des-triplets-deduits.md#i74-architecture)) — et, pour le moteur arrière, une troisième méthode de lecture : `Dictionary::scan_strings`, qui parcourt les chaînes du dictionnaire depuis une marque ([I8.4](08-chainage-arriere.md#le-relevé-dun-graphe)). |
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
| CI-V9 | La version simple comme oracle ([I6.6](06-maintenance-incrementale.md#i66-vérification), [I7.6](07-sauvegarde-des-triplets-deduits.md#i76-vérification), [I8.6](08-chainage-arriere.md#i86-vérification)) | Que la version optimisée rend ce que rend la version simple : mêmes triplets, mêmes réponses, mêmes refus, à chaque état d'un magasin que l'on modifie — qu'elle tienne les triplets déduits à jour, les relise, ou les prouve à la demande. |

Les graphes aléatoires sont tirés sur un petit vocabulaire (quelques classes, propriétés, individus,
littéraux, nœuds anonymes, plus le vocabulaire RDFS lui-même, y compris en sujet et en objet), pour que les
règles se déclenchent souvent et se combinent. Les graines sont fixes : un échec se rejoue.

## I3.8 Plates-formes

Celles du projet. Le code ajouté n'a pas de partie propre à un système.

## I3.9 Ce qui établit chaque contrainte

Les contraintes de ce document ont été confrontées une à une aux tests, après la deuxième étape de la version
optimisée : pour chacune, quel test échouerait si elle cessait d'être tenue ? Le tableau donne la réponse,
et dit où il n'y en a pas. Les noms sont ceux des fonctions de test ; **ajouté** marque ce que la
confrontation a fait écrire.

| Id | Établie par | Reste hors des tests |
|---|---|---|
| CI-C1 | Résultats : les tests d'avant le chantier, toujours joués (CI-N3), qui n'emploient que le régime par défaut. Fichiers : sans inférence, aucun fichier de plus (`nothing_is_written_unless_closures_are_kept`, et `entailment_save` pour l'exécutable). | Qu'un magasin écrit avant le chantier s'ouvre encore : aucun magasin d'archive n'est rejoué. Les performances : le banc avant/après est joué à la main à chaque étape (CI-N4), non par l'intégration continue. |
| CI-C2 | Pour la part de l'API que les tests d'avant le chantier emploient : ils compilent sans retouche. | Le reste : aucun outil ne compare l'API publique d'une version à l'autre. Tenue à la relecture. |
| CI-C3 | `the_vocabulary_need_not_be_stored` (le dictionnaire ne grandit pas) ; `entailment_writes_nothing_into_the_store` (**ajouté** : les fichiers d'un magasin durable interrogé sous tous les régimes sont, octet pour octet, ceux du même magasin interrogé sans inférence — ouvert, après un point de contrôle, fermé ; dans les deux modes de stockage). | La lecture par un exécutable antérieur : vérifiée à la main à la deuxième étape, non rejouée. |
| CI-C4 | `the_rule_engine_and_the_storage_ignore_each_other` (**ajouté** : les manifestes des deux *crates* ne nomment que ce qui est sous elles). | — |
| CI-J1 | Suites du W3C, tests négatifs compris — une conclusion à ne pas tirer ; `rho_df_agrees_with_rdfs_on_rho_df_graphs` — deux tables de règles indépendantes ; `rules_replayed_by_the_sparql_engine_give_the_same_closure` — le moteur n'ajoute rien à sa table. | Que chaque règle soit un schéma de la norme, et chaque axiome recopié d'elle : une relecture, que ces tests recoupent sans la remplacer. |
| CI-J2 | `closures_are_models`, `closures_of_w3c_graphs_are_models`, `every_axiomatic_triple_is_entailed_by_the_empty_graph`. | — |
| CI-J3 | Ordre des triplets, noms des nœuds anonymes : `closure_ignores_order_and_blank_node_names`. Ordre des règles : `closure_ignores_rule_order` (**ajouté** — rien ne l'établissait). Mode de stockage : les scénarios, rejoués en mode disque ; `w3c_sparql_suites_on_disk`. | — |
| CI-J4 | `closure_is_idempotent_and_monotone`. | — |
| CI-N1, CI-N2 | `w3c_test_suites` : aucun échec, 2 800 réussites au moins, 30 tests ignorés au plus — sur les 2 830 de la révision épinglée, c'est tout ou rien ; `w3c_sparql_suites_on_disk` : mêmes décomptes en mode disque. | Le chiffre de 117 n'est pas affirmé à part : il est compris dans le total. |
| CI-N3 | Le travail `tests` de l'intégration continue les rejoue tous. | Qu'ils soient *inchangés* : aucun test ne le dit, l'historique du dépôt en fait foi. |
| CI-N4, CI-V8 | `bench/compare_bench.py`, joué à chaque étape ; rapports dans [`mesures/`](mesures/). Depuis la consolidation, son verdict porte sur un intervalle de confiance, et il donne la moyenne géométrique que CI-N4 nomme — aucun outil ne la calculait (`bench/test_compare_bench.py`, **ajouté**). | L'intégration continue ne mesure pas les performances. Un écart établi entre deux exécutables peut tenir au seul placement de leur code : une mesure dégradée se confirme à fonctions alignées ([`bench/README.md`](../../bench/README.md), « Placement du code »). |
| CI-N5 | — | Une publication, non un test : [I5.5](05-planification.md#i55-mesures). |
| CI-L1 | `the_memory_of_entailed_triples_is_capped` (plafond réglable ; 1 Gio par défaut : affirmation **ajoutée**) ; `maintained_closures_share_memory` (72 octets par triplet déduit, à un huitième près, les triplets déduits étant comptés par les réponses : affirmation **resserrée** — la borne d'origine en admettait près du double). | — |
| CI-L2 | `the_memory_of_entailed_triples_is_capped`. | — |
| CI-L3 | `the_memory_of_entailed_triples_is_capped` (affirmation **ajoutée** — rien ne l'établissait : dix mille triplets entre deux cents termes, sous un plafond d'un seul ordre du graphe, 24 octets par triplet ; le régime `d`, qui recopie, y échoue, quand `rdfs` y calcule et en garde moins du quart) ; `maintained_closures_share_memory` (72 octets par triplet déduit : une copie d'un seul ordre n'y tiendrait pas). | Une copie faite hors de l'imputation échapperait aux tests : c'est la structure du code qui l'exclut. Sous le moteur de référence, dont le calcul demande davantage, seul ce qui est gardé est borné. |
| CI-L4 | `the_deadline_covers_the_computation`, `reading_an_image_is_charged_and_bounded`. | — |
| CI-L5 | `transitive_closure_of_a_chain` : cinq tours pour une chaîne de dix. | La borne générale tient au raisonnement (CI-R1), non à un test. |
| CI-L6 | Une fermeture par graphe : `each_graph_is_closed_separately`. La part commune gardée une fois : `updated_closures_share_their_base_and_its_charge` ; `a_base_built_meanwhile_does_not_replace_the_one_held` et `concurrent_computations_of_the_same_closure_leave_one` (**ajoutés**, avec la correction décrite ci-dessous). | « Calculée une fois » ne vaut pas pour des requêtes simultanées : chacune peut la calculer (CI-P2). |
| CI-P1 | `a_computation_holds_up_neither_writers_nor_readers` (**ajouté** — rien ne l'établissait : huit écritures et vingt-quatre lectures aboutissent pendant un calcul qui dure des centaines de fois plus). | Exception connue, hors du calcul : en mode disque, une écriture attend la réécriture des fichiers qu'elle périme ([EF-INF-LIM-09](07-sauvegarde-des-triplets-deduits.md#i72-exigences)). |
| CI-P2 | `concurrent_computations_of_the_same_closure_leave_one` (**ajouté** — rien ne l'établissait) ; pour l'attache à un instantané, `a_query_on_an_older_state_gets_its_own_closure`. | — |
| CI-P3 | `a_query_on_an_older_state_gets_its_own_closure`, `readers_see_whole_states_while_closures_are_maintained`. | — |
| CI-R1 | `answers_from_axiomatic_triples_are_finite` ; les propriétés sur graphes aléatoires, qui aboutissent toutes. | L'argument est de structure — les règles ne créent pas de termes — ; aucun test ne cherche un graphe qui ferait boucler. |
| CI-R2 | `the_memory_of_entailed_triples_is_capped`, `an_update_over_budget_gives_up`, `reading_an_image_is_charged_and_bounded`. | — |
| CI-R3 | Pendant le calcul : `closures_computed_from_failed_reads_are_not_saved`. Pendant une mise à jour, une relecture, un point de contrôle : `nothing_is_saved_once_a_read_has_failed` (**ajouté**). Magasins dont un fichier est altéré ou tronqué : `damaged_stores_answer_right_or_not_at_all_under_ordinary_settings`, `damaged_stores_answer_right_or_not_at_all_under_tight_settings` (**ajoutés** ; [I7.6](07-sauvegarde-des-triplets-deduits.md#i76-vérification)). | — |
| CI-R4 | `inconsistent_graphs_are_refused`, `an_inconsistent_graph_is_closed_once_and_refused_at_each_access`, `inconsistent_graphs_stay_refused_after_a_restart`. | — |
| CI-V1 | `w3c_test_suites`. | — |
| CI-V2 | `closures_are_models`, `closures_of_w3c_graphs_are_models`. | — |
| CI-V3 | `rules_replayed_by_the_sparql_engine_give_the_same_closure`. | — |
| CI-V4 | `rho_df_agrees_with_rdfs_on_rho_df_graphs`. | — |
| CI-V5 | Les neuf propriétés de `crates/rusted-inference/tests/properties.rs`. | — |
| CI-V6 | `scripts/inference-mutations.sh` ; travail `mutations` des campagnes. Depuis la consolidation, la campagne joue aussi les scénarios en mode disque. | — |
| CI-V7 | `entailment_regimes_introductory_example` (§ 1.2), `blank_nodes_are_skolem_constants` (§ 3.1), `answers_from_axiomatic_triples_are_finite` (§ 3.2), `boolean_queries` (§ 3.4), `aggregates_count_entailed_solutions` (§ 3.5), `each_graph_is_closed_separately` (§ 9), `property_paths` (§ 10). | — |
| CI-V9 | `maintained_closures_are_recomputed_closures`, `maintained_answers_are_recomputed_answers`, `maintained_stores_answer_like_recomputing_stores` ; pour le moteur arrière, `proved_answers_are_the_closure`, `proved_answers_are_recomputed_answers`, `the_backward_engine_keeps_no_entailed_triple`. | — |

**Ce qui manquait.** Quatre contraintes n'avaient aucun test : l'indépendance à l'ordre des règles (CI-J3),
les deux contraintes de concurrence CI-P1 et CI-P2, et le cloisonnement des *crates* (CI-C4). Une cinquième,
CI-C3, n'était vérifiée qu'à la main pour un magasin durable. Elles en ont un désormais.

Deux autres étaient données pour établies par un essai qui ne les établissait pas — ce tableau l'a d'abord
écrit à tort. La borne de mémoire de `maintained_closures_share_memory` laissait libre la moitié de ce
qu'elle accordait : la place d'une copie entière du graphe (CI-L3), et de près de deux fois les 72 octets
annoncés par triplet déduit (CI-L1). Elle est resserrée, et CI-L3 a son affirmation.

**Un écart trouvé.** Le test de CI-P2 a montré que CI-L6 n'était pas tenue jusqu'au bout : deux requêtes qui
calculaient ensemble les triplets déduits d'un même graphe laissaient en mémoire **deux** exemplaires de la
part commune — celui que le dépôt range, et celui de la fermeture gardée —, soit 13 Kio de trop sous `rdfs`
pour la vie du magasin, sans effet sur les réponses. La base d'un régime est désormais déposée à la manière
des fermetures : la première l'emporte, et la requête qui arrive ensuite l'adopte ; seule une base que la
requête a vue périmée est remplacée. Le scénario concurrent ne voit l'ancien comportement qu'une fois sur
deux environ — il dépend de l'ordre dans lequel les fils se croisent — ; l'essai unitaire le voit à coup
sûr, et une mutation (`cache:base-always-replaced`) garde la règle.

**Ce qui reste sans test**, et le restera tant qu'un outil ne s'en charge pas : la compatibilité de l'API
(CI-C2) ; la lecture d'un magasin par un exécutable antérieur, ou d'un magasin antérieur par celui-ci (CI-C1,
CI-C3) ; les performances sans inférence (CI-C1, CI-N4), mesurées à la main à chaque étape.
