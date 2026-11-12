Jeu de données : 10 000 000 triplets (1 000 000 personnes), 998 Mio de N-Triples.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 690 783 triplets/s (998 Mio en 5.91 s) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 85 octets par triplet (813 Mio) |  |
| CP-05 | prise d'un instantané | 34 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 799 ns | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 437 ns |  |
| CP-04 | parcours de tous les triplets (index) | 281 818 293 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 40 142 569 triplets/s (249.1 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 13.6 µs, médiane 13.0 µs, 99ᵉ centile 29.8 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 18.6 µs, médiane 18.0 µs, 99ᵉ centile 37.9 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 25.0 µs, médiane 23.8 µs, 99ᵉ centile 51.1 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 202.7 µs, médiane 201.0 µs, 99ᵉ centile 267.1 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 27.6 ms (36 267 366 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 34.4 ms (29 100 273 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 326.3 ms (3 064 390 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 2.89 s (345 747 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 5.9 µs sur le magasin chargé, 5.4 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 475 841 triplets/s (6.78 s) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 350.3 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 8.0 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 1.70 s |  |
| — | écriture d'un point de contrôle | 604.1 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 1.72 s (1.72 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |
