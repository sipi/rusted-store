> **Note écrite à la main.** Comparaison de l'exécutable final de la branche à celui de `main` (`0e5cf02`,
> avant le chantier du mode disque), **faite sur deux machines** : deux instances successives du bac à sable
> de développement, au même modèle de processeur affiché, la seconde mesurant le chargement une fois et demie
> plus lent et le parcours de l'index presque deux fois plus lent que la première.
>
> - **Première machine.** Le tableau qui suit est la sortie de `bench/compare_bench.py`, sans retouche ; **son
>   verdict est négatif** pour une mesure, le parcours de l'index (CP-04) : médiane inférieure de 13 % (15 %
>   selon le calcul de l'outil, qui rapporte l'écart à la valeur d'après), au-delà du seuil de 10 %, avec des
>   étendues qui se recouvrent. Les sept autres mesures porteuses d'un objectif sont à 3 % près ou meilleures.
>   Une série de 100 exécutions ramène l'écart de CP-04 à 7 % sur les médianes.
> - **Seconde machine.** Les mêmes sources, recompilées : **le verdict de l'outil est positif** et l'écart de
>   CP-04 ne se retrouve pas (rapport de 1,01 sur 80 exécutions). Une série de 60 exécutions de toutes les
>   mesures y montre en revanche des requêtes ponctuelles plus lentes de 3 % environ.
>
> La cause de l'écart observé sur la première machine n'est pas établie.

## Première machine : série de 15 exécutions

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

## Première machine : parcours de l'index (CP-04), 100 exécutions alternées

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

## Seconde machine : série de 15 exécutions

Sortie de `bench/compare_bench.py`, sans retouche. Les deux exécutables ont été recompilés sur cette machine,
à partir des mêmes sources et avec la même chaîne d'outils que sur la première.

Comparaison de `rusted bench --triples 1000000`, 15 exécutions de chaque exécutable, tour à tour.

- avant : `/tmp/base/target/release/rusted`
- après : `./target/release/rusted`

| Id | Mesure | Avant : médiane (étendue) | Après : médiane (étendue) | Après / avant | Verdict |
|---|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 427 198 triplets/s (1 056 238 triplets/s – 1 489 261 triplets/s) | 1 412 445 triplets/s (1 187 345 triplets/s – 1 474 729 triplets/s) | 0.99 | égal à 3 % près |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 72.0 octets par triplet (72.0 octets par triplet – 72.0 octets par triplet) | 1.00 | identique |
| — | mémoire résidente du magasin (index et dictionnaire) | 87.0 octets par triplet (87.0 octets par triplet – 87.0 octets par triplet) | 87.0 octets par triplet (87.0 octets par triplet – 88.0 octets par triplet) | 1.00 | identique |
| CP-05 | prise d'un instantané | 37 ns (36 ns – 43 ns) | 37 ns (36 ns – 46 ns) | 1.00 | égal à 3 % près |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 731 ns (688 ns – 873 ns) | 784 ns (652 ns – 949 ns) | 1.07 | moins bon de 7 % (étendues recouvrantes) |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 435 ns (407 ns – 502 ns) | 446 ns (343 ns – 547 ns) | 1.03 | égal à 3 % près |
| CP-04 | parcours de tous les triplets (index) | 246 552 822 triplets/s (190 340 958 triplets/s – 256 033 821 triplets/s) | 242 514 311 triplets/s (174 358 765 triplets/s – 277 397 358 triplets/s) | 0.98 | égal à 3 % près |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 33 304 259 triplets/s (24 949 511 triplets/s – 34 339 806 triplets/s) | 31 837 668 triplets/s (21 837 978 triplets/s – 34 421 731 triplets/s) | 0.96 | moins bon de 5 % (étendues recouvrantes) |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 14.10 µs (13.90 µs – 20.70 µs) | 14.00 µs (13.10 µs – 14.80 µs) | 0.99 | égal à 3 % près |
| — | jointure : connaissances d'une personne, nom et ville | 18.80 µs (18.30 µs – 19.40 µs) | 19.20 µs (17.70 µs – 20.60 µs) | 1.02 | égal à 3 % près |
| — | chemin :knows/:knows/:knows depuis une personne | 24.70 µs (23.90 µs – 36.00 µs) | 24.90 µs (23.00 µs – 36.80 µs) | 1.01 | égal à 3 % près |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 209.40 µs (204.00 µs – 261.10 µs) | 207.80 µs (183.80 µs – 273.10 µs) | 0.99 | égal à 3 % près |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.60 ms (3.50 ms – 5.80 ms) | 3.70 ms (3.60 ms – 7.30 ms) | 1.03 | égal à 3 % près |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 4.80 ms (4.60 ms – 5.60 ms) | 4.80 ms (4.70 ms – 9.20 ms) | 1.00 | égal à 3 % près |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 41.80 ms (40.90 ms – 46.00 ms) | 42.50 ms (40.80 ms – 56.70 ms) | 1.02 | égal à 3 % près |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 293.50 ms (277.50 ms – 318.00 ms) | 303.40 ms (283.20 ms – 349.00 ms) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| CP-06 | transaction d'un triplet, en mémoire | 6.30 µs (6.10 µs – 8.50 µs) | 6.50 µs (6.10 µs – 7.00 µs) | 1.03 | moins bon de 3 % (étendues recouvrantes) |
| — | chargement N-Triples dans un magasin durable | 1 205 224 triplets/s (943 680 triplets/s – 1 313 949 triplets/s) | 1 217 452 triplets/s (1 112 748 triplets/s – 1 372 761 triplets/s) | 1.01 | égal à 3 % près |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 503.80 µs (466.30 µs – 758.60 µs) | 531.10 µs (452.60 µs – 678.30 µs) | 1.05 | moins bon de 5 % (étendues recouvrantes) |
| — | transaction d'un triplet, journalisée sans synchronisation | 9.00 µs (8.00 µs – 12.40 µs) | 9.60 µs (8.30 µs – 18.60 µs) | 1.07 | moins bon de 7 % (étendues recouvrantes) |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 199.00 ms (173.70 ms – 287.70 ms) | 206.70 ms (195.50 ms – 270.00 ms) | 1.04 | moins bon de 4 % (étendues recouvrantes) |
| — | écriture d'un point de contrôle | 82.90 ms (67.90 ms – 231.20 ms) | 82.60 ms (71.70 ms – 114.20 ms) | 1.00 | égal à 3 % près |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 198.10 ms (173.60 ms – 268.80 ms) | 186.40 ms (158.80 ms – 269.30 ms) | 0.94 | meilleur de 6 % |

Plus forte dégradation d'une mesure porteuse d'un objectif : 7.3 % (seuil : 10 %).

La mesure qui s'écarte le plus est ici la recherche dans l'index (CP-02, 1,07, étendues recouvrantes) ; elle est
à 1,02 dans le tableau de la première machine et à 1,01 dans la série de 60 exécutions ci-dessous. Le parcours
de l'index (CP-04) est à 0,98.

## Seconde machine : parcours de l'index (CP-04), 80 exécutions alternées

Quatre exécutables, tour à tour : ceux de `main` et de la branche, et les mêmes recompilés avec
`RUSTFLAGS="-C llvm-args=-align-all-functions=6"`, qui fait commencer chaque fonction sur une frontière de 64
octets — pour éprouver l'hypothèse d'un effet de la place du code. Millions de triplets par seconde :

| Exécutable | Premier quartile | Médiane | Troisième quartile | Moyenne | Étendue |
|---|---:|---:|---:|---:|---:|
| `main` | 231 | 250 | 274 | 240 | 133 – 291 |
| branche | 236 | 252 | 272 | 243 | 136 – 287 |
| `main`, fonctions alignées | 233 | 252 | 275 | 242 | 97 – 293 |
| branche, fonctions alignées | 236 | 249 | 270 | 241 | 134 – 287 |

Rapport des médianes, branche / `main` : 1,01 (intervalle à 95 % par rééchantillonnage : 0,97 à 1,04) ;
entre les deux exécutables aux fonctions alignées : 0,99 (0,96 à 1,03). Les quatre exécutables ne se
distinguent pas, et les deux régimes de la première machine n'apparaissent pas : les valeurs forment un seul
groupe.

**L'écart de la première machine ne se retrouve donc pas ici, et l'hypothèse de la place du code n'est ni
confirmée ni écartée** : faute d'écart à faire disparaître, l'alignement des fonctions ne pouvait rien montrer
sur cette machine.

## Seconde machine : toutes les mesures, 60 exécutions alternées

`rusted bench --triples 1000000 --quick`, 60 exécutions de chaque exécutable, tour à tour. La colonne « coût »
est le rapport des médianes, orienté pour que plus de 1 signifie « moins bon après » quelle que soit la
grandeur (durée après / avant, ou débit avant / après) ; l'intervalle est à 95 %, par rééchantillonnage. Les
deux mesures de mémoire, identiques avant et après dans les deux tableaux de l'outil, ne sont pas reprises.

| Id | Mesure | Coût, après / avant | Intervalle à 95 % | Lecture |
|---|---|---:|---:|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 0,979 | 0,924 – 1,036 | non distinguable de 1 |
| CP-05 | prise d'un instantané | 1,000 | 0,927 – 1,027 | non distinguable de 1 |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 1,007 | 0,931 – 1,088 | non distinguable de 1 |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 0,910 | 0,859 – 1,059 | non distinguable de 1 |
| CP-04 | parcours de tous les triplets (index) | 0,986 | 0,915 – 1,050 | non distinguable de 1 |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 1,030 | 0,988 – 1,078 | non distinguable de 1 |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | 1,035 | 1,014 – 1,056 | **moins bon** |
| — | jointure : connaissances d'une personne, nom et ville | 1,026 | 1,003 – 1,057 | **moins bon** |
| — | chemin :knows/:knows/:knows depuis une personne | 1,032 | 0,998 – 1,072 | non distinguable de 1 |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | 0,970 | 0,919 – 1,041 | non distinguable de 1 |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 1,028 | 0,973 – 1,042 | non distinguable de 1 |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 0,980 | 0,949 – 1,010 | non distinguable de 1 |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 0,978 | 0,938 – 1,018 | non distinguable de 1 |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 1,002 | 0,961 – 1,048 | non distinguable de 1 |
| CP-06 | transaction d'un triplet, en mémoire | 1,016 | 0,984 – 1,032 | non distinguable de 1 |
| — | chargement N-Triples dans un magasin durable | 0,977 | 0,942 – 1,014 | non distinguable de 1 |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 0,989 | 0,923 – 1,024 | non distinguable de 1 |
| — | transaction d'un triplet, journalisée sans synchronisation | 1,041 | 0,994 – 1,153 | non distinguable de 1 |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 1,010 | 0,934 – 1,068 | non distinguable de 1 |
| — | écriture d'un point de contrôle | 1,023 | 0,968 – 1,080 | non distinguable de 1 |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 0,921 | 0,827 – 1,012 | non distinguable de 1 |

Sur vingt et une mesures, deux se distinguent de l'égalité, toutes deux du côté « moins bon » et toutes deux des
requêtes ponctuelles : la requête en étoile (CP-03), plus lente de 3,5 % (de 1,4 à 5,6 %), et la jointure sur les
connaissances d'une personne, de 2,6 % (de 0,3 à 5,7 %). La troisième requête de cette sorte, le chemin, est à
3,2 % (de −0,2 à 7,2 %). Avec vingt et un intervalles à 95 %, un faux positif est attendu en moyenne ; trois
requêtes de même nature décalées du même côté et de la même grandeur désignent plutôt un coût réel, de l'ordre
de 3 %. Les séries de 15 exécutions ne le montrent pas (0,99 pour CP-03 sur les deux machines).

La cause de ce coût n'a pas été recherchée. Une piste, non vérifiée : ces requêtes ouvrent chacune plusieurs
parcours d'index très courts, et l'ouverture d'un parcours a reçu, avec le mode disque, le choix de son mode de
lecture et une liste de curseurs de fichiers, vide en mode mémoire.

## Ce qu'il faut en retenir

- **Parcours brut de l'index (CP-04).** Sur la première machine, mesuré de 2 à 7 % plus lent sur la série longue
  (4 % en moyenne), une série de 15 exécutions affichant 13 %, au-delà du seuil. Sur la seconde, aucun écart :
  1,01 sur 80 exécutions (de 0,97 à 1,04), verdict positif de l'outil. La cause de l'écart de la première machine
  n'est pas établie ; il n'est pas le fait d'un travail ajouté par clé (mêmes instructions sur ce chemin).
- **Requêtes ponctuelles.** Sur la seconde machine, plus lentes de 3 % environ sur 60 exécutions (CP-03 : de 1,4
  à 5,6 %). Non mesuré avec cette précision sur la première.
- **Les autres mesures** ne se distinguent pas de celles d'avant le chantier. La réouverture d'un magasin
  durable (CP-08) est mesurée meilleure de 5 à 8 % dans les trois séries, sans que l'intervalle de la série
  longue exclue l'égalité.
- L'affirmation « à 3 % près » de la première publication de ce fichier était trop forte : elle reposait sur une
  seule série de 15 exécutions.
