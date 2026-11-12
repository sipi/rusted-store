Comparaison de `rusted bench --triples 1000000`, 15 exécutions de chaque exécutable, tour à tour.

- avant : `/tmp/base/target/release/rusted`
- après : `./target/release/rusted`

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 2 088 046 triplets/s (2 049 698 triplets/s – 2 158 905 triplets/s) | 2 032 756 triplets/s (1 895 556 triplets/s – 2 115 040 triplets/s) | 0.97 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 87.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 87.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 36 ns (35 ns – 37 ns) | 35 ns (35 ns – 37 ns) | 0.97 | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 374 ns (363 ns – 466 ns) | 383 ns (374 ns – 415 ns) | 1.02 | égal à 3 % près |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 204 ns (177 ns – 256 ns) | 207 ns (182 ns – 231 ns) | 1.01 | égal à 3 % près |
| CP-04 | parcours de tous les triplets (index) | 453 198 014 triplets/s (321 809 548 triplets/s – 469 158 681 triplets/s) | 442 518 016 triplets/s (405 496 916 triplets/s – 466 769 512 triplets/s) | 0.98 | égal à 3 % près |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 38 775 217 triplets/s (35 279 448 triplets/s – 40 525 793 triplets/s) | 39 253 869 triplets/s (36 083 686 triplets/s – 40 149 568 triplets/s) | 1.01 | égal à 3 % près |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 10.90 µs (10.70 µs – 16.10 µs) | 10.80 µs (10.60 µs – 12.10 µs) | 0.99 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 13.50 µs (13.20 µs – 20.10 µs) | 13.70 µs (13.20 µs – 17.90 µs) | 1.01 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 16.40 µs (15.90 µs – 26.60 µs) | 16.90 µs (16.50 µs – 19.80 µs) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 118.40 µs (113.40 µs – 179.00 µs) | 121.80 µs (115.60 µs – 139.20 µs) | 1.03 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 2.90 ms (2.80 ms – 4.70 ms) | 2.90 ms (2.80 ms – 3.40 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.60 ms (3.50 ms – 5.60 ms) | 3.60 ms (3.50 ms – 3.90 ms) | 1.00 | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 33.30 ms (31.70 ms – 61.30 ms) | 33.50 ms (32.90 ms – 35.60 ms) | 1.01 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 144.90 ms (140.30 ms – 152.30 ms) | 149.60 ms (147.90 ms – 168.50 ms) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| CP-06 | transaction d'un triplet, en mémoire | 5.70 µs (5.60 µs – 6.20 µs) | 5.80 µs (5.70 µs – 6.00 µs) | 1.02 | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 786 662 triplets/s (1 601 778 triplets/s – 1 894 606 triplets/s) | 1 803 140 triplets/s (1 670 765 triplets/s – 1 881 691 triplets/s) | 1.01 | égal à 3 % près |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 371.20 µs (341.90 µs – 428.40 µs) | 377.60 µs (337.50 µs – 450.90 µs) | 1.02 | égal à 3 % près |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.40 µs (7.30 µs – 7.70 µs) | 7.60 µs (7.40 µs – 8.70 µs) | 1.03 | égal à 3 % près |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 149.80 ms (138.20 ms – 163.90 ms) | 157.10 ms (148.40 ms – 236.40 ms) | 1.05 | moins bon de 5 % (étendues recouvrantes) |
| — | écriture d'un point de contrôle | 69.00 ms (64.70 ms – 76.80 ms) | 74.00 ms (69.10 ms – 94.40 ms) | 1.07 | moins bon de 7 % (étendues recouvrantes) |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 149.60 ms (138.90 ms – 182.80 ms) | 138.70 ms (133.60 ms – 182.30 ms) | 0.93 | meilleur de 7 % |

Plus forte dégradation d'une mesure porteuse d'un objectif : 2.7 % (seuil : 10 %).
