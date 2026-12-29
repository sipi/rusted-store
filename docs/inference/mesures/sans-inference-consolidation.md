# Sans inférence : avant et après la consolidation

Sorties de `python3 bench/compare_bench.py <rusted de main> <rusted de la branche> --runs 50` : les deux
exécutables — celui de `main` avant la consolidation (`6f56c4d`) et celui de la branche (`1fbfd41`) —
passent `rusted bench --triples 1000000`, sans inférence, par paires, l'un juste après l'autre, l'ordre
alternant d'une paire à l'autre. Machine : 2 cœurs virtuels (Intel Xeon, famille 6, modèle 106), 3,9 Gio de
mémoire. Seule la comparaison des deux exécutables a un sens : les valeurs absolues diffèrent d'une heure à
l'autre sur cette machine partagée.

Chaque mode de stockage est comparé deux fois : sur les exécutables tels que `cargo build --release` les
donne, puis sur deux exécutables dont chaque fonction commence à une adresse multiple de 64 octets
(`RUSTFLAGS="-C llvm-args=-align-all-functions=6"`), ce qui sépare ce qui tient au code de ce qui tient à
son placement ([`bench/README.md`](../../../bench/README.md), « Placement du code »).

| Comparaison, 50 paires | Parcours de tous les triplets (CP-04, CD-07) | Plus fort rapport parmi les autres temps porteurs d'un objectif | Écart d'ensemble | Code de retour |
|---|---|---|---|---|
| Construction ordinaire, mode mémoire | **1,149 (1,120 – 1,180) : dégradé** | CP-01, 1,029 (1,008 – 1,057) | 1,017 (1,007 – 1,027) : hors du bruit : plus lent de 1,7 % | 1 |
| Construction ordinaire, mode disque | **1,177 (1,158 – 1,235) : dégradé** | CD-06, 1,009 (0,984 – 1,032) | 1,006 (0,988 – 1,025) : dans le bruit | 1 |
| Fonctions alignées, mode mémoire | 1,002 (0,960 – 1,050) : pas d'écart établi | CP-01, 1,003 (0,991 – 1,015) | 1,002 (0,994 – 1,014) : dans le bruit | 0 |
| Fonctions alignées, mode disque | 1,008 (0,962 – 1,054) : pas d'écart établi | CD-06, 1,016 (1,000 – 1,048) | 1,006 (0,995 – 1,039) : dans le bruit | 0 |

Les rapports sont des coûts, après sur avant : 1,149 se lit « 14,9 % plus lent ». L'intervalle, entre
parenthèses, est l'intervalle de confiance à 95 % de la médiane des 50 rapports.

**Le parcours d'un index sort dégradé de 15 à 18 %, et son code n'a pas changé.** La mesure est une boucle,
`state.scan(GraphSelector::Default, 0, 0, 0).count()` : un million de triplets en deux à trois millisecondes
(`crates/rusted-cli/src/bench.rs`). Rien de ce qu'elle exécute n'a été modifié — de `6f56c4d` à la branche,
`rusted-cli` ne change pas, et `rusted-storage` ne change que par un essai et par une assertion de mise au
point, absente d'une construction de livraison. Les deux exécutables le confirment, désassemblés et comparés
instruction par instruction, adresses mises à part :

- la fonction qui porte la boucle (`rusted::bench::accesses`, 4 466 octets) et l'itérateur qu'elle appelle
  (`<QuadScan as Iterator>::next`, 1 136 octets, 265 instructions) sont les mêmes ; de même `State::scan` et
  les fonctions de `lsm::Scan` qu'ils atteignent ;
- les 317 fonctions de `rusted-storage` de l'exécutable d'avant se retrouvent toutes dans celui d'après,
  instruction pour instruction, comme celles de `rusted-model`, de `rusted-io` et de `rusted-inference`. Des
  4 201 fonctions de l'exécutable, 4 081 sont dans ce cas. Les autres sont dans la façade (`rusted-store`) et
  dans la jonction d'inférence (`entailment.rs`), que la consolidation modifie ; dans six fonctions de
  `rusted-sparql` dont la source n'a pas changé, mais que le compilateur a rendues autrement — le
  planificateur des motifs, l'entrée de l'analyseur, la lecture de résultats — ; ou sont des instances de
  fonctions génériques de la bibliothèque standard (tris, tables de hachage, lectures) ;
- les adresses, elles, diffèrent. La boucle et l'itérateur sont 1 136 octets plus loin — `0xf9040` devient
  `0xf94b0`, `0xfe480` devient `0xfe8f0` —, et passent d'une adresse multiple de 64 à une adresse qui vaut
  48 modulo 64.

Une fois les fonctions alignées de la même façon dans les deux exécutables, l'écart disparaît : 1,002 en
mode mémoire, 1,008 en mode disque, intervalles à cheval sur 1. **Il tient donc au placement du code dans
l'exécutable, non au code** — et la consolidation n'a ralenti le parcours que par le hasard de l'édition de
liens. Ce qui est établi s'arrête là : le mécanisme, dans le processeur, n'a pas été cherché — la machine ne
donne pas accès à ses compteurs.

Trois conséquences :

- **l'exécutable que cette machine construit de la branche parcourt bien un index 15 à 18 % moins vite** que
  celui de `main` ; une requête qui compte tous les triplets, elle, ne le voit pas (`SELECT (COUNT(*))` :
  1,007 et 0,992). La prochaine modification déplacera encore ce code, dans un sens ou dans l'autre : la
  sauvegarde des triplets déduits avait rendu ce parcours 9 % *plus rapide* en mode disque, sans y toucher
  ([I7.7](../07-sauvegarde-des-triplets-deduits.md#sans-inférence)) — ce que l'on avait alors mis sur le
  compte du placement, sans le vérifier ;
- **les écarts de 2 à 3 % ont la même origine, ici.** En construction ordinaire, le mode mémoire en montre
  quatre, intervalle excluant l'égalité — le chargement N-Triples (CP-01 : 1,029), le chargement dans un
  magasin durable (1,026), la requête en étoile (CP-03 : 1,020), une jointure (1,021) —, et un écart
  d'ensemble de 1,7 %, hors du bruit. Fonctions alignées, aucun ne demeure : 1,003, 0,984, 1,000 et 1,000,
  écart d'ensemble de 1,002 ;
- **un écart établi entre deux exécutables n'est pas encore un écart entre deux codes.** L'outil le rappelle
  désormais sous son tableau, dès qu'une mesure de temps porteuse d'un objectif sort dégradée.

**Ce qui reste sans explication.** Fonctions alignées, le mode disque donne trois requêtes sans objectif plus
lentes de 3 à 4 %, intervalle excluant l'égalité : « employés d'une organisation » (1,028, de 1,006 à
1,062), « filtre numérique » (1,036, de 1,016 à 1,074) et « agrégation » (1,039, de 1,015 à 1,092). En
construction ordinaire, le même mode les donne à 1,013, 1,019 et 1,016, intervalles contenant 1 ; le mode
mémoire, entre 0,993 et 1,025. Rien de ce que ces requêtes exécutent sans inférence n'a changé dans les
sources. Trois lectures restent ouvertes, que rien ici ne départage :

- le hasard : au niveau de 96,7 %, trois des 88 intervalles de ces tableaux excluent l'égalité sans qu'il y
  ait d'écart — mais ceux-ci sont trois mesures voisines, du même côté ;
- le placement encore, dont l'alignement des fonctions n'efface qu'une part : l'ordre des fonctions et
  l'adresse des boucles qu'elles contiennent diffèrent toujours d'un exécutable à l'autre ;
- le code compilé, qui n'est pas partout le même — le planificateur, l'entrée de l'analyseur, quelques
  instances de tris et de tables de hachage —, sans que l'on ait cherché lesquelles de ces fonctions ces
  requêtes traversent.

L'écart, s'il existe, est de l'ordre de 3 %, sur des requêtes de 0,2 à 7 ms. Il n'a pas été repris sur
davantage d'exécutions.

Une première comparaison, sur le commit précédent de la branche (`ea895be`, le même code à une assertion
près), avait donné les mêmes verdicts en construction ordinaire : parcours à 1,195 (de 1,106 à 1,255) en mode
mémoire, à 1,142 (de 1,118 à 1,188) en mode disque, écarts d'ensemble dans le bruit.

## Construction ordinaire, mode mémoire

Comparaison de `rusted bench --triples 1000000`, 50 exécutions de chaque exécutable, par paires.

- avant : `rusted` de `main` (`6f56c4d`)
- après : `rusted` de la branche (`1fbfd41`)

Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec 50 paires : 96,7 %.

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 2 036 892 triplets/s (1 823 096 triplets/s – 2 185 148 triplets/s) | 1 986 194 triplets/s (1 743 217 triplets/s – 2 122 090 triplets/s) | 1.029 (1.008 – 1.057) | moins bon de 2.9 % (de +0.8 à +5.7 %) |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 35 ns (34 ns – 49 ns) | 35 ns (34 ns – 46 ns) | 1.000 (0.972 – 1.026) | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 394 ns (372 ns – 452 ns) | 403 ns (369 ns – 467 ns) | 1.020 (1.000 – 1.042) | pas d'écart établi (de +0.0 à +4.2 %) |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 212 ns (170 ns – 243 ns) | 214 ns (164 ns – 257 ns) | 1.012 (0.964 – 1.044) | pas d'écart établi (de -3.6 à +4.4 %) |
| CP-04 | parcours de tous les triplets (index) | 436 555 792 triplets/s (266 292 862 triplets/s – 532 824 379 triplets/s) | 383 978 393 triplets/s (236 405 502 triplets/s – 419 634 708 triplets/s) | 1.149 (1.120 – 1.180) | **moins bon de 15 %** (de +12.0 à +18.0 %) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 38 471 766 triplets/s (27 589 584 triplets/s – 44 114 239 triplets/s) | 38 789 542 triplets/s (29 987 503 triplets/s – 40 031 423 triplets/s) | 1.007 (0.991 – 1.032) | pas d'écart établi (de -0.9 à +3.2 %) |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 11.50 µs (9.50 µs – 17.10 µs) | 11.70 µs (11.30 µs – 17.60 µs) | 1.020 (1.009 – 1.055) | moins bon de 2.0 % (de +0.9 à +5.5 %) |
| — | jointure : connaissances d'une personne, nom et ville | 14.60 µs (13.30 µs – 18.40 µs) | 14.70 µs (12.80 µs – 22.20 µs) | 1.021 (1.007 – 1.036) | moins bon de 2.1 % (de +0.7 à +3.6 %) |
| — | chemin :knows/:knows/:knows depuis une personne | 16.80 µs (14.10 µs – 26.00 µs) | 17.05 µs (14.50 µs – 33.00 µs) | 1.018 (1.000 – 1.036) | pas d'écart établi (de +0.0 à +3.6 %) |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 124.05 µs (109.90 µs – 181.30 µs) | 122.95 µs (109.30 µs – 206.40 µs) | 0.993 (0.978 – 1.028) | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 2.90 ms (2.50 ms – 4.50 ms) | 2.90 ms (2.40 ms – 5.10 ms) | 1.000 (0.966 – 1.034) | pas d'écart établi (de -3.4 à +3.4 %) |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.60 ms (3.10 ms – 5.90 ms) | 3.60 ms (3.30 ms – 6.10 ms) | 1.000 (1.000 – 1.000) | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 33.65 ms (28.70 ms – 49.10 ms) | 33.65 ms (32.20 ms – 50.00 ms) | 0.999 (0.982 – 1.027) | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 153.80 ms (144.40 ms – 177.40 ms) | 155.80 ms (147.40 ms – 175.40 ms) | 1.024 (0.995 – 1.034) | pas d'écart établi (de -0.5 à +3.4 %) |
| CP-06 | transaction d'un triplet, en mémoire | 5.90 µs (5.20 µs – 7.50 µs) | 6.00 µs (5.70 µs – 6.90 µs) | 1.017 (0.983 – 1.051) | pas d'écart établi (de -1.7 à +5.1 %) |
| — | chargement N-Triples dans un magasin durable | 1 762 998 triplets/s (1 489 669 triplets/s – 1 890 344 triplets/s) | 1 725 208 triplets/s (1 438 094 triplets/s – 1 807 748 triplets/s) | 1.026 (1.010 – 1.044) | moins bon de 2.6 % (de +1.0 à +4.4 %) |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 351.05 µs (289.50 µs – 436.90 µs) | 350.15 µs (299.30 µs – 450.50 µs) | 1.006 (0.947 – 1.041) | pas d'écart établi (de -5.3 à +4.1 %) |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.75 µs (6.90 µs – 9.40 µs) | 7.70 µs (7.00 µs – 9.90 µs) | 1.000 (0.987 – 1.025) | égal à 3 % près |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 164.00 ms (149.70 ms – 189.20 ms) | 164.60 ms (150.00 ms – 202.70 ms) | 1.018 (0.990 – 1.031) | pas d'écart établi (de -1.0 à +3.1 %) |
| — | écriture d'un point de contrôle | 70.95 ms (64.50 ms – 86.70 ms) | 69.95 ms (62.80 ms – 94.40 ms) | 0.989 (0.965 – 1.037) | pas d'écart établi (de -3.5 à +3.7 %) |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 144.10 ms (134.70 ms – 186.10 ms) | 146.00 ms (127.50 ms – 176.00 ms) | 1.004 (0.983 – 1.027) | égal à 3 % près |

Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (21), paire par paire : 1.017 (1.007 – 1.027), **hors du bruit : plus lent de 1.7 %**.

Mesures porteuses d'un objectif : 8 ; dégradées de plus de 10 % : 1 ; non départagées à ce seuil : 0.

Dégradée : l'écart est établi pour ces deux exécutables, non pour le code dont ils sont faits. Une boucle courte va plus ou moins vite selon l'adresse où l'éditeur de liens range son code machine, et une modification sans rapport la déplace. Avant de conclure, reprendre la comparaison sur deux exécutables construits avec `RUSTFLAGS="-C llvm-args=-align-all-functions=6"` (bench/README.md, « Placement du code »).

## Construction ordinaire, mode disque

Comparaison de `rusted bench --triples 1000000 --storage disk`, 50 exécutions de chaque exécutable, par paires.

- avant : `rusted` de `main` (`6f56c4d`)
- après : `rusted` de la branche (`1fbfd41`)

Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec 50 paires : 96,7 %.

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |
|---|---|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 703 344 triplets/s (594 436 triplets/s – 759 316 triplets/s) | 692 448 triplets/s (577 947 triplets/s – 748 854 triplets/s) | 1.006 (0.989 – 1.017) | égal à 3 % près |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 54.0 Mio (54.0 Mio – 54.0 Mio) | 54.0 Mio (54.0 Mio – 54.0 Mio) | 1.00 | identique |
| CD-09 | espace disque après le chargement | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 1.00 | identique |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 99.0 Mio (87.0 Mio – 116.0 Mio) | 99.5 Mio (86.0 Mio – 116.0 Mio) | 1.01 | +0.5 % |
| — | point de contrôle après le chargement | 2.00 ms (1.30 ms – 10.50 ms) | 1.90 ms (1.60 ms – 2.60 ms) | 1.000 (0.944 – 1.062) | pas d'écart établi (de -5.6 à +6.2 %) |
| CD-04 | ouverture du magasin, journal vide | 355.05 µs (314.40 µs – 469.00 µs) | 361.00 µs (316.00 µs – 525.50 µs) | 1.004 (0.969 – 1.037) | pas d'écart établi (de -3.1 à +3.7 %) |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 1.00 | identique |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 11.85 µs (11.30 µs – 17.00 µs) | 12.05 µs (11.40 µs – 14.50 µs) | 1.009 (0.984 – 1.032) | pas d'écart établi (de -1.6 à +3.2 %) |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 11.10 µs (10.40 µs – 18.50 µs) | 11.20 µs (10.50 µs – 13.40 µs) | 1.013 (0.975 – 1.038) | pas d'écart établi (de -2.5 à +3.8 %) |
| — | prise d'un instantané | 36 ns (33 ns – 70 ns) | 37 ns (35 ns – 45 ns) | 1.000 (0.974 – 1.029) | égal à 3 % près |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 582 ns (537 ns – 1.10 µs) | 578 ns (538 ns – 687 ns) | 1.004 (0.982 – 1.018) | égal à 3 % près |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 566 ns (513 ns – 679 ns) | 565 ns (513 ns – 701 ns) | 1.005 (0.973 – 1.056) | pas d'écart établi (de -2.7 à +5.6 %) |
| CD-07 | parcours de tous les triplets (index) | 152 449 624 triplets/s (126 014 734 triplets/s – 164 585 402 triplets/s) | 131 897 717 triplets/s (87 258 543 triplets/s – 139 991 164 triplets/s) | 1.177 (1.158 – 1.235) | **moins bon de 18 %** (de +15.8 à +23.5 %) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 35 003 382 triplets/s (26 316 765 triplets/s – 36 631 299 triplets/s) | 34 182 920 triplets/s (22 575 476 triplets/s – 41 191 938 triplets/s) | 0.992 (0.977 – 1.003) | égal à 3 % près |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14.20 µs (13.60 µs – 16.80 µs) | 14.30 µs (13.90 µs – 21.40 µs) | 1.007 (0.993 – 1.022) | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 20.70 µs (19.20 µs – 24.20 µs) | 20.55 µs (19.70 µs – 29.70 µs) | 1.012 (0.990 – 1.020) | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 22.95 µs (19.20 µs – 34.40 µs) | 23.05 µs (21.80 µs – 35.70 µs) | 1.004 (0.974 – 1.019) | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 189.85 µs (177.70 µs – 285.00 µs) | 193.10 µs (176.70 µs – 252.00 µs) | 1.013 (0.991 – 1.044) | pas d'écart établi (de -0.9 à +4.4 %) |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 5.50 ms (5.10 ms – 8.50 ms) | 5.60 ms (5.30 ms – 7.50 ms) | 1.019 (0.981 – 1.069) | pas d'écart établi (de -1.9 à +6.9 %) |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 6.20 ms (6.00 ms – 9.00 ms) | 6.40 ms (6.00 ms – 8.90 ms) | 1.016 (1.000 – 1.067) | pas d'écart établi (de +0.0 à +6.7 %) |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 42.60 ms (37.10 ms – 59.30 ms) | 43.85 ms (41.00 ms – 63.40 ms) | 1.013 (1.000 – 1.042) | pas d'écart établi (de +0.0 à +4.2 %) |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 195.35 ms (183.80 ms – 264.40 ms) | 201.55 ms (187.60 ms – 240.50 ms) | 1.011 (0.985 – 1.024) | égal à 3 % près |
| — | cache de blocs après ces mesures | 44.0 Mio (44.0 Mio – 44.0 Mio) | 44.0 Mio (44.0 Mio – 44.0 Mio) | 1.00 | identique |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 382.35 µs (303.80 µs – 512.40 µs) | 379.80 µs (316.20 µs – 532.70 µs) | 0.979 (0.927 – 1.040) | pas d'écart établi (de -7.3 à +4.0 %) |
| — | transaction d'un triplet, journalisée sans synchronisation | 12.85 µs (12.10 µs – 17.60 µs) | 12.90 µs (12.10 µs – 18.00 µs) | 0.988 (0.957 – 1.016) | pas d'écart établi (de -4.3 à +1.6 %) |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 32.45 ms (30.60 ms – 44.10 ms) | 32.00 ms (30.80 ms – 43.10 ms) | 0.988 (0.960 – 1.019) | pas d'écart établi (de -4.0 à +1.9 %) |
| — | optimisation (chaque index réécrit en un seul fichier) | 267.15 ms (254.90 ms – 314.20 ms) | 265.90 ms (253.50 ms – 311.60 ms) | 0.991 (0.974 – 1.003) | égal à 3 % près |
| CD-04 | ouverture du magasin après optimisation | 247.05 µs (210.30 µs – 474.00 µs) | 248.50 µs (211.50 µs – 348.20 µs) | 0.975 (0.922 – 1.058) | pas d'écart établi (de -7.8 à +5.8 %) |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 66.0 Mio (65.0 Mio – 66.0 Mio) | 66.0 Mio (66.0 Mio – 66.0 Mio) | 1.00 | identique |

Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (23), paire par paire : 1.006 (0.988 – 1.025), dans le bruit.

Mesures porteuses d'un objectif : 11 ; dégradées de plus de 10 % : 1 ; non départagées à ce seuil : 0.

Dégradée : l'écart est établi pour ces deux exécutables, non pour le code dont ils sont faits. Une boucle courte va plus ou moins vite selon l'adresse où l'éditeur de liens range son code machine, et une modification sans rapport la déplace. Avant de conclure, reprendre la comparaison sur deux exécutables construits avec `RUSTFLAGS="-C llvm-args=-align-all-functions=6"` (bench/README.md, « Placement du code »).

## Fonctions alignées, mode mémoire

Comparaison de `rusted bench --triples 1000000`, 50 exécutions de chaque exécutable, par paires.

- avant : `rusted` de `main` (`6f56c4d`), fonctions alignées sur 64 octets
- après : `rusted` de la branche (`1fbfd41`), fonctions alignées sur 64 octets

Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec 50 paires : 96,7 %.

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 898 552 triplets/s (1 542 341 triplets/s – 2 058 058 triplets/s) | 1 893 418 triplets/s (1 579 257 triplets/s – 2 067 824 triplets/s) | 1.003 (0.991 – 1.015) | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 37 ns (35 ns – 50 ns) | 38 ns (35 ns – 50 ns) | 1.000 (0.972 – 1.024) | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 406 ns (379 ns – 474 ns) | 404 ns (378 ns – 506 ns) | 0.986 (0.963 – 1.008) | pas d'écart établi (de -3.7 à +0.8 %) |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 228 ns (210 ns – 278 ns) | 230 ns (210 ns – 324 ns) | 0.996 (0.968 – 1.028) | pas d'écart établi (de -3.2 à +2.8 %) |
| CP-04 | parcours de tous les triplets (index) | 395 635 476 triplets/s (279 618 835 triplets/s – 460 099 694 triplets/s) | 404 166 206 triplets/s (293 498 021 triplets/s – 466 517 785 triplets/s) | 1.002 (0.960 – 1.050) | pas d'écart établi (de -4.0 à +5.0 %) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 36 962 091 triplets/s (28 035 096 triplets/s – 39 757 973 triplets/s) | 36 809 771 triplets/s (27 336 829 triplets/s – 40 115 064 triplets/s) | 1.001 (0.975 – 1.020) | égal à 3 % près |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 12.30 µs (11.50 µs – 18.00 µs) | 12.30 µs (11.60 µs – 19.50 µs) | 1.000 (0.991 – 1.016) | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 15.90 µs (14.80 µs – 23.30 µs) | 16.00 µs (14.80 µs – 22.30 µs) | 1.000 (0.981 – 1.013) | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 18.60 µs (16.70 µs – 29.20 µs) | 18.70 µs (16.90 µs – 26.60 µs) | 1.009 (0.989 – 1.029) | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 136.05 µs (124.50 µs – 215.20 µs) | 140.95 µs (122.90 µs – 193.00 µs) | 1.025 (0.974 – 1.066) | pas d'écart établi (de -2.6 à +6.6 %) |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.10 ms (2.80 ms – 5.10 ms) | 3.10 ms (2.80 ms – 4.70 ms) | 1.015 (1.000 – 1.036) | pas d'écart établi (de +0.0 à +3.6 %) |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.85 ms (3.50 ms – 6.60 ms) | 3.90 ms (3.50 ms – 6.40 ms) | 1.000 (0.972 – 1.029) | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 36.70 ms (33.30 ms – 52.10 ms) | 37.15 ms (32.90 ms – 59.00 ms) | 0.996 (0.976 – 1.017) | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 161.55 ms (148.80 ms – 189.30 ms) | 164.40 ms (148.60 ms – 185.30 ms) | 1.003 (0.992 – 1.027) | égal à 3 % près |
| CP-06 | transaction d'un triplet, en mémoire | 6.20 µs (5.80 µs – 7.60 µs) | 6.40 µs (5.80 µs – 8.30 µs) | 1.000 (1.000 – 1.029) | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 631 863 triplets/s (1 358 976 triplets/s – 1 765 771 triplets/s) | 1 636 786 triplets/s (1 438 289 triplets/s – 1 783 635 triplets/s) | 0.984 (0.967 – 1.005) | pas d'écart établi (de -3.3 à +0.5 %) |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 399.75 µs (315.10 µs – 526.70 µs) | 400.50 µs (328.60 µs – 494.90 µs) | 0.999 (0.950 – 1.050) | pas d'écart établi (de -5.0 à +5.0 %) |
| — | transaction d'un triplet, journalisée sans synchronisation | 8.45 µs (7.60 µs – 11.50 µs) | 8.55 µs (7.60 µs – 10.50 µs) | 1.006 (0.979 – 1.046) | pas d'écart établi (de -2.1 à +4.6 %) |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 179.90 ms (161.90 ms – 205.90 ms) | 177.60 ms (162.30 ms – 209.40 ms) | 0.996 (0.970 – 1.022) | égal à 3 % près |
| — | écriture d'un point de contrôle | 75.20 ms (68.20 ms – 87.20 ms) | 73.65 ms (67.70 ms – 92.30 ms) | 0.989 (0.964 – 1.013) | pas d'écart établi (de -3.6 à +1.3 %) |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 155.55 ms (140.60 ms – 198.30 ms) | 154.45 ms (138.30 ms – 192.50 ms) | 0.988 (0.962 – 1.020) | pas d'écart établi (de -3.8 à +2.0 %) |

Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (21), paire par paire : 1.002 (0.994 – 1.014), dans le bruit.

Mesures porteuses d'un objectif : 8 ; dégradées de plus de 10 % : 0 ; non départagées à ce seuil : 0.

## Fonctions alignées, mode disque

Comparaison de `rusted bench --triples 1000000 --storage disk`, 50 exécutions de chaque exécutable, par paires.

- avant : `rusted` de `main` (`6f56c4d`), fonctions alignées sur 64 octets
- après : `rusted` de la branche (`1fbfd41`), fonctions alignées sur 64 octets

Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec 50 paires : 96,7 %.

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |
|---|---|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 659 690 triplets/s (521 558 triplets/s – 707 717 triplets/s) | 660 758 triplets/s (573 004 triplets/s – 707 227 triplets/s) | 0.985 (0.974 – 1.005) | égal à 3 % près |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 54.0 Mio (54.0 Mio – 54.0 Mio) | 54.0 Mio (54.0 Mio – 54.0 Mio) | 1.00 | identique |
| CD-09 | espace disque après le chargement | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 1.00 | identique |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 99.0 Mio (87.0 Mio – 118.0 Mio) | 98.5 Mio (86.0 Mio – 115.0 Mio) | 0.99 | -0.5 % |
| — | point de contrôle après le chargement | 2.00 ms (1.60 ms – 2.90 ms) | 2.00 ms (1.50 ms – 2.80 ms) | 1.000 (0.957 – 1.053) | pas d'écart établi (de -4.3 à +5.3 %) |
| CD-04 | ouverture du magasin, journal vide | 362.50 µs (327.30 µs – 559.20 µs) | 373.50 µs (325.40 µs – 716.20 µs) | 1.005 (0.971 – 1.062) | pas d'écart établi (de -2.9 à +6.2 %) |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 1.00 | identique |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 12.20 µs (11.60 µs – 14.00 µs) | 12.65 µs (11.60 µs – 14.30 µs) | 1.016 (1.000 – 1.048) | pas d'écart établi (de +0.0 à +4.8 %) |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 11.50 µs (10.80 µs – 13.90 µs) | 11.70 µs (10.70 µs – 13.50 µs) | 1.004 (1.000 – 1.035) | pas d'écart établi (de +0.0 à +3.5 %) |
| — | prise d'un instantané | 37 ns (35 ns – 49 ns) | 39 ns (35 ns – 45 ns) | 1.013 (1.000 – 1.056) | pas d'écart établi (de +0.0 à +5.6 %) |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 612 ns (559 ns – 706 ns) | 618 ns (562 ns – 766 ns) | 1.006 (0.987 – 1.039) | pas d'écart établi (de -1.3 à +3.9 %) |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 596 ns (529 ns – 821 ns) | 595 ns (542 ns – 800 ns) | 0.992 (0.947 – 1.035) | pas d'écart établi (de -5.3 à +3.5 %) |
| CD-07 | parcours de tous les triplets (index) | 147 138 997 triplets/s (92 722 713 triplets/s – 163 577 318 triplets/s) | 149 306 421 triplets/s (80 720 681 triplets/s – 163 687 821 triplets/s) | 1.008 (0.962 – 1.054) | pas d'écart établi (de -3.8 à +5.4 %) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 32 051 865 triplets/s (25 632 750 triplets/s – 35 965 634 triplets/s) | 32 574 928 triplets/s (20 804 827 triplets/s – 36 514 956 triplets/s) | 0.984 (0.956 – 1.018) | pas d'écart établi (de -4.4 à +1.8 %) |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 15.10 µs (13.80 µs – 20.80 µs) | 15.15 µs (14.00 µs – 23.10 µs) | 1.004 (0.986 – 1.022) | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 21.90 µs (20.10 µs – 29.40 µs) | 22.50 µs (19.90 µs – 34.40 µs) | 1.014 (0.995 – 1.032) | pas d'écart établi (de -0.5 à +3.2 %) |
| — | chemin :knows/:knows/:knows depuis une personne | 24.40 µs (22.30 µs – 35.00 µs) | 25.30 µs (22.20 µs – 35.70 µs) | 1.012 (0.987 – 1.061) | pas d'écart établi (de -1.3 à +6.1 %) |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 201.15 µs (184.60 µs – 242.90 µs) | 206.65 µs (183.90 µs – 274.90 µs) | 1.028 (1.006 – 1.062) | moins bon de 2.8 % (de +0.6 à +6.2 %) |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 5.60 ms (5.30 ms – 6.50 ms) | 5.90 ms (5.30 ms – 8.00 ms) | 1.036 (1.016 – 1.074) | moins bon de 3.6 % (de +1.6 à +7.4 %) |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 6.40 ms (6.00 ms – 7.80 ms) | 6.75 ms (6.00 ms – 8.00 ms) | 1.039 (1.015 – 1.092) | moins bon de 3.9 % (de +1.5 à +9.2 %) |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 44.90 ms (41.00 ms – 52.20 ms) | 45.40 ms (41.10 ms – 64.20 ms) | 1.022 (0.991 – 1.048) | pas d'écart établi (de -0.9 à +4.8 %) |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 207.60 ms (193.90 ms – 237.30 ms) | 207.15 ms (193.70 ms – 282.80 ms) | 1.011 (0.989 – 1.029) | égal à 3 % près |
| — | cache de blocs après ces mesures | 44.0 Mio (44.0 Mio – 44.0 Mio) | 44.0 Mio (44.0 Mio – 44.0 Mio) | 1.00 | identique |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 403.65 µs (318.20 µs – 570.60 µs) | 420.95 µs (329.20 µs – 676.70 µs) | 1.002 (0.949 – 1.062) | pas d'écart établi (de -5.1 à +6.2 %) |
| — | transaction d'un triplet, journalisée sans synchronisation | 13.60 µs (12.30 µs – 17.90 µs) | 13.60 µs (12.40 µs – 18.80 µs) | 1.008 (0.992 – 1.031) | pas d'écart établi (de -0.8 à +3.1 %) |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 34.40 ms (31.80 ms – 45.00 ms) | 35.30 ms (31.80 ms – 44.50 ms) | 1.033 (0.989 – 1.062) | pas d'écart établi (de -1.1 à +6.2 %) |
| — | optimisation (chaque index réécrit en un seul fichier) | 275.50 ms (260.50 ms – 350.20 ms) | 277.40 ms (256.30 ms – 406.00 ms) | 0.998 (0.978 – 1.033) | pas d'écart établi (de -2.2 à +3.3 %) |
| CD-04 | ouverture du magasin après optimisation | 257.30 µs (212.60 µs – 636.10 µs) | 251.45 µs (210.70 µs – 372.90 µs) | 0.994 (0.922 – 1.052) | pas d'écart établi (de -7.8 à +5.2 %) |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 66.0 Mio (66.0 Mio – 66.0 Mio) | 66.0 Mio (65.0 Mio – 66.0 Mio) | 1.00 | identique |

Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (23), paire par paire : 1.006 (0.995 – 1.039), dans le bruit.

Mesures porteuses d'un objectif : 11 ; dégradées de plus de 10 % : 0 ; non départagées à ce seuil : 0.
