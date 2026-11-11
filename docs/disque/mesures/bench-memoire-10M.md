Jeu de données : 10 000 000 triplets (1 000 000 personnes), 998 Mio de N-Triples.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 809 674 triplets/s (998 Mio en 5.53 s) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 85 octets par triplet (813 Mio) |  |
| CP-05 | prise d'un instantané | 30 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 804 ns | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 433 ns |  |
| CP-04 | parcours de tous les triplets (index) | 295 504 214 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 44 146 490 triplets/s (226.5 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 11.5 µs, médiane 11.1 µs, 99ᵉ centile 26.2 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 16.0 µs, médiane 15.3 µs, 99ᵉ centile 34.8 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 20.7 µs, médiane 19.4 µs, 99ᵉ centile 44.9 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 168.3 µs, médiane 164.7 µs, 99ᵉ centile 217.8 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 25.4 ms (39 405 941 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 33.2 ms (30 081 197 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 288.0 ms (3 471 755 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 2.51 s (397 805 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 5.1 µs sur le magasin chargé, 4.6 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 549 335 triplets/s (6.45 s) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 340.0 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.1 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 1.67 s |  |
| — | écriture d'un point de contrôle | 527.3 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 1.65 s (1.65 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |
