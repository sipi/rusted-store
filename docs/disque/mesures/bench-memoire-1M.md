Jeu de données : 1 000 000 triplets (100 000 personnes), 98 Mio de N-Triples.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 981 770 triplets/s (98 Mio en 504.6 ms) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 87 octets par triplet (83 Mio) |  |
| CP-05 | prise d'un instantané | 35 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 390 ns | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 217 ns |  |
| CP-04 | parcours de tous les triplets (index) | 448 363 942 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 39 633 454 triplets/s (25.2 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 11.4 µs, médiane 10.8 µs, 99ᵉ centile 33.9 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 13.9 µs, médiane 13.3 µs, 99ᵉ centile 32.1 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 17.6 µs, médiane 16.6 µs, 99ᵉ centile 40.8 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 118.3 µs, médiane 115.3 µs, 99ᵉ centile 172.3 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 2.9 ms (34 933 058 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.5 ms (28 478 045 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 33.5 ms (2 987 875 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 149.5 ms (668 818 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 5.7 µs sur le magasin chargé, 5.6 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 712 578 triplets/s (583.9 ms) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 395.0 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.8 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 155.1 ms |  |
| — | écriture d'un point de contrôle | 70.1 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 132.0 ms (1.31 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |
