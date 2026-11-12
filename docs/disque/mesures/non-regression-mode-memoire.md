> **Note écrite à la main.** Série faite sur l'exécutable final de la branche, face à
> l'exécutable de `main` (`0e5cf02`, avant le chantier du mode disque). Le tableau est la sortie de
> `bench/compare_bench.py`, sans retouche ; **son verdict est négatif** pour une mesure, le parcours de
> l'index (CP-04) : médiane inférieure de 13 % (15 % selon le calcul de l'outil, qui rapporte l'écart à la
> valeur d'après), au-delà du seuil de 10 %, avec des étendues qui se recouvrent. Les sept autres mesures
> porteuses d'un objectif sont à 3 % près ou meilleures. La section qui suit le tableau reprend CP-04 sur
> une série plus longue.

Comparaison de `rusted bench --triples 1000000`, 15 exécutions de chaque exécutable, tour à tour.

- avant : `/tmp/base/target/release/rusted`
- après : `./target/release/rusted`

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 2 081 864 triplets/s (1 974 901 triplets/s – 2 308 389 triplets/s) | 2 039 984 triplets/s (1 812 403 triplets/s – 2 326 073 triplets/s) | 0.98 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 87.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 33 ns (30 ns – 42 ns) | 34 ns (31 ns – 44 ns) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 371 ns (345 ns – 432 ns) | 379 ns (356 ns – 488 ns) | 1.02 | égal à 3 % près |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 218 ns (192 ns – 281 ns) | 210 ns (196 ns – 282 ns) | 0.96 | meilleur de 4 % |
| CP-04 | parcours de tous les triplets (index) | 462 374 506 triplets/s (257 863 349 triplets/s – 488 808 724 triplets/s) | 400 782 970 triplets/s (302 488 848 triplets/s – 464 578 448 triplets/s) | 0.87 | **moins bon de 15 % (étendues recouvrantes)** |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 39 886 641 triplets/s (28 304 250 triplets/s – 46 154 717 triplets/s) | 39 958 727 triplets/s (30 720 134 triplets/s – 46 198 665 triplets/s) | 1.00 | égal à 3 % près |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 11.00 µs (9.30 µs – 11.40 µs) | 10.90 µs (9.80 µs – 14.40 µs) | 0.99 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 14.10 µs (11.50 µs – 14.60 µs) | 14.10 µs (12.40 µs – 15.90 µs) | 1.00 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 17.00 µs (14.20 µs – 17.80 µs) | 17.20 µs (14.30 µs – 20.00 µs) | 1.01 | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 123.00 µs (103.30 µs – 134.10 µs) | 122.70 µs (107.60 µs – 140.10 µs) | 1.00 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 2.90 ms (2.40 ms – 3.80 ms) | 2.90 ms (2.40 ms – 3.50 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.60 ms (3.00 ms – 4.30 ms) | 3.70 ms (3.20 ms – 4.80 ms) | 1.03 | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 33.00 ms (28.80 ms – 37.90 ms) | 33.10 ms (28.40 ms – 39.00 ms) | 1.00 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 148.30 ms (127.90 ms – 152.10 ms) | 146.60 ms (136.90 ms – 163.20 ms) | 0.99 | égal à 3 % près |
| CP-06 | transaction d'un triplet, en mémoire | 5.70 µs (4.80 µs – 6.00 µs) | 5.70 µs (4.90 µs – 6.10 µs) | 1.00 | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 810 929 triplets/s (1 580 322 triplets/s – 2 108 654 triplets/s) | 1 890 873 triplets/s (1 630 834 triplets/s – 2 017 443 triplets/s) | 1.04 | meilleur de 4 % |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 354.80 µs (284.20 µs – 426.00 µs) | 354.90 µs (321.30 µs – 423.70 µs) | 1.00 | égal à 3 % près |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.20 µs (6.20 µs – 7.90 µs) | 7.60 µs (6.50 µs – 8.20 µs) | 1.06 | moins bon de 6 % (étendues recouvrantes) |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 156.70 ms (132.70 ms – 180.30 ms) | 161.50 ms (147.40 ms – 186.80 ms) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| — | écriture d'un point de contrôle | 64.30 ms (58.30 ms – 110.60 ms) | 66.40 ms (60.10 ms – 75.10 ms) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 147.30 ms (134.80 ms – 206.70 ms) | 140.40 ms (122.60 ms – 157.30 ms) | 0.95 | meilleur de 5 % |

Plus forte dégradation d'une mesure porteuse d'un objectif : 15.4 % (seuil : 10 %).

## Parcours de l'index (CP-04) : 100 exécutions alternées

CP-04 est relevé une seule fois par exécution de `rusted bench` : un parcours d'un million de clés, 2,3 ms.
Sur cette machine, la valeur se partage entre deux régimes, autour de 410 et de 480 millions de triplets par
seconde, pour l'un et l'autre exécutable ; la médiane d'une série courte tombe entre les deux et change
beaucoup d'une série à l'autre. La cause de ces deux régimes n'a pas été établie ; la randomisation de l'espace
d'adressage n'est pas en cause, la dispersion subsistant quand elle est désactivée (cinq exécutions pour
chacun de huit décalages de la pile).

Série de 100 exécutions de chaque exécutable, tour à tour, de `rusted bench --triples 1000000 --quick`
(millions de triplets par seconde) :

| | Avant (`main`) | Après (branche) | Après / avant |
|---|---:|---:|---:|
| Premier quartile | 414 | 399 | 0,96 |
| Médiane | 458 | 425 | 0,93 |
| Troisième quartile | 488 | 478 | 0,98 |
| Moyenne | 452 | 433 | 0,96 |
| Étendue | 278 – 553 | 202 – 519 | |

Répartition des 100 valeurs, par classes de 20 millions :

| Classe | < 380 | 380–400 | 400–420 | 420–440 | 440–460 | 460–480 | 480–500 | 500–520 | ≥ 520 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| Avant | 5 | 5 | 23 | 7 | 10 | 17 | 19 | 3 | 11 |
| Après | 6 | 19 | 18 | 12 | 7 | 16 | 16 | 6 | 0 |

Rapport des médianes : 0,93 ; intervalle à 95 % par rééchantillonnage : 0,90 à 1,00.

Les autres séries, toutes face au même exécutable de `main` :

| Exécutable mesuré | Exécutions | CP-04, après / avant (médianes) |
|---|---:|---:|
| `c1099a9` (première publication de ce fichier) | 15 | 0,98 |
| `8db738a` | 40 | 0,93 |
| final | 15 (tableau ci-dessus) | 0,87 |
| final | 40 | 0,91 |
| final | 100 (ci-dessus) | 0,93 |

Entre `c1099a9` et l'exécutable final, le code du parcours n'a pas changé. Dans l'exécutable de `main` comme
dans celui de la branche, la boucle mesurée appelle la même fonction `QuadScan::next`, hors ligne ; la boucle
et le chemin d'un niveau unique en mémoire se composent des mêmes instructions, aux décalages de champs et à la
forme de deux comparaisons près (désassemblage des deux exécutables). L'écart ne vient donc pas d'un travail
supplémentaire par clé ; restent la place du code dans l'exécutable et la dispersion de la mesure, sans que
la part de chacune ait été établie. Au niveau d'une requête, `SELECT (COUNT(*)) { ?s ?p ?o }` est à 1,00 dans le
tableau.

Ce qu'il faut en retenir : le parcours brut de l'index en mode mémoire est mesuré de 2 à 7 % plus lent sur la
série longue (4 % en moyenne), et une série de 15 exécutions peut afficher jusqu'à 13 %. L'affirmation « à 3 %
près » de la première publication ne vaut pas pour cette mesure.
