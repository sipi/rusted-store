Jeu de données : 10 000 000 triplets (1 000 000 personnes), 998 Mio de N-Triples.
Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, linux x86_64.

| Id | Mesure | Résultat | Objectif |
|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 493 714 triplets/s (998 Mio en 6.69 s) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 85 octets par triplet (813 Mio) |  |
| CP-05 | prise d'un instantané | 35 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 1.0 µs | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 508 ns |  |
| CP-04 | parcours de tous les triplets (index) | 220 531 145 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 35 901 795 triplets/s (278.5 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 15.5 µs, médiane 13.8 µs, 99ᵉ centile 39.9 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 22.3 µs, médiane 19.7 µs, 99ᵉ centile 48.6 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 27.9 µs, médiane 26.0 µs, 99ᵉ centile 58.1 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 243.8 µs, médiane 240.4 µs, 99ᵉ centile 343.6 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 31.0 ms (32 307 810 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 39.7 ms (25 183 841 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 367.0 ms (2 724 823 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 3.71 s (269 722 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 6.2 µs sur le magasin chargé, 6.2 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 297 240 triplets/s (7.71 s) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 405.5 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 8.6 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 1.95 s |  |
| — | écriture d'un point de contrôle | 720.7 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 1.84 s (1.84 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |
