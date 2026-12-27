## 1 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites, chargés en 0.1 s. Durées médianes sur 7 exécutions.

### Calcul des triplets déduits

| Régime | Triplets déduits | Tours | Durée du calcul | Mémoire des déduits | Mémoire résidente du serveur |
|---|---:|---:|---:|---:|---:|
| simple | — | — | — | — | 15 Mio |
| rdfs | 88 889 | 4 | 0.69 s | 6.1 Mio | 30 Mio |
| rhodf | 32 173 | 3 | 0.22 s | 2.2 Mio | 34 Mio |

La mémoire résidente est relevée après les requêtes du régime ; les régimes se suivent dans le même
processus, qui garde les fermetures des précédents.

### Requêtes, fermeture acquise

| Requête | | Réponses simple | Réponses rdfs | Réponses rhodf | Durée simple | Durée rdfs | Durée rhodf |
|---|---|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 1 | 1 | 0.43 ms | 0.48 ms | 0.45 ms |
| L2 | triangle étudiant, université, département | 53 | 53 | 53 | 0.79 ms | 1.19 ms | 1.22 ms |
| L3 | publications d'un auteur | 5 | 5 | 5 | 0.33 ms | 0.40 ms | 0.46 ms |
| L4 | professeurs d'un département | 0 | 28 | 28 | 0.26 ms | 0.54 ms | 0.62 ms |
| L5 | personnes membres d'un département | 0 | 442 | 442 | 0.19 ms | 0.58 ms | 0.75 ms |
| L6 | tous les étudiants | 0 | 10 129 | 10 129 | 0.20 ms | 1.81 ms | 1.92 ms |
| L7 | étudiants des cours d'un enseignant | 0 | 42 | 42 | 0.19 ms | 0.54 ms | 0.47 ms |
| L8 | étudiants d'une université et leur adresse | 0 | 10 129 | 10 129 | 0.20 ms | 12.77 ms | 11.52 ms |
| L9 | triangle étudiant, directeur, cours | 0 | 245 | 245 | 0.43 ms | 6.49 ms | 5.80 ms |
| L10 | étudiants d'un cours | 0 | 1 | 1 | 0.17 ms | 0.39 ms | 0.51 ms |
| L13 | diplômés d'une université | 0 | 97 | 97 | 0.28 ms | 0.58 ms | 0.65 ms |
| L14 | tous les étudiants de premier cycle | 7 606 | 7 606 | 7 606 | 1.50 ms | 1.45 ms | 1.49 ms |

## 5 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites, chargés en 0.4 s. Durées médianes sur 7 exécutions.

### Calcul des triplets déduits

| Régime | Triplets déduits | Tours | Durée du calcul | Mémoire des déduits | Mémoire résidente du serveur |
|---|---:|---:|---:|---:|---:|
| simple | — | — | — | — | 56 Mio |
| rdfs | 378 369 | 4 | 3.38 s | 26.0 Mio | 102 Mio |
| rhodf | 139 827 | 3 | 1.22 s | 9.6 Mio | 127 Mio |

La mémoire résidente est relevée après les requêtes du régime ; les régimes se suivent dans le même
processus, qui garde les fermetures des précédents.

### Requêtes, fermeture acquise

| Requête | | Réponses simple | Réponses rdfs | Réponses rhodf | Durée simple | Durée rdfs | Durée rhodf |
|---|---|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 1 | 1 | 0.54 ms | 0.41 ms | 0.42 ms |
| L2 | triangle étudiant, université, département | 247 | 247 | 247 | 11.15 ms | 19.43 ms | 19.59 ms |
| L3 | publications d'un auteur | 5 | 5 | 5 | 0.45 ms | 0.37 ms | 0.42 ms |
| L4 | professeurs d'un département | 0 | 28 | 28 | 0.42 ms | 0.54 ms | 0.53 ms |
| L5 | personnes membres d'un département | 0 | 442 | 442 | 0.49 ms | 0.64 ms | 0.69 ms |
| L6 | tous les étudiants | 0 | 44 144 | 44 144 | 0.39 ms | 8.20 ms | 8.17 ms |
| L7 | étudiants des cours d'un enseignant | 0 | 42 | 42 | 0.39 ms | 0.32 ms | 0.53 ms |
| L8 | étudiants d'une université et leur adresse | 0 | 10 129 | 10 129 | 0.39 ms | 14.41 ms | 9.93 ms |
| L9 | triangle étudiant, directeur, cours | 0 | 1 182 | 1 182 | 0.26 ms | 23.07 ms | 21.10 ms |
| L10 | étudiants d'un cours | 0 | 1 | 1 | 0.28 ms | 0.38 ms | 0.43 ms |
| L13 | diplômés d'une université | 0 | 441 | 441 | 0.25 ms | 0.96 ms | 1.00 ms |
| L14 | tous les étudiants de premier cycle | 32 998 | 32 998 | 32 998 | 5.95 ms | 4.19 ms | 4.09 ms |

