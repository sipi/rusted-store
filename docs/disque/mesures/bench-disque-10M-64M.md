Jeu de données : 10 000 000 triplets (1 000 000 personnes), 998 Mio de N-Triples.
Mode de stockage : disk, budget mémoire du stockage de 64 Mio.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CD-08 | chargement N-Triples dans un magasin vide (analyse, dictionnaire, index, fichiers) | 119 320 triplets/s (998 Mio en 83.81 s) | ≥ 100 000 triplets/s (10 millions de triplets, budget de 256 Mio) |
| CD-02 | mémoire résidente au plus haut pendant le chargement | 63 Mio (0.98 × le budget) | ≤ 1,25 × budget + 32 Mio = 112 Mio, pour des fichiers ≥ 10 × le budget |
| CD-09 | espace disque après le chargement | 84 octets par triplet (805 Mio, soit 12.6 × le budget ; 12 fichiers d'index, 3 niveau(x) au plus) | ≤ 110 octets par triplet |
| CD-09 | espace disque au plus haut pendant le chargement (relevé toutes les 50 ms) | 1122 Mio (1.39 × l'espace après le chargement) | ≤ 2 × l'espace au repos |
| — | point de contrôle après le chargement | 1.9 ms |  |
| CD-04 | ouverture du magasin, journal vide | 443.5 µs | ≤ 200 ms, quelle que soit la taille |
| CD-12 | mémoire fixe des fichiers d'index ouverts (hors cache) | 216 octets par fichier (12 fichiers, 2.5 Kio en tout) | ≤ 1 Kio + 128 octets par million de clés, par fichier |
| CD-06 | premier triplet d'un sujet donné, cache de blocs vide (1 000 sujets) | 30.0 µs ; 1.68 bloc(s) lu(s) par recherche, index de 3 niveau(x) au plus | ≤ 2 blocs lus par niveau sur disque |
| — | identifiant d'une IRI, cache de blocs vide (1 000 IRI) | 35.5 µs ; 2.27 bloc(s) lu(s) par recherche |  |
| — | prise d'un instantané | 35 ns | ≤ 1 µs |
| — | premier triplet d'un sujet donné (recherche dans l'index), cache établi | 15.7 µs |  |
| — | identifiant d'une IRI (recherche dans le dictionnaire), cache établi | 20.8 µs |  |
| — | accès aux blocs servis par le cache pendant ces 400 000 recherches | 82.9 % (446 725 lectures de fichier) |  |
| CD-07 | parcours de tous les triplets (index) | 27 469 488 triplets/s | ≥ 10 000 000 clés/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 16 292 103 triplets/s (613.8 ms) |  |
| CD-05 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 94.1 µs, médiane 93.4 µs, 99ᵉ centile 163.3 µs | ≤ 3 × la durée du mode mémoire |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 213.7 µs, médiane 217.2 µs, 99ᵉ centile 311.5 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 277.6 µs, médiane 273.9 µs, 99ᵉ centile 386.5 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 3.1 ms, médiane 3.1 ms, 99ᵉ centile 3.7 ms |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 63.2 ms (15 833 696 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 71.7 ms (13 939 555 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 415.3 ms (2 408 085 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 53.48 s (18 698 personnes/s) |  |
| — | cache de blocs après ces mesures | 47 Mio occupés sur 48 Mio ; 3 872 055 blocs lus dans les fichiers depuis l'ouverture |  |
| CD-10 | transaction d'un triplet, durable (journal synchronisé sur disque) | 442.7 µs | ≤ 1 ms |
| — | transaction d'un triplet, journalisée sans synchronisation | 28.0 µs |  |
| — | réouverture après ces 5 200 transactions (rejeu du journal) | 4.2 ms (5 515 entrées d'index rejouées) |  |
| — | optimisation (chaque index réécrit en un seul fichier) | 4.38 s ; ensuite 84 octets par triplet, 4 fichiers d'index |  |
| CD-04 | ouverture du magasin après optimisation | 189.9 µs | ≤ 200 ms, quelle que soit la taille |
| — | mémoire résidente au plus haut sur l'ensemble des mesures (mémoire de travail des requêtes comprise) | 75 Mio |  |
