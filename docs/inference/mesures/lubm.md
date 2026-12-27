## 1 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites, chargés en 0.1 s. Durées médianes sur 7 exécutions.

### Calcul des triplets déduits

| Régime | Triplets déduits | Tours | Durée du calcul | Mémoire des déduits | Mémoire résidente du serveur |
|---|---:|---:|---:|---:|---:|
| simple | — | — | — | — | 15 Mio |
| rdfs | 88 889 | 4 | 0.61 s | 6.1 Mio | 29 Mio |
| rhodf | 32 173 | 3 | 0.23 s | 2.2 Mio | 34 Mio |

La mémoire résidente est relevée après les requêtes du régime ; les régimes se suivent dans le même
processus, qui garde les fermetures des précédents.

### Requêtes, fermeture acquise

| Requête | | Réponses simple | Réponses rdfs | Réponses rhodf | Durée simple | Durée rdfs | Durée rhodf |
|---|---|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 1 | 1 | 0.42 ms | 0.49 ms | 0.36 ms |
| L2 | triangle étudiant, université, département | 53 | 53 | 53 | 0.97 ms | 1.05 ms | 0.90 ms |
| L3 | publications d'un auteur | 5 | 5 | 5 | 0.33 ms | 0.32 ms | 0.45 ms |
| L4 | professeurs d'un département | 0 | 28 | 28 | 0.41 ms | 0.71 ms | 0.63 ms |
| L5 | personnes membres d'un département | 0 | 442 | 442 | 0.37 ms | 0.68 ms | 0.69 ms |
| L6 | tous les étudiants | 0 | 10 129 | 10 129 | 0.41 ms | 2.25 ms | 1.99 ms |
| L7 | étudiants des cours d'un enseignant | 0 | 42 | 42 | 0.44 ms | 0.57 ms | 0.47 ms |
| L8 | étudiants d'une université et leur adresse | 0 | 10 129 | 10 129 | 0.50 ms | 12.03 ms | 9.92 ms |
| L9 | triangle étudiant, directeur, cours | 0 | 245 | 245 | 0.38 ms | 6.72 ms | 6.10 ms |
| L10 | étudiants d'un cours | 0 | 1 | 1 | 0.49 ms | 0.46 ms | 0.33 ms |
| L13 | diplômés d'une université | 0 | 97 | 97 | 0.46 ms | 0.51 ms | 0.62 ms |
| L14 | tous les étudiants de premier cycle | 7 606 | 7 606 | 7 606 | 1.75 ms | 1.32 ms | 1.44 ms |

