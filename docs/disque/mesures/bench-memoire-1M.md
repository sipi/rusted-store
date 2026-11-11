Jeu de données : 1 000 000 triplets (100 000 personnes), 98 Mio de N-Triples.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 2 333 311 triplets/s (98 Mio en 428.6 ms) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 88 octets par triplet (83 Mio) |  |
| CP-05 | prise d'un instantané | 31 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 345 ns | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 168 ns |  |
| CP-04 | parcours de tous les triplets (index) | 486 942 159 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 44 076 191 triplets/s (22.7 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 10.1 µs, médiane 9.2 µs, 99ᵉ centile 27.1 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 13.1 µs, médiane 11.8 µs, 99ᵉ centile 33.9 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 15.0 µs, médiane 14.0 µs, 99ᵉ centile 40.6 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 108.5 µs, médiane 105.0 µs, 99ᵉ centile 156.6 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 2.6 ms (39 192 447 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 3.0 ms (33 165 098 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 30.0 ms (3 334 602 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 135.0 ms (740 764 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 4.8 µs sur le magasin chargé, 5.0 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 926 693 triplets/s (519.0 ms) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 313.9 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 6.4 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 134.2 ms |  |
| — | écriture d'un point de contrôle | 59.6 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 131.6 ms (1.31 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |
