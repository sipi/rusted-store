# Sans inférence : avant et après la sauvegarde des triplets déduits

Sorties de `python3 bench/compare_bench.py <rusted de main> <rusted de la branche> --runs 25` : les deux
exécutables — celui de `main` avant cette étape (`6a3c8c6`) et celui de la branche (`1be03df`) — passent
`rusted bench --triples 1000000`, sans inférence, tour à tour, l'ordre des deux alternant d'une paire à
l'autre. Machine : 2 cœurs virtuels, 3,8 Gio de mémoire. Seule la comparaison des deux exécutables a un sens :
les valeurs absolues diffèrent d'un jour à l'autre sur cette machine partagée.

La sauvegarde ne touche qu'aux magasins durables et à leur journal : le mode disque est donc mesuré comme le
mode mémoire. Chaque mode l'est deux fois ; la seconde fois, les deux exécutables sont échangés sur la ligne
de commande, ce qui échange aussi les colonnes « Avant » et « Après » du tableau. Une reprise du banc entier
sur 100 exécutions, en fin de document, départage ce que ces quatre comparaisons laissent incertain.

| Comparaison | Plus forte dégradation de la branche, sur une mesure porteuse d'un objectif |
|---|---|
| Mode mémoire | 4,9 % — CP-04, parcours de tous les triplets |
| Mode mémoire, seconde comparaison | 3,9 % — CP-04 |
| Mode disque | **12,0 %** — CD-04, ouverture du magasin après optimisation : au-delà du seuil de 10 %, le script rend le code 1 |
| Mode disque, seconde comparaison | 3,2 % — CD-04, ouverture du magasin, journal vide |
| Reprise sur 100 exécutions, mode mémoire | 1,5 % — CP-05, prise d'un instantané (33,5 ns contre 33,0) |
| Reprise sur 100 exécutions, mode disque | 3,3 % — CD-04, ouverture du magasin, journal vide (intervalle de confiance : de −2,5 % à +7,4 %) ; 2,3 % — CD-08, chargement N-Triples (de +1,1 % à +3,6 %) |

**Le dépassement n'est pas confirmé.** L'ouverture après optimisation est relevée une fois par exécution et
dure un tiers de milliseconde ; pour un même exécutable, elle va de 268 à 497 µs d'une exécution à l'autre.
La première comparaison du mode disque la donne à 345 µs pour la branche contre 309 pour `main` (+12 %,
étendues recouvrantes) ; la seconde, à 300 µs contre 298. Pour trancher, elle a été reprise à part :
200 exécutions de chaque exécutable de `rusted bench --storage disk --triples 100000`, l'ordre alternant d'une
paire à l'autre.

| Mesure | `main` : médiane | Branche : médiane | Branche / `main` | Intervalle de confiance à 95 % |
|---|---:|---:|---:|---|
| CD-04, ouverture du magasin après optimisation | 324,6 µs | 328,7 µs | 1,013 | 0,957 – 1,054 |
| CD-04, ouverture du magasin, journal vide | 376,5 µs | 355,9 µs | 0,945 | 0,905 – 0,978 |

L'intervalle, obtenu par rééchantillonnage des médianes, exclut un écart de plus de 6 % ; l'objectif de cette
mesure est de 200 ms. Rien, dans ce que cette étape ajoute à l'ouverture d'un magasin, ne lit ni n'écrit de
fichier de plus. La reprise du banc entier, plus bas, mesure cette ouverture 5 % plus rapide pour la branche à
un million de triplets (rapport 0,951, de 0,898 à 0,998).

**Vingt-cinq exécutions ne départagent pas des écarts de quelques pour cent.** Des mesures sans objectif sont
plus lentes de 5 à 7 % dans une comparaison, et égales ou plus rapides — jusqu'à 3 % — dans l'autre
comparaison du même mode : entre autres un tri, l'écriture d'un point de contrôle, une réouverture, une
jointure. Et trois mesures penchent du même côté dans les deux comparaisons du mode mémoire : le parcours de
tous les triplets (CP-04, plus lent de 4,9 % puis de 3,9 %), le chargement N-Triples dans un magasin durable
(5,8 % puis 4,4 %), la jointure de deux motifs sur tout le graphe (3,6 % puis 5,1 %). Le banc entier a donc
été repris dans chaque mode, sur **100 exécutions** de chaque exécutable :
[Reprise sur 100 exécutions](#reprise-sur-100-exécutions). Elle établit ceci :

- **mode mémoire : rien n'est plus lent**, à la prise d'un instantané près (ci-dessous). Les trois écarts
  relevés plus haut ne sont pas confirmés — rapports des temps de 0,985 pour CP-04 (intervalle de confiance à
  95 % : 0,955 – 1,045), de 0,996 pour le chargement durable (0,977 – 1,023), de 1,006 pour la jointure
  (0,983 – 1,029). Aucune mesure ne dépasse 1,015 ;
- **mode disque : deux mesures sont plus lentes de 2 à 3 %**, intervalle excluant l'égalité : le chargement
  N-Triples (CD-08), de 2,3 % (1,011 – 1,036) — 616 000 triplets par seconde contre 630 000 —, et le tri des
  dix meilleurs scores, qui ne porte pas d'objectif, de 2,6 % (1,011 – 1,040). À l'inverse, le parcours de
  tous les triplets (CD-07) y est 9 % plus rapide (0,888 – 0,941) ;
- dans les deux modes, trois requêtes courtes — l'étoile de 4 motifs, la jointure sur les connaissances d'une
  personne, le chemin — sont 1 à 4 % plus rapides, et **la prise d'un instantané coûte une demi-nanoseconde à
  une nanoseconde de plus** (33,5 ns contre 33,0 ; 34 contre 33) : un instantané porte désormais la position
  du journal.

**La cause des écarts du mode disque n'a pas été identifiée.** Le tri et le parcours ne passent par aucun code
que cette étape modifie ; le chargement n'y gagne que des opérations en temps constant par transaction — la
position du journal, un appel à l'observateur des validations. Des écarts dans les deux sens, jusqu'à 9 % dans
un code inchangé, font penser au placement du code dans l'exécutable, qui change avec toute modification ;
cette hypothèse n'a pas été vérifiée.

**Les transactions**, que l'observateur des validations aurait pu ralentir : la transaction d'un triplet — en
mémoire (CP-06), journalisée sans synchronisation, ou synchronisée en mode disque (CD-10) — est égale à 3 %
près dans les quatre comparaisons. Synchronisée en mode mémoire, où elle ne porte pas d'objectif, elle va de
3 % plus rapide à 6 % plus lente d'une comparaison à l'autre : la synchronisation du disque domine. La reprise
le confirme : rapports de 0,981 à 1,004 pour ces mesures, de 0,999 pour la dernière, tous intervalles
contenant l'égalité.

Deux comparaisons à 9 exécutions avaient précédé, qui ne sont pas reproduites : en mode mémoire, aucune
dégradation d'une mesure porteuse d'un objectif ; en mode disque, 7,9 % sur la même ouverture après
optimisation.

## Mode mémoire

Comparaison de `rusted bench --triples 1000000`, 25 exécutions de chaque exécutable, tour à tour.

- avant : `rusted` de `main` (`6a3c8c6`)
- après : `rusted` de la branche (`1be03df`)

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 548 751 triplets/s (1 373 611 triplets/s – 1 726 434 triplets/s) | 1 507 073 triplets/s (1 295 388 triplets/s – 1 680 073 triplets/s) | 0.97 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 36 ns (35 ns – 44 ns) | 37 ns (35 ns – 41 ns) | 1.03 | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 611 ns (479 ns – 789 ns) | 630 ns (508 ns – 800 ns) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 361 ns (254 ns – 457 ns) | 372 ns (252 ns – 450 ns) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| CP-04 | parcours de tous les triplets (index) | 261 359 125 triplets/s (148 038 117 triplets/s – 302 227 934 triplets/s) | 249 104 097 triplets/s (199 373 648 triplets/s – 281 751 571 triplets/s) | 0.95 | moins bon de 5 % (étendues recouvrantes) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 32 996 951 triplets/s (19 291 549 triplets/s – 34 441 128 triplets/s) | 32 268 452 triplets/s (24 153 932 triplets/s – 34 312 757 triplets/s) | 0.98 | égal à 3 % près |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14.20 µs (13.60 µs – 21.30 µs) | 14.00 µs (13.80 µs – 14.80 µs) | 0.99 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 19.20 µs (18.30 µs – 23.10 µs) | 18.80 µs (18.10 µs – 19.80 µs) | 0.98 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 24.00 µs (22.10 µs – 37.20 µs) | 23.70 µs (22.20 µs – 29.80 µs) | 0.99 | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 193.80 µs (173.80 µs – 267.10 µs) | 196.80 µs (173.30 µs – 219.70 µs) | 1.02 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.50 ms (3.40 ms – 9.00 ms) | 3.50 ms (3.40 ms – 4.70 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 5.00 ms (4.60 ms – 10.70 ms) | 4.80 ms (4.60 ms – 6.60 ms) | 0.96 | meilleur de 4 % |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 42.20 ms (40.30 ms – 67.50 ms) | 42.00 ms (40.70 ms – 53.80 ms) | 1.00 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 250.10 ms (213.00 ms – 312.30 ms) | 259.10 ms (196.20 ms – 343.10 ms) | 1.04 | moins bon de 4 % (étendues recouvrantes) |
| CP-06 | transaction d'un triplet, en mémoire | 6.40 µs (6.10 µs – 8.70 µs) | 6.50 µs (6.20 µs – 8.50 µs) | 1.02 | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 391 360 triplets/s (1 223 954 triplets/s – 1 473 118 triplets/s) | 1 314 808 triplets/s (1 079 889 triplets/s – 1 455 217 triplets/s) | 0.94 | moins bon de 6 % (étendues recouvrantes) |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 461.30 µs (394.20 µs – 528.60 µs) | 446.70 µs (367.20 µs – 619.80 µs) | 0.97 | meilleur de 3 % |
| — | transaction d'un triplet, journalisée sans synchronisation | 8.50 µs (8.20 µs – 9.90 µs) | 8.70 µs (8.20 µs – 11.30 µs) | 1.02 | égal à 3 % près |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 182.00 ms (166.70 ms – 215.00 ms) | 176.10 ms (166.10 ms – 197.30 ms) | 0.97 | meilleur de 3 % |
| — | écriture d'un point de contrôle | 74.00 ms (67.00 ms – 121.90 ms) | 72.60 ms (65.60 ms – 104.30 ms) | 0.98 | égal à 3 % près |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 159.70 ms (148.40 ms – 226.50 ms) | 155.10 ms (141.10 ms – 197.80 ms) | 0.97 | égal à 3 % près |

Plus forte dégradation d'une mesure porteuse d'un objectif : 4.9 % (seuil : 10 %).

## Mode mémoire, seconde comparaison

**Colonnes échangées** : « Avant » est ici l'exécutable de la branche, « Après » celui de `main`. Les verdicts
« moins bon » et la dernière ligne y désignent donc `main`, non la branche.

Comparaison de `rusted bench --triples 1000000`, 25 exécutions de chaque exécutable, tour à tour.

- avant : `rusted` de la branche (`1be03df`)
- après : `rusted` de `main` (`6a3c8c6`)

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 396 326 triplets/s (874 339 triplets/s – 1 592 548 triplets/s) | 1 364 817 triplets/s (1 227 423 triplets/s – 1 690 681 triplets/s) | 0.98 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 38 ns (34 ns – 58 ns) | 38 ns (34 ns – 48 ns) | 1.00 | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 696 ns (517 ns – 1.00 µs) | 738 ns (569 ns – 944 ns) | 1.06 | moins bon de 6 % (étendues recouvrantes) |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 410 ns (263 ns – 599 ns) | 419 ns (305 ns – 650 ns) | 1.02 | égal à 3 % près |
| CP-04 | parcours de tous les triplets (index) | 238 134 133 triplets/s (137 430 522 triplets/s – 271 300 847 triplets/s) | 247 340 655 triplets/s (162 779 890 triplets/s – 270 269 028 triplets/s) | 1.04 | meilleur de 4 % |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 31 190 735 triplets/s (15 867 014 triplets/s – 34 574 761 triplets/s) | 31 195 336 triplets/s (26 317 826 triplets/s – 33 750 292 triplets/s) | 1.00 | égal à 3 % près |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14.50 µs (13.70 µs – 25.90 µs) | 14.90 µs (14.10 µs – 16.20 µs) | 1.03 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 19.80 µs (18.20 µs – 33.00 µs) | 20.50 µs (19.00 µs – 23.30 µs) | 1.04 | moins bon de 4 % (étendues recouvrantes) |
| — | chemin :knows/:knows/:knows depuis une personne | 25.30 µs (22.50 µs – 45.80 µs) | 26.10 µs (23.30 µs – 33.90 µs) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 214.90 µs (180.20 µs – 324.40 µs) | 219.60 µs (185.10 µs – 256.60 µs) | 1.02 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.80 ms (3.50 ms – 7.30 ms) | 3.80 ms (3.50 ms – 6.60 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 5.10 ms (4.60 ms – 10.20 ms) | 5.10 ms (4.70 ms – 9.20 ms) | 1.00 | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 46.60 ms (41.10 ms – 79.50 ms) | 43.60 ms (40.70 ms – 58.80 ms) | 0.94 | meilleur de 6 % |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 305.10 ms (217.00 ms – 419.70 ms) | 290.20 ms (226.90 ms – 367.20 ms) | 0.95 | meilleur de 5 % |
| CP-06 | transaction d'un triplet, en mémoire | 7.00 µs (6.20 µs – 9.40 µs) | 7.00 µs (6.20 µs – 9.60 µs) | 1.00 | égal à 3 % près |
| — | chargement N-Triples dans un magasin durable | 1 198 065 triplets/s (951 060 triplets/s – 1 415 928 triplets/s) | 1 250 825 triplets/s (861 756 triplets/s – 1 424 983 triplets/s) | 1.04 | meilleur de 4 % |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 525.30 µs (380.00 µs – 757.40 µs) | 497.80 µs (373.20 µs – 637.30 µs) | 0.95 | meilleur de 5 % |
| — | transaction d'un triplet, journalisée sans synchronisation | 9.30 µs (8.20 µs – 13.70 µs) | 9.30 µs (8.40 µs – 13.50 µs) | 1.00 | égal à 3 % près |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 197.50 ms (171.00 ms – 270.90 ms) | 188.00 ms (167.50 ms – 267.00 ms) | 0.95 | meilleur de 5 % |
| — | écriture d'un point de contrôle | 83.00 ms (72.00 ms – 117.40 ms) | 77.90 ms (67.10 ms – 100.70 ms) | 0.94 | meilleur de 6 % |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 180.00 ms (153.10 ms – 329.70 ms) | 178.60 ms (149.90 ms – 286.70 ms) | 0.99 | égal à 3 % près |

Plus forte dégradation d'une mesure porteuse d'un objectif : 6.0 % (seuil : 10 %).

## Mode disque

Comparaison de `rusted bench --triples 1000000 --storage disk`, 25 exécutions de chaque exécutable, tour à tour.

- avant : `rusted` de `main` (`6a3c8c6`)
- après : `rusted` de la branche (`1be03df`)

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 594 371 triplets/s (509 672 triplets/s – 641 138 triplets/s) | 584 462 triplets/s (359 892 triplets/s – 624 757 triplets/s) | 0.98 | égal à 3 % près |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 54.0 Mio (54.0 Mio – 54.0 Mio) | 54.0 Mio (54.0 Mio – 54.0 Mio) | 1.00 | identique |
| CD-09 | espace disque après le chargement | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 1.00 | identique |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 99.0 Mio (94.0 Mio – 117.0 Mio) | 99.0 Mio (93.0 Mio – 114.0 Mio) | 1.00 | identique |
| — | point de contrôle après le chargement | 2.20 ms (1.70 ms – 2.80 ms) | 2.20 ms (1.70 ms – 2.80 ms) | 1.00 | égal à 3 % près |
| CD-04 | ouverture du magasin, journal vide | 354.30 µs (296.40 µs – 479.10 µs) | 348.80 µs (307.70 µs – 1.30 ms) | 0.98 | égal à 3 % près |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 1.00 | identique |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 11.90 µs (11.60 µs – 13.60 µs) | 12.00 µs (11.60 µs – 13.20 µs) | 1.01 | égal à 3 % près |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 11.10 µs (10.60 µs – 12.30 µs) | 11.10 µs (10.70 µs – 12.80 µs) | 1.00 | égal à 3 % près |
| — | prise d'un instantané | 36 ns (35 ns – 43 ns) | 37 ns (35 ns – 43 ns) | 1.03 | égal à 3 % près |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 642 ns (587 ns – 825 ns) | 687 ns (601 ns – 945 ns) | 1.07 | moins bon de 7 % (étendues recouvrantes) |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 682 ns (623 ns – 840 ns) | 690 ns (615 ns – 799 ns) | 1.01 | égal à 3 % près |
| CD-07 | parcours de tous les triplets (index) | 120 446 955 triplets/s (84 931 071 triplets/s – 125 421 211 triplets/s) | 123 676 078 triplets/s (81 952 549 triplets/s – 132 239 344 triplets/s) | 1.03 | égal à 3 % près |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 28 742 677 triplets/s (19 893 321 triplets/s – 30 161 201 triplets/s) | 28 355 598 triplets/s (21 938 152 triplets/s – 30 050 411 triplets/s) | 0.99 | égal à 3 % près |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 16.40 µs (15.90 µs – 28.10 µs) | 16.40 µs (15.60 µs – 17.20 µs) | 1.00 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 24.10 µs (23.40 µs – 31.40 µs) | 24.00 µs (22.80 µs – 30.20 µs) | 1.00 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 27.90 µs (26.20 µs – 47.00 µs) | 27.70 µs (26.00 µs – 50.40 µs) | 0.99 | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 217.90 µs (204.80 µs – 249.00 µs) | 224.70 µs (204.00 µs – 275.10 µs) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 6.20 ms (6.00 ms – 9.40 ms) | 6.20 ms (6.10 ms – 11.70 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 7.40 ms (7.20 ms – 11.60 ms) | 7.50 ms (7.20 ms – 11.30 ms) | 1.01 | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 51.00 ms (49.10 ms – 74.10 ms) | 54.00 ms (50.20 ms – 74.00 ms) | 1.06 | moins bon de 6 % (étendues recouvrantes) |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 222.80 ms (204.30 ms – 259.40 ms) | 237.30 ms (210.20 ms – 300.60 ms) | 1.07 | moins bon de 7 % (étendues recouvrantes) |
| — | cache de blocs après ces mesures | 44.0 Mio (44.0 Mio – 44.0 Mio) | 44.0 Mio (44.0 Mio – 44.0 Mio) | 1.00 | identique |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 454.00 µs (405.40 µs – 561.50 µs) | 454.80 µs (394.70 µs – 618.20 µs) | 1.00 | égal à 3 % près |
| — | transaction d'un triplet, journalisée sans synchronisation | 14.30 µs (13.40 µs – 20.30 µs) | 14.70 µs (13.40 µs – 28.30 µs) | 1.03 | égal à 3 % près |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 34.70 ms (33.20 ms – 44.60 ms) | 34.50 ms (33.50 ms – 45.20 ms) | 0.99 | égal à 3 % près |
| — | optimisation (chaque index réécrit en un seul fichier) | 272.40 ms (253.50 ms – 306.80 ms) | 275.60 ms (254.50 ms – 318.70 ms) | 1.01 | égal à 3 % près |
| CD-04 | ouverture du magasin après optimisation | 308.50 µs (268.00 µs – 496.50 µs) | 345.50 µs (276.90 µs – 462.40 µs) | 1.12 | **moins bon de 12 % (étendues recouvrantes)** |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 66.0 Mio (65.0 Mio – 66.0 Mio) | 66.0 Mio (66.0 Mio – 66.0 Mio) | 1.00 | identique |

Plus forte dégradation d'une mesure porteuse d'un objectif : 12.0 % (seuil : 10 %).

## Mode disque, seconde comparaison

**Colonnes échangées** : « Avant » est ici l'exécutable de la branche, « Après » celui de `main`. Les verdicts
« moins bon » et la dernière ligne y désignent donc `main`, non la branche.

Comparaison de `rusted bench --triples 1000000 --storage disk`, 25 exécutions de chaque exécutable, tour à tour.

- avant : `rusted` de la branche (`1be03df`)
- après : `rusted` de `main` (`6a3c8c6`)

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 598 044 triplets/s (519 605 triplets/s – 662 872 triplets/s) | 613 945 triplets/s (540 535 triplets/s – 651 321 triplets/s) | 1.03 | égal à 3 % près |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 54.0 Mio (54.0 Mio – 54.0 Mio) | 54.0 Mio (54.0 Mio – 54.0 Mio) | 1.00 | identique |
| CD-09 | espace disque après le chargement | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 84.0 octets par triplet (84.0 octets par triplet – 84.0 octets par triplet) | 1.00 | identique |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 100.0 Mio (96.0 Mio – 117.0 Mio) | 99.0 Mio (95.0 Mio – 116.0 Mio) | 0.99 | -1.0 % |
| — | point de contrôle après le chargement | 2.00 ms (1.70 ms – 3.40 ms) | 2.00 ms (1.70 ms – 2.80 ms) | 1.00 | égal à 3 % près |
| CD-04 | ouverture du magasin, journal vide | 353.50 µs (299.90 µs – 524.90 µs) | 342.40 µs (307.40 µs – 453.70 µs) | 0.97 | meilleur de 3 % |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 132.0 octets par fichier (132.0 octets par fichier – 132.0 octets par fichier) | 1.00 | identique |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 11.80 µs (11.50 µs – 13.40 µs) | 11.90 µs (11.50 µs – 15.80 µs) | 1.01 | égal à 3 % près |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 11.40 µs (10.70 µs – 13.20 µs) | 11.00 µs (10.70 µs – 13.50 µs) | 0.96 | meilleur de 4 % |
| — | prise d'un instantané | 37 ns (34 ns – 40 ns) | 36 ns (34 ns – 41 ns) | 0.97 | égal à 3 % près |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 631 ns (562 ns – 1.00 µs) | 622 ns (578 ns – 866 ns) | 0.99 | égal à 3 % près |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 656 ns (589 ns – 945 ns) | 658 ns (625 ns – 783 ns) | 1.00 | égal à 3 % près |
| CD-07 | parcours de tous les triplets (index) | 126 818 948 triplets/s (92 884 301 triplets/s – 133 856 839 triplets/s) | 121 063 279 triplets/s (61 871 812 triplets/s – 128 978 736 triplets/s) | 0.95 | moins bon de 5 % (étendues recouvrantes) |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 28 839 307 triplets/s (24 986 023 triplets/s – 30 220 998 triplets/s) | 28 681 142 triplets/s (18 626 998 triplets/s – 30 142 018 triplets/s) | 0.99 | égal à 3 % près |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 16.10 µs (15.80 µs – 17.40 µs) | 16.30 µs (15.90 µs – 25.20 µs) | 1.01 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 23.50 µs (22.50 µs – 36.90 µs) | 23.90 µs (23.30 µs – 25.10 µs) | 1.02 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 27.10 µs (25.20 µs – 42.50 µs) | 27.30 µs (26.40 µs – 39.70 µs) | 1.01 | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 216.80 µs (199.80 µs – 257.30 µs) | 215.90 µs (207.70 µs – 240.40 µs) | 1.00 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 6.20 ms (6.00 ms – 6.60 ms) | 6.20 ms (6.10 ms – 8.40 ms) | 1.00 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 7.40 ms (7.10 ms – 11.60 ms) | 7.30 ms (7.20 ms – 8.80 ms) | 0.99 | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 51.10 ms (49.70 ms – 56.00 ms) | 50.80 ms (49.60 ms – 64.20 ms) | 0.99 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 220.00 ms (199.90 ms – 255.20 ms) | 220.60 ms (200.30 ms – 288.40 ms) | 1.00 | égal à 3 % près |
| — | cache de blocs après ces mesures | 44.0 Mio (44.0 Mio – 44.0 Mio) | 44.0 Mio (44.0 Mio – 44.0 Mio) | 1.00 | identique |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 437.00 µs (397.20 µs – 671.00 µs) | 433.70 µs (388.10 µs – 601.60 µs) | 0.99 | égal à 3 % près |
| — | transaction d'un triplet, journalisée sans synchronisation | 13.80 µs (13.10 µs – 19.80 µs) | 13.90 µs (13.40 µs – 17.90 µs) | 1.01 | égal à 3 % près |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 33.90 ms (32.70 ms – 41.10 ms) | 34.80 ms (33.30 ms – 44.00 ms) | 1.03 | égal à 3 % près |
| — | optimisation (chaque index réécrit en un seul fichier) | 276.70 ms (256.00 ms – 321.20 ms) | 272.40 ms (256.50 ms – 342.80 ms) | 0.98 | égal à 3 % près |
| CD-04 | ouverture du magasin après optimisation | 299.60 µs (268.40 µs – 355.00 µs) | 298.20 µs (277.90 µs – 483.80 µs) | 1.00 | égal à 3 % près |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 66.0 Mio (66.0 Mio – 66.0 Mio) | 66.0 Mio (65.0 Mio – 66.0 Mio) | 1.00 | identique |

Plus forte dégradation d'une mesure porteuse d'un objectif : 4.8 % (seuil : 10 %).

## Reprise sur 100 exécutions

`rusted bench --triples 1000000`, puis `rusted bench --triples 1000000 --storage disk`, sans inférence :
100 exécutions de chaque exécutable dans chaque mode, tour à tour, l'ordre des deux alternant d'une paire à
l'autre (avant-après, après-avant, après-avant, avant-après).

- avant : `rusted` de `main` (`6a3c8c6`)
- après : `rusted` de la branche, code livré (`55684af`)

Machine du même gabarit (2 cœurs virtuels, 3,8 Gio de mémoire), relancée entre-temps : les valeurs absolues ne
se comparent pas à celles des tableaux à 25 exécutions.

Pour chaque mesure : les deux médianes ; le **rapport des temps** médians, après sur avant — plus de 1 : le
code livré est plus lent ; un débit est ramené à un temps — et son intervalle de confiance à 95 %, obtenu par
rééchantillonnage des deux séries (2 000 tirages) ; puis la médiane des rapports pris paire par paire, avec
son intervalle, qu'une dérive de la machine en cours de mesure n'affecte pas. Les mesures de taille — mémoire,
espace disque — ont les mêmes médianes pour les deux exécutables et ne sont pas reprises ici. Le script de
cette reprise n'est pas versé au dépôt : il lance les exécutables et lit leurs résultats comme
`bench/compare_bench.py`, et n'y ajoute que les intervalles.

### Reprise, mode mémoire

| Id | Mesure | `main` : médiane | Code livré : médiane | Rapport des temps | Intervalle à 95 % | Médiane des rapports par paire | Intervalle à 95 % |
|---|---|---:|---:|---:|---|---:|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 624 939 triplets/s | 1 633 013 triplets/s | 0,995 | 0,975 – 1,015 | 1,000 | 0,984 – 1,009 |
| CP-05 | prise d'un instantané | 33,0 ns | 33,5 ns | 1,015 | 1,000 – 1,030 | 1,030 | 1,000 – 1,031 |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 559,0 ns | 565,0 ns | 1,011 | 0,981 – 1,024 | 0,998 | 0,981 – 1,015 |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 309,5 ns | 308,0 ns | 0,995 | 0,971 – 1,026 | 1,000 | 0,966 – 1,031 |
| CP-04 | parcours de tous les triplets (index) | 302 565 681 triplets/s | 307 129 741 triplets/s | 0,985 | 0,955 – 1,045 | 1,021 | 0,958 – 1,050 |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 36 316 999 triplets/s | 36 190 590 triplets/s | 1,003 | 0,988 – 1,019 | 1,008 | 0,999 – 1,018 |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 12,60 µs | 12,40 µs | 0,984 | 0,976 – 0,992 | 0,984 | 0,976 – 0,992 |
| — | jointure : connaissances d'une personne, nom et ville | 18,20 µs | 17,50 µs | 0,962 | 0,951 – 0,975 | 0,967 | 0,957 – 0,978 |
| — | chemin :knows/:knows/:knows depuis une personne | 21,80 µs | 21,20 µs | 0,972 | 0,959 – 0,991 | 0,977 | 0,964 – 0,991 |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 172,35 µs | 172,20 µs | 0,999 | 0,981 – 1,021 | 0,993 | 0,984 – 1,016 |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3,10 ms | 3,10 ms | 1,000 | 0,969 – 1,000 | 1,000 | 0,969 – 1,000 |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3,90 ms | 3,90 ms | 1,000 | 0,975 – 1,013 | 1,000 | 0,977 – 1,012 |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 34,25 ms | 34,60 ms | 1,010 | 0,997 – 1,022 | 1,010 | 0,994 – 1,021 |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 219,05 ms | 220,30 ms | 1,006 | 0,983 – 1,029 | 1,001 | 0,987 – 1,030 |
| CP-06 | transaction d'un triplet, en mémoire | 6,10 µs | 6,00 µs | 0,984 | 0,984 – 1,017 | 1,000 | 0,984 – 1,008 |
| — | chargement N-Triples dans un magasin durable | 1 448 167 triplets/s | 1 453 836 triplets/s | 0,996 | 0,977 – 1,023 | 0,992 | 0,966 – 1,024 |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 476,95 µs | 476,40 µs | 0,999 | 0,948 – 1,036 | 0,994 | 0,946 – 1,034 |
| — | transaction d'un triplet, journalisée sans synchronisation | 8,10 µs | 7,95 µs | 0,981 | 0,963 – 1,019 | 0,994 | 0,976 – 1,013 |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 184,70 ms | 181,05 ms | 0,980 | 0,965 – 1,007 | 0,971 | 0,966 – 0,993 |
| — | écriture d'un point de contrôle | 78,20 ms | 77,35 ms | 0,989 | 0,978 – 1,012 | 0,998 | 0,974 – 1,014 |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 164,70 ms | 165,65 ms | 1,006 | 0,982 – 1,021 | 1,005 | 0,992 – 1,016 |

### Reprise, mode disque

| Id | Mesure | `main` : médiane | Code livré : médiane | Rapport des temps | Intervalle à 95 % | Médiane des rapports par paire | Intervalle à 95 % |
|---|---|---:|---:|---:|---|---:|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 629 941 triplets/s | 616 075 triplets/s | 1,023 | 1,011 – 1,036 | 1,022 | 1,006 – 1,031 |
| — | point de contrôle après le chargement | 2,90 ms | 2,90 ms | 1,000 | 0,951 – 1,071 | 1,031 | 0,985 – 1,075 |
| CD-04 | ouverture du magasin, journal vide | 402,95 µs | 416,05 µs | 1,033 | 0,975 – 1,074 | 1,021 | 0,977 – 1,049 |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 12,40 µs | 12,30 µs | 0,992 | 0,984 – 1,004 | 0,996 | 0,984 – 1,008 |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 11,70 µs | 11,70 µs | 1,000 | 0,983 – 1,009 | 0,996 | 0,983 – 1,008 |
| — | prise d'un instantané | 33,0 ns | 34,0 ns | 1,030 | 1,000 – 1,030 | 1,030 | 1,000 – 1,031 |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 762,5 ns | 754,5 ns | 0,990 | 0,977 – 1,014 | 1,012 | 0,981 – 1,028 |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 724,5 ns | 714,0 ns | 0,986 | 0,969 – 1,015 | 1,006 | 0,983 – 1,016 |
| CD-07 | parcours de tous les triplets (index) | 116 291 118 triplets/s | 127 402 128 triplets/s | 0,913 | 0,888 – 0,941 | 0,913 | 0,897 – 0,936 |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 33 193 201 triplets/s | 33 007 674 triplets/s | 1,006 | 0,992 – 1,020 | 1,004 | 0,988 – 1,019 |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14,80 µs | 14,60 µs | 0,986 | 0,980 – 0,997 | 0,986 | 0,973 – 0,993 |
| — | jointure : connaissances d'une personne, nom et ville | 22,60 µs | 21,80 µs | 0,965 | 0,956 – 0,971 | 0,965 | 0,956 – 0,975 |
| — | chemin :knows/:knows/:knows depuis une personne | 27,10 µs | 26,60 µs | 0,982 | 0,972 – 0,994 | 0,976 | 0,963 – 0,996 |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 226,15 µs | 226,50 µs | 1,002 | 0,985 – 1,020 | 1,004 | 0,979 – 1,014 |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 5,60 ms | 5,60 ms | 1,000 | 0,982 – 1,018 | 1,000 | 0,982 – 1,000 |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 6,40 ms | 6,40 ms | 1,000 | 0,984 – 1,016 | 1,000 | 0,984 – 1,016 |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 41,70 ms | 42,80 ms | 1,026 | 1,011 – 1,040 | 1,026 | 1,007 – 1,034 |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 255,45 ms | 256,50 ms | 1,004 | 0,986 – 1,023 | 1,004 | 0,985 – 1,032 |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 479,05 µs | 475,95 µs | 0,994 | 0,955 – 1,050 | 0,986 | 0,961 – 1,042 |
| — | transaction d'un triplet, journalisée sans synchronisation | 13,35 µs | 13,40 µs | 1,004 | 0,985 – 1,023 | 1,000 | 0,978 – 1,008 |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 32,90 ms | 32,80 ms | 0,997 | 0,989 – 1,009 | 0,994 | 0,985 – 1,003 |
| — | optimisation (chaque index réécrit en un seul fichier) | 244,45 ms | 243,60 ms | 0,997 | 0,983 – 1,014 | 1,003 | 0,992 – 1,018 |
| CD-04 | ouverture du magasin après optimisation | 316,60 µs | 301,00 µs | 0,951 | 0,898 – 0,998 | 0,962 | 0,888 – 1,007 |