## 1 université(s), mode disk

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites, chargés en 0.1 s. Durées médianes sur 7 exécutions.

### Calcul des triplets déduits

| Régime | Triplets déduits | Tours | Durée du calcul | Mémoire des déduits | Mémoire résidente du serveur |
|---|---:|---:|---:|---:|---:|
| simple | — | — | — | — | 9 Mio |
| rdfs | 88 889 | 4 | 0.85 s | 6.1 Mio | 27 Mio |
| rhodf | 32 173 | 3 | 0.34 s | 2.2 Mio | 32 Mio |

La mémoire résidente est relevée après les requêtes du régime ; les régimes se suivent dans le même
processus, qui garde les fermetures des précédents.

### Requêtes, fermeture acquise

| Requête | | Réponses simple | Réponses rdfs | Réponses rhodf | Durée simple | Durée rdfs | Durée rhodf |
|---|---|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 1 | 1 | 0.48 ms | 0.51 ms | 0.50 ms |
| L2 | triangle étudiant, université, département | 53 | 53 | 53 | 1.15 ms | 1.59 ms | 1.44 ms |
| L3 | publications d'un auteur | 5 | 5 | 5 | 0.39 ms | 0.49 ms | 0.33 ms |
| L4 | professeurs d'un département | 0 | 28 | 28 | 0.47 ms | 0.63 ms | 0.62 ms |
| L5 | personnes membres d'un département | 0 | 442 | 442 | 0.48 ms | 0.75 ms | 0.70 ms |
| L6 | tous les étudiants | 0 | 10 129 | 10 129 | 0.33 ms | 2.69 ms | 2.01 ms |
| L7 | étudiants des cours d'un enseignant | 0 | 42 | 42 | 0.46 ms | 0.56 ms | 0.28 ms |
| L8 | étudiants d'une université et leur adresse | 0 | 10 129 | 10 129 | 0.33 ms | 15.90 ms | 12.04 ms |
| L9 | triangle étudiant, directeur, cours | 0 | 245 | 245 | 0.32 ms | 7.67 ms | 7.27 ms |
| L10 | étudiants d'un cours | 0 | 1 | 1 | 0.29 ms | 0.47 ms | 0.46 ms |
| L13 | diplômés d'une université | 0 | 97 | 97 | 0.23 ms | 0.66 ms | 0.69 ms |
| L14 | tous les étudiants de premier cycle | 7 606 | 7 606 | 7 606 | 2.54 ms | 1.75 ms | 1.80 ms |

## 20 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 2 586 273 triplets explicites, chargés en 2.6 s. Durées médianes sur 3 exécutions.

### Calcul des triplets déduits

| Régime | Triplets déduits | Tours | Durée du calcul | Mémoire des déduits | Mémoire résidente du serveur |
|---|---:|---:|---:|---:|---:|
| simple | — | — | — | — | 235 Mio |
| rdfs | 1 755 668 | 4 | 15.29 s | 120.6 Mio | 375 Mio |
| rhodf | 651 411 | 3 | 5.25 s | 44.7 Mio | 427 Mio |

La mémoire résidente est relevée après les requêtes du régime ; les régimes se suivent dans le même
processus, qui garde les fermetures des précédents.

### Requêtes, fermeture acquise

| Requête | | Réponses simple | Réponses rdfs | Réponses rhodf | Durée simple | Durée rdfs | Durée rhodf |
|---|---|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 1 | 1 | 0.47 ms | 0.56 ms | 0.36 ms |
| L2 | triangle étudiant, université, département | 1 076 | 1 076 | 1 076 | 57.64 ms | 106.85 ms | 100.49 ms |
| L3 | publications d'un auteur | 5 | 5 | 5 | 0.58 ms | 0.60 ms | 0.42 ms |
| L4 | professeurs d'un département | 0 | 28 | 28 | 0.52 ms | 0.65 ms | 0.61 ms |
| L5 | personnes membres d'un département | 0 | 442 | 442 | 0.45 ms | 0.81 ms | 0.81 ms |
| L6 | tous les étudiants | 0 | 207 989 | 207 989 | 0.43 ms | 34.13 ms | 42.11 ms |
| L7 | étudiants des cours d'un enseignant | 0 | 42 | 42 | 0.55 ms | 0.64 ms | 0.39 ms |
| L8 | étudiants d'une université et leur adresse | 0 | 10 129 | 10 129 | 0.57 ms | 15.25 ms | 13.74 ms |
| L9 | triangle étudiant, directeur, cours | 0 | 5 457 | 5 457 | 0.59 ms | 166.20 ms | 132.75 ms |
| L10 | étudiants d'un cours | 0 | 1 | 1 | 0.50 ms | 0.62 ms | 0.47 ms |
| L13 | diplômés d'une université | 0 | 1 848 | 1 848 | 0.74 ms | 4.32 ms | 3.19 ms |
| L14 | tous les étudiants de premier cycle | 156 990 | 156 990 | 156 990 | 28.08 ms | 25.79 ms | 24.64 ms |

