Jeu de données : 10 000 000 triplets (1 000 000 personnes), 998 Mio de N-Triples.
Mode de stockage : disk, budget mémoire du stockage de 2048 Mio.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 543 316 triplets/s (998 Mio en 18.41 s) | ≥ 100 000 triplets/s (10 millions de triplets, budget de 256 Mio) |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 422 Mio (0.21 × le budget) | ≤ 1,25 × budget + 32 Mio = 2592 Mio, pour des fichiers ≥ 10 × le budget |
| CD-09 | espace disque après le chargement | 84 octets par triplet (805 Mio, soit 0.4 × le budget ; 8 fichiers d'index, 2 niveau(x) au plus) | ≤ 110 octets par triplet |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 1134 Mio (1.41 × l'espace après le chargement) | ≤ 2 × l'espace au repos |
| — | point de contrôle après le chargement | 1.9 ms |  |
| CD-04 | ouverture du magasin, journal vide | 390.2 µs | ≤ 200 ms, quelle que soit la taille |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 276 octets par fichier (8 fichiers, 2.2 Kio en tout) | ≤ 1 Kio + 128 octets par million de clés, par fichier |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 22.4 µs ; 1.39 bloc(s) lu(s) par recherche, index de 2 niveau(x) au plus | ≤ 2 blocs lus par niveau sur disque |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 29.7 µs ; 1.85 bloc(s) lu(s) par recherche |  |
| — | prise d'un instantané | 36 ns | ≤ 1 µs |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 2.8 µs |  |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 1.8 µs |  |
| — | accès aux blocs servis par le cache pendant ces 400 000 recherches | 99.0 % (18 923 lectures de fichier) |  |
| CD-07 | parcours de tous les triplets (index) | 66 521 937 triplets/s | ≥ 10 000 000 clés/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 24 603 751 triplets/s (406.4 ms) |  |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 24.2 µs, médiane 22.4 µs, 99ᵉ centile 51.7 µs | ≤ 3 × la durée du mode mémoire |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 36.6 µs, médiane 34.7 µs, 99ᵉ centile 66.3 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 45.5 µs, médiane 42.8 µs, 99ᵉ centile 87.7 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 340.0 µs, médiane 336.1 µs, 99ᵉ centile 452.4 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 64.8 ms (15 430 538 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 88.2 ms (11 332 727 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 443.2 ms (2 256 082 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 5.07 s (197 274 personnes/s) |  |
| — | cache de blocs après ces mesures | 441 Mio occupés sur 1792 Mio ; 28 052 blocs lus dans les fichiers depuis l'ouverture |  |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 348.1 µs | ≤ 1 ms |
| — | transaction d'un triplet, journalisée sans synchronisation | 22.6 µs |  |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 37.4 ms (26 001 entrées d'index rejouées) |  |
| — | optimisation (chaque index réécrit en un seul fichier) | 2.23 s ; ensuite 84 octets par triplet, 4 fichiers d'index |  |
| CD-04 | ouverture du magasin après optimisation | 230.9 µs | ≤ 200 ms, quelle que soit la taille |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 474 Mio |  |
