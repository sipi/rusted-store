Jeu de données : 10 000 000 triplets (1 000 000 personnes), 998 Mio de N-Triples.
Mode de stockage : disk, budget mémoire du stockage de 256 Mio.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 342 880 triplets/s (998 Mio en 29.16 s) | ≥ 100 000 triplets/s (10 millions de triplets, budget de 256 Mio) |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 225 Mio (0.88 × le budget) | ≤ 1,25 × budget + 32 Mio = 352 Mio, pour des fichiers ≥ 10 × le budget |
| CD-09 | espace disque après le chargement | 84 octets par triplet (805 Mio, soit 3.1 × le budget ; 8 fichiers d'index, 2 niveau(x) au plus) | ≤ 110 octets par triplet |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 1197 Mio (1.49 × l'espace après le chargement) | ≤ 2 × l'espace au repos |
| — | point de contrôle après le chargement | 2.3 ms |  |
| CD-04 | ouverture du magasin, journal vide | 406.5 µs | ≤ 200 ms, quelle que soit la taille |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 276 octets par fichier (8 fichiers, 2.2 Kio en tout) | ≤ 1 Kio + 128 octets par million de clés, par fichier |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 22.5 µs ; 1.34 bloc(s) lu(s) par recherche, index de 2 niveau(x) au plus | ≤ 2 blocs lus par niveau sur disque |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 35.4 µs ; 2.25 bloc(s) lu(s) par recherche |  |
| — | prise d'un instantané | 36 ns | ≤ 1 µs |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 5.0 µs |  |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 2.0 µs |  |
| — | accès aux blocs servis par le cache pendant ces 400 000 recherches | 97.2 % (49 990 lectures de fichier) |  |
| CD-07 | parcours de tous les triplets (index) | 39 758 359 triplets/s | ≥ 10 000 000 clés/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 18 307 394 triplets/s (546.2 ms) |  |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 65.1 µs, médiane 63.6 µs, 99ᵉ centile 128.6 µs | ≤ 3 × la durée du mode mémoire |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 92.6 µs, médiane 91.9 µs, 99ᵉ centile 169.8 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 151.8 µs, médiane 152.6 µs, 99ᵉ centile 226.4 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 1.4 ms, médiane 1.3 ms, 99ᵉ centile 1.8 ms |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 63.1 ms (15 859 282 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 71.1 ms (14 073 491 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 426.6 ms (2 344 133 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 13.99 s (71 460 personnes/s) |  |
| — | cache de blocs après ces mesures | 191 Mio occupés sur 192 Mio ; 701 263 blocs lus dans les fichiers depuis l'ouverture |  |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 389.8 µs | ≤ 1 ms |
| — | transaction d'un triplet, journalisée sans synchronisation | 25.2 µs |  |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 34.9 ms (26 001 entrées d'index rejouées) |  |
| — | optimisation (chaque index réécrit en un seul fichier) | 2.22 s ; ensuite 84 octets par triplet, 4 fichiers d'index |  |
| CD-04 | ouverture du magasin après optimisation | 202.7 µs | ≤ 200 ms, quelle que soit la taille |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 225 Mio |  |
