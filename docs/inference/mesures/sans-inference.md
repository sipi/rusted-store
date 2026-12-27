# Sans inférence : avant et après le chantier

Sortie de `python3 bench/compare_bench.py <rusted de main> <rusted de la branche> --runs 9` : les deux
exécutables — celui de `main` avant le chantier (`caaf533`) et celui de la branche — passent tour à tour
`rusted bench --triples 1000000`, sans inférence. Machine : 2 cœurs virtuels, 3,8 Gio de mémoire.

Comparaison de `rusted bench --triples 1000000`, 9 exécutions de chaque exécutable, tour à tour.

- avant : `rusted de main (caaf533)`
- après : `rusted` de la branche

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 918 426 triplets/s (1 687 066 triplets/s – 2 241 615 triplets/s) | 1 892 593 triplets/s (1 675 779 triplets/s – 2 196 628 triplets/s) | 0.99 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 31 ns (26 ns – 33 ns) | 31 ns (26 ns – 33 ns) | 1.00 | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 518 ns (418 ns – 538 ns) | 501 ns (433 ns – 538 ns) | 0.97 | meilleur de 3 % |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 255 ns (215 ns – 274 ns) | 255 ns (226 ns – 266 ns) | 1.00 | égal à 3 % près |
| CP-04 | parcours de tous les triplets (index) | 359 665 137 triplets/s (302 505 227 triplets/s – 434 216 240 triplets/s) | 369 834 932 triplets/s (321 181 434 triplets/s – 460 390 743 triplets/s) | 1.03 | égal à 3 % près |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 38 958 253 triplets/s (35 022 829 triplets/s – 49 187 008 triplets/s) | 40 634 168 triplets/s (38 217 733 triplets/s – 49 270 923 triplets/s) | 1.04 | meilleur de 4 % |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 10.70 µs (8.60 µs – 14.60 µs) | 11.00 µs (9.00 µs – 11.40 µs) | 1.03 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 14.80 µs (11.80 µs – 18.90 µs) | 15.00 µs (12.00 µs – 15.70 µs) | 1.01 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 17.90 µs (14.50 µs – 32.80 µs) | 18.60 µs (15.20 µs – 19.90 µs) | 1.04 | moins bon de 4 % (étendues recouvrantes) |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 143.30 µs (109.20 µs – 187.20 µs) | 133.20 µs (105.40 µs – 143.80 µs) | 0.93 | meilleur de 7 % |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.10 ms (2.40 ms – 3.80 ms) | 2.90 ms (2.40 ms – 3.50 ms) | 0.94 | meilleur de 6 % |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.90 ms (3.00 ms – 4.60 ms) | 3.70 ms (3.10 ms – 4.50 ms) | 0.95 | meilleur de 5 % |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 32.90 ms (25.70 ms – 36.40 ms) | 32.40 ms (26.60 ms – 37.90 ms) | 0.98 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 204.90 ms (163.60 ms – 211.10 ms) | 206.10 ms (159.20 ms – 227.20 ms) | 1.01 | égal à 3 % près |
| CP-06 | transaction d'un triplet, en mémoire | 5.70 µs (4.70 µs – 6.30 µs) | 5.70 µs (4.70 µs – 6.40 µs) | 1.00 | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 689 265 triplets/s (1 596 155 triplets/s – 1 920 121 triplets/s) | 1 721 465 triplets/s (1 643 995 triplets/s – 2 030 742 triplets/s) | 1.02 | égal à 3 % près |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 361.20 µs (319.80 µs – 466.10 µs) | 396.50 µs (311.20 µs – 506.70 µs) | 1.10 | moins bon de 10 % (étendues recouvrantes) |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.30 µs (5.90 µs – 8.50 µs) | 7.30 µs (6.00 µs – 8.10 µs) | 1.00 | égal à 3 % près |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 168.70 ms (159.70 ms – 192.00 ms) | 161.60 ms (156.80 ms – 183.40 ms) | 0.96 | meilleur de 4 % |
| — | écriture d'un point de contrôle | 77.80 ms (71.50 ms – 87.30 ms) | 79.00 ms (73.20 ms – 92.10 ms) | 1.02 | égal à 3 % près |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 155.30 ms (140.30 ms – 174.80 ms) | 148.80 ms (121.70 ms – 173.10 ms) | 0.96 | meilleur de 4 % |

Plus forte dégradation d'une mesure porteuse d'un objectif : 2.8 % (seuil : 10 %).
