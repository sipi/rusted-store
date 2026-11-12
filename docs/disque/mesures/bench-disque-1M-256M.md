Jeu de données : 1 000 000 triplets (100 000 personnes), 98 Mio de N-Triples.
Mode de stockage : disk, budget mémoire du stockage de 256 Mio.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 780 192 triplets/s (98 Mio en 1.28 s) | ≥ 100 000 triplets/s (10 millions de triplets, budget de 256 Mio) |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 54 Mio (0.21 × le budget) | ≤ 1,25 × budget + 32 Mio = 352 Mio, pour des fichiers ≥ 10 × le budget |
| CD-09 | espace disque après le chargement | 84 octets par triplet (80 Mio, soit 0.3 × le budget ; 4 fichiers d'index, 1 niveau(x) au plus) | ≤ 110 octets par triplet |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 85 Mio (1.05 × l'espace après le chargement) | ≤ 2 × l'espace au repos |
| — | point de contrôle après le chargement | 1.9 ms |  |
| CD-04 | ouverture du magasin, journal vide | 346.6 µs | ≤ 200 ms, quelle que soit la taille |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 132 octets par fichier (4 fichiers, 0.5 Kio en tout) | ≤ 1 Kio + 128 octets par million de clés, par fichier |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 11.1 µs ; 0.72 bloc(s) lu(s) par recherche, index de 1 niveau(x) au plus | ≤ 2 blocs lus par niveau sur disque |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 10.5 µs ; 0.65 bloc(s) lu(s) par recherche |  |
| — | prise d'un instantané | 35 ns | ≤ 1 µs |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 546 ns |  |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 532 ns |  |
| — | accès aux blocs servis par le cache pendant ces 400 000 recherches | 99.9 % (844 lectures de fichier) |  |
| CD-07 | parcours de tous les triplets (index) | 159 503 905 triplets/s | ≥ 10 000 000 clés/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 36 160 030 triplets/s (27.7 ms) |  |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 14.2 µs, médiane 13.5 µs, 99ᵉ centile 30.4 µs | ≤ 3 × la durée du mode mémoire |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 20.6 µs, médiane 19.7 µs, 99ᵉ centile 39.1 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 23.1 µs, médiane 21.9 µs, 99ᵉ centile 46.8 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 177.4 µs, médiane 176.7 µs, 99ᵉ centile 239.2 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 5.1 ms (19 420 960 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 5.9 ms (17 078 416 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 41.2 ms (2 427 081 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 190.4 ms (525 184 personnes/s) |  |
| — | cache de blocs après ces mesures | 44 Mio occupés sur 192 Mio ; 2 805 blocs lus dans les fichiers depuis l'ouverture |  |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 356.1 µs | ≤ 1 ms |
| — | transaction d'un triplet, journalisée sans synchronisation | 12.2 µs |  |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 32.1 ms (26 001 entrées d'index rejouées) |  |
| — | optimisation (chaque index réécrit en un seul fichier) | 220.8 ms ; ensuite 85 octets par triplet, 4 fichiers d'index |  |
| CD-04 | ouverture du magasin après optimisation | 155.4 µs | ≤ 200 ms, quelle que soit la taille |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 65 Mio |  |
