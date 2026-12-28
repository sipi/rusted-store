# Sans inférence : avant et après la tenue à jour des triplets déduits

Sortie de `python3 bench/compare_bench.py <rusted de main> <rusted de la branche> --runs 9` : les deux
exécutables — celui de `main` avant cette étape (`fd00608`) et celui de la branche — passent tour à tour
`rusted bench --triples 1000000`, sans inférence. Machine : 2 cœurs virtuels, 3,8 Gio de mémoire. Les valeurs
absolues diffèrent de celles de [`sans-inference.md`](sans-inference.md), relevées un autre jour sur une
machine partagée : seule la comparaison des deux exécutables, lancés tour à tour, a un sens.

Comparaison de `rusted bench --triples 1000000`, 9 exécutions de chaque exécutable, tour à tour.

- avant : `rusted` de `main` (`fd00608`)
- après : `rusted` de la branche

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 559 303 triplets/s (1 479 465 triplets/s – 1 648 766 triplets/s) | 1 565 469 triplets/s (1 466 176 triplets/s – 1 605 525 triplets/s) | 1.00 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 88.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 0.99 | -1.1 % |
| CP-05 | prise d'un instantané | 38 ns (35 ns – 42 ns) | 36 ns (35 ns – 39 ns) | 0.95 | meilleur de 5 % |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 653 ns (514 ns – 711 ns) | 620 ns (557 ns – 673 ns) | 0.95 | meilleur de 5 % |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 347 ns (292 ns – 427 ns) | 347 ns (282 ns – 369 ns) | 1.00 | égal à 3 % près |
| CP-04 | parcours de tous les triplets (index) | 255 372 788 triplets/s (235 874 758 triplets/s – 270 503 049 triplets/s) | 275 402 280 triplets/s (246 568 506 triplets/s – 283 954 095 triplets/s) | 1.08 | meilleur de 7 % |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 32 172 015 triplets/s (27 009 447 triplets/s – 33 643 128 triplets/s) | 32 731 703 triplets/s (29 705 515 triplets/s – 34 395 572 triplets/s) | 1.02 | égal à 3 % près |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14.00 µs (13.80 µs – 14.40 µs) | 14.00 µs (13.90 µs – 14.80 µs) | 1.00 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 18.50 µs (18.20 µs – 19.50 µs) | 18.80 µs (18.40 µs – 19.50 µs) | 1.02 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 25.10 µs (24.10 µs – 29.20 µs) | 23.60 µs (23.20 µs – 26.60 µs) | 0.94 | meilleur de 6 % |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 184.40 µs (177.90 µs – 195.80 µs) | 189.00 µs (177.50 µs – 201.90 µs) | 1.02 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.50 ms (3.50 ms – 7.80 ms) | 3.50 ms (3.40 ms – 4.10 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 5.00 ms (4.80 ms – 6.30 ms) | 4.70 ms (4.60 ms – 5.80 ms) | 0.94 | meilleur de 6 % |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 41.60 ms (41.10 ms – 46.50 ms) | 41.00 ms (40.10 ms – 47.20 ms) | 0.99 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 250.30 ms (240.80 ms – 281.30 ms) | 256.40 ms (219.60 ms – 297.50 ms) | 1.02 | égal à 3 % près |
| CP-06 | transaction d'un triplet, en mémoire | 6.30 µs (6.10 µs – 7.40 µs) | 6.20 µs (6.10 µs – 6.70 µs) | 0.98 | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 283 281 triplets/s (1 114 625 triplets/s – 1 398 312 triplets/s) | 1 351 423 triplets/s (1 239 867 triplets/s – 1 372 918 triplets/s) | 1.05 | meilleur de 5 % |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 460.50 µs (426.40 µs – 665.90 µs) | 471.50 µs (396.60 µs – 522.10 µs) | 1.02 | égal à 3 % près |
| — | transaction d'un triplet, journalisée sans synchronisation | 8.60 µs (8.20 µs – 10.60 µs) | 8.70 µs (8.40 µs – 11.50 µs) | 1.01 | égal à 3 % près |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 180.80 ms (168.60 ms – 200.70 ms) | 179.70 ms (172.40 ms – 213.90 ms) | 0.99 | égal à 3 % près |
| — | écriture d'un point de contrôle | 81.30 ms (76.10 ms – 102.20 ms) | 80.80 ms (76.40 ms – 90.40 ms) | 0.99 | égal à 3 % près |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 155.20 ms (144.10 ms – 163.60 ms) | 159.80 ms (151.10 ms – 188.40 ms) | 1.03 | égal à 3 % près |

Plus forte dégradation d'une mesure porteuse d'un objectif : 3.0 % (seuil : 10 %).
