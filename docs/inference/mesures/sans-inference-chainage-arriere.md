# Sans inférence : avant et après le chaînage arrière

Sorties de `python3 bench/compare_bench.py <rusted de main> <rusted de la branche> --runs 30` : les deux
exécutables — celui de `main` avant la troisième étape de la version optimisée (`c777453`) et celui de la
branche — passent `rusted bench --triples 1000000`, sans inférence, par paires, l'un juste après l'autre,
l'ordre alternant d'une paire à l'autre. Machine : 2 cœurs virtuels, 3,8 Gio de mémoire. Seule la
comparaison des deux exécutables a un sens : les valeurs absolues diffèrent d'une heure à l'autre sur cette
machine partagée.

Cette étape n'ajoute au chemin d'une requête sans inférence aucune instruction : la recherche de preuves est
derrière la vue d'un graphe, qui n'existe que sous un régime ; le stockage ne gagne qu'une méthode de
lecture, que rien n'appelle sans inférence.

| Comparaison, 30 paires | Mesures porteuses d'un objectif | Dégradées de plus de 10 % | Non départagées | Écart d'ensemble | Code de retour |
|---|---:|---:|---:|---|---:|
| Mode mémoire | 8 | 0 | 0 | 0,986 (0,967 – 1,009) : dans le bruit | 0 |
| Mode disque | 11 | 0 | 0 | 1,001 (0,983 – 1,021) : dans le bruit | 0 |

Aucune mesure n'est déclarée dégradée. Deux sont déclarées moins bonnes, en mode disque, toutes deux sous
le seuil : le chargement (CD-08), de 1,4 % (de +0,4 à +3,8 %), et la recherche du premier triplet d'un
sujet, cache établi, de 4,1 % (de +2,3 à +7,4 %) — une mesure de 700 nanosecondes, que rien de cette étape
ne touche, et dont l'écart est de l'ordre de ceux que le seul placement du code produit sur cette machine
([`sans-inference-consolidation.md`](sans-inference-consolidation.md)) ; elle n'a pas été reprise à
fonctions alignées. Une est déclarée meilleure, en mode mémoire : une jointure, de 2,3 %.

## Mode mémoire

Comparaison de `rusted bench --triples 1000000 --storage memory`, 30 exécutions de chaque exécutable, par paires.

- avant : l'exécutable de `main` avant cette étape (`c777453`)
- après : l'exécutable de cette étape

Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec 30 paires : 95,7 %.

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 454 506 triplets/s (1 285 652 triplets/s – 1 624 941 triplets/s) | 1 491 156 triplets/s (1 262 885 triplets/s – 1 652 587 triplets/s) | 0.987 (0.940 – 1.033) | pas d'écart établi (de -6.0 à +3.3 %) |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 88.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.01 | +1.1 % |
| CP-05 | prise d'un instantané | 38 ns (34 ns – 44 ns) | 37 ns (34 ns – 49 ns) | 1.013 (0.949 – 1.057) | pas d'écart établi (de -5.1 à +5.7 %) |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 696 ns (614 ns – 850 ns) | 694 ns (587 ns – 840 ns) | 0.969 (0.937 – 1.010) | pas d'écart établi (de -6.3 à +1.0 %) |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 386 ns (323 ns – 492 ns) | 390 ns (342 ns – 482 ns) | 1.012 (0.966 – 1.055) | pas d'écart établi (de -3.4 à +5.5 %) |
| CP-04 | parcours de tous les triplets (index) | 239 090 806 triplets/s (161 309 237 triplets/s – 262 648 012 triplets/s) | 245 406 120 triplets/s (153 533 324 triplets/s – 261 053 120 triplets/s) | 0.979 (0.914 – 1.020) | pas d'écart établi (de -8.6 à +2.0 %) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 31 148 820 triplets/s (20 007 485 triplets/s – 34 414 695 triplets/s) | 32 596 832 triplets/s (22 957 195 triplets/s – 34 406 199 triplets/s) | 0.967 (0.900 – 1.000) | pas d'écart établi (de -10.0 à +0.0 %) |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14.30 µs (14.00 µs – 21.20 µs) | 14.30 µs (13.90 µs – 21.90 µs) | 0.993 (0.986 – 1.000) | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 19.15 µs (18.50 µs – 23.70 µs) | 18.65 µs (18.10 µs – 28.60 µs) | 0.977 (0.964 – 0.979) | meilleur de 2.3 % (de -3.6 à -2.1 %) |
| — | chemin :knows/:knows/:knows depuis une personne | 23.85 µs (22.70 µs – 34.90 µs) | 23.80 µs (22.40 µs – 36.30 µs) | 1.002 (0.987 – 1.017) | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 199.60 µs (179.90 µs – 258.10 µs) | 200.30 µs (184.20 µs – 294.80 µs) | 0.989 (0.965 – 1.015) | pas d'écart établi (de -3.5 à +1.5 %) |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.60 ms (3.40 ms – 6.30 ms) | 3.50 ms (3.40 ms – 7.20 ms) | 1.000 (0.971 – 1.000) | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 4.90 ms (4.60 ms – 7.00 ms) | 4.80 ms (4.60 ms – 8.00 ms) | 0.979 (0.939 – 1.000) | pas d'écart établi (de -6.1 à +0.0 %) |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 41.25 ms (40.20 ms – 50.60 ms) | 41.85 ms (40.70 ms – 75.20 ms) | 1.014 (0.978 – 1.030) | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 279.30 ms (242.30 ms – 372.90 ms) | 276.60 ms (248.80 ms – 357.90 ms) | 0.980 (0.944 – 1.024) | pas d'écart établi (de -5.6 à +2.4 %) |
| CP-06 | transaction d'un triplet, en mémoire | 6.40 µs (6.10 µs – 7.80 µs) | 6.40 µs (6.10 µs – 8.20 µs) | 1.000 (0.955 – 1.045) | pas d'écart établi (de -4.5 à +4.5 %) |
| — | chargement N-Triples dans un magasin durable | 1 248 263 triplets/s (1 069 894 triplets/s – 1 396 449 triplets/s) | 1 285 090 triplets/s (1 125 088 triplets/s – 1 396 046 triplets/s) | 1.003 (0.946 – 1.033) | pas d'écart établi (de -5.4 à +3.3 %) |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 489.65 µs (419.00 µs – 636.50 µs) | 487.90 µs (412.00 µs – 673.90 µs) | 1.019 (0.912 – 1.109) | pas d'écart établi (de -8.8 à +10.9 %) |
| — | transaction d'un triplet, journalisée sans synchronisation | 8.60 µs (8.20 µs – 13.70 µs) | 9.20 µs (8.30 µs – 10.50 µs) | 1.023 (1.000 – 1.093) | pas d'écart établi (de +0.0 à +9.3 %) |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 184.50 ms (169.50 ms – 202.60 ms) | 189.35 ms (170.90 ms – 242.10 ms) | 1.037 (0.999 – 1.103) | pas d'écart établi (de -0.1 à +10.3 %) |
| — | écriture d'un point de contrôle | 86.20 ms (77.10 ms – 107.90 ms) | 85.55 ms (79.00 ms – 108.40 ms) | 1.008 (0.991 – 1.043) | pas d'écart établi (de -0.9 à +4.3 %) |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 168.45 ms (151.60 ms – 216.50 ms) | 170.15 ms (149.60 ms – 211.90 ms) | 1.018 (0.982 – 1.072) | pas d'écart établi (de -1.8 à +7.2 %) |

Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (21), paire par paire : 0.986 (0.967 – 1.009), dans le bruit.

Mesures porteuses d'un objectif : 8 ; dégradées de plus de 10 % : 0 ; non départagées à ce seuil : 0.

## Mode disque

Comparaison de `rusted bench --triples 1000000 --storage disk`, 30 exécutions de chaque exécutable, par paires.

- avant : l'exécutable de `main` avant cette étape (`c777453`)
- après : l'exécutable de cette étape

Coût après / avant : temps après sur temps avant, paire par paire (un débit est ramené à un temps) ; médiane de ces rapports, et son intervalle de confiance par statistiques d'ordre — niveau atteint avec 30 paires : 95,7 %.

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Coût après / avant (intervalle à 95 %) | Verdict |
|---|---|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 602 324 triplets/s (544 328 triplets/s – 626 529 triplets/s) | 585 820 triplets/s (545 938 triplets/s – 627 233 triplets/s) | 1.014 (1.004 – 1.038) | moins bon de 1.4 % (de +0.4 à +3.8 %) |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 54.0 Mio (54.0 Mio – 54.0 Mio) | 54.0 Mio (54.0 Mio – 54.0 Mio) | 1.00 | identique |
| CD-09 | espace disque après le chargement | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 1.00 | identique |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 102.5 Mio (90.0 Mio – 118.0 Mio) | 101.0 Mio (91.0 Mio – 118.0 Mio) | 0.99 | -1.5 % |
| — | point de contrôle après le chargement | 2.20 ms (1.60 ms – 2.80 ms) | 2.20 ms (1.90 ms – 3.30 ms) | 1.048 (1.000 – 1.091) | pas d'écart établi (de +0.0 à +9.1 %) |
| CD-04 | ouverture du magasin, journal vide | 360.65 µs (320.20 µs – 617.00 µs) | 364.65 µs (304.20 µs – 592.40 µs) | 0.996 (0.920 – 1.036) | pas d'écart établi (de -8.0 à +3.6 %) |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 1.00 | identique |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 11.50 µs (11.10 µs – 12.90 µs) | 11.50 µs (11.20 µs – 12.80 µs) | 1.013 (0.991 – 1.034) | pas d'écart établi (de -0.9 à +3.4 %) |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 11.00 µs (10.50 µs – 14.20 µs) | 10.90 µs (10.60 µs – 13.30 µs) | 0.991 (0.982 – 1.019) | égal à 3 % près |
| — | prise d'un instantané | 37 ns (35 ns – 42 ns) | 37 ns (35 ns – 43 ns) | 1.000 (0.974 – 1.028) | égal à 3 % près |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 691 ns (637 ns – 763 ns) | 720 ns (649 ns – 922 ns) | 1.041 (1.023 – 1.074) | moins bon de 4.1 % (de +2.3 à +7.4 %) |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 703 ns (656 ns – 879 ns) | 714 ns (667 ns – 841 ns) | 1.014 (0.989 – 1.035) | pas d'écart établi (de -1.1 à +3.5 %) |
| CD-07 | parcours de tous les triplets (index) | 115 038 384 triplets/s (76 495 017 triplets/s – 119 078 509 triplets/s) | 113 196 170 triplets/s (91 751 049 triplets/s – 118 990 971 triplets/s) | 1.027 (0.994 – 1.049) | pas d'écart établi (de -0.6 à +4.9 %) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 28 929 804 triplets/s (22 859 803 triplets/s – 29 949 061 triplets/s) | 28 487 694 triplets/s (24 972 119 triplets/s – 29 709 502 triplets/s) | 1.012 (0.997 – 1.027) | égal à 3 % près |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 16.70 µs (16.20 µs – 27.20 µs) | 16.80 µs (16.30 µs – 18.60 µs) | 1.006 (0.988 – 1.018) | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 24.30 µs (23.70 µs – 25.20 µs) | 24.40 µs (23.60 µs – 26.60 µs) | 1.002 (0.992 – 1.016) | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 28.30 µs (27.40 µs – 29.90 µs) | 28.60 µs (27.10 µs – 44.10 µs) | 1.003 (0.982 – 1.029) | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 229.10 µs (214.80 µs – 299.70 µs) | 228.60 µs (213.20 µs – 274.60 µs) | 0.992 (0.965 – 1.037) | pas d'écart établi (de -3.5 à +3.7 %) |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 6.10 ms (6.00 ms – 7.80 ms) | 6.10 ms (5.90 ms – 7.10 ms) | 1.000 (0.984 – 1.033) | pas d'écart établi (de -1.6 à +3.3 %) |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 7.35 ms (7.10 ms – 10.80 ms) | 7.35 ms (7.10 ms – 9.70 ms) | 0.993 (0.973 – 1.014) | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 51.45 ms (50.00 ms – 63.10 ms) | 51.80 ms (50.10 ms – 59.70 ms) | 1.010 (0.971 – 1.043) | pas d'écart établi (de -2.9 à +4.3 %) |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 244.55 ms (226.30 ms – 262.00 ms) | 243.50 ms (223.90 ms – 266.40 ms) | 0.995 (0.973 – 1.011) | égal à 3 % près |
| — | cache de blocs après ces mesures | 44.0 Mio (44.0 Mio – 44.0 Mio) | 44.0 Mio (44.0 Mio – 44.0 Mio) | 1.00 | identique |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 470.35 µs (409.70 µs – 651.90 µs) | 461.10 µs (394.60 µs – 584.50 µs) | 0.963 (0.870 – 1.037) | pas d'écart établi (de -13.0 à +3.7 %) |
| — | transaction d'un triplet, journalisée sans synchronisation | 14.45 µs (13.70 µs – 21.50 µs) | 14.20 µs (13.40 µs – 16.50 µs) | 0.990 (0.972 – 1.007) | égal à 3 % près |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 34.40 ms (33.30 ms – 52.30 ms) | 34.60 ms (33.50 ms – 42.30 ms) | 1.012 (0.988 – 1.030) | égal à 3 % près |
| — | optimisation (chaque index réécrit en un seul fichier) | 271.80 ms (258.40 ms – 360.40 ms) | 268.60 ms (257.70 ms – 338.00 ms) | 0.987 (0.968 – 1.008) | pas d'écart établi (de -3.2 à +0.8 %) |
| CD-04 | ouverture du magasin après optimisation | 332.60 µs (286.60 µs – 410.90 µs) | 325.05 µs (285.50 µs – 460.60 µs) | 0.978 (0.937 – 1.055) | pas d'écart établi (de -6.3 à +5.5 %) |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 66.0 Mio (65.0 Mio – 66.0 Mio) | 66.0 Mio (66.0 Mio – 66.0 Mio) | 1.00 | identique |

Écart d'ensemble — moyenne géométrique des rapports de coût des mesures de temps (23), paire par paire : 1.001 (0.983 – 1.021), dans le bruit.

Mesures porteuses d'un objectif : 11 ; dégradées de plus de 10 % : 0 ; non départagées à ce seuil : 0.
