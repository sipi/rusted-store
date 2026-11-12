Jeu de données : 1 000 000 triplets (100 000 personnes), 98 Mio de N-Triples.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 991 540 triplets/s (98 Mio en 502.1 ms) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 87 octets par triplet (83 Mio) |  |
| CP-05 | prise d'un instantané | 38 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 389 ns | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 236 ns |  |
| CP-04 | parcours de tous les triplets (index) | 382 699 971 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 36 751 735 triplets/s (27.2 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 11.8 µs, médiane 11.0 µs, 99ᵉ centile 28.4 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 15.2 µs, médiane 14.2 µs, 99ᵉ centile 37.5 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 19.1 µs, médiane 17.6 µs, 99ᵉ centile 37.8 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 131.7 µs, médiane 128.4 µs, 99ᵉ centile 185.3 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.0 ms (33 384 501 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.8 ms (26 268 527 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 33.6 ms (2 980 603 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 162.9 ms (613 881 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 6.3 µs sur le magasin chargé, 5.4 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 681 413 triplets/s (594.7 ms) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 367.3 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 9.0 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 185.0 ms |  |
| — | écriture d'un point de contrôle | 75.7 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 152.6 ms (1.52 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |
