# Le moteur arrière face au moteur incrémental

Sorties de `python3 bench/backward.py --universities N [--storage disk] [--runs R] --report …`, sur le jeu de
type LUBM du projet (`bench/lubm.py`), avec l'exécutable de la troisième étape de la version optimisée
([I8](../08-chainage-arriere.md)). Le moteur incrémental calcule les triplets déduits, les garde et les tient
à jour ; le moteur arrière (`--entailment-engine backward`) n'en garde aucun et prouve à la demande ceux
qu'un motif demande. Les durées dépendent de la machine — partagée, deux cœurs virtuels — : ce sont les
rapports qui se lisent. Le commentaire est en [I8.7](../08-chainage-arriere.md#i87-mesures).

Le script compare aussi les réponses : chaque requête doit rendre le même nombre de lignes sous les deux
moteurs, et, après la suite d'écritures, tout ce que rendent les deux serveurs est comparé par une
empreinte ; il échoue au premier écart.

## 1 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites, chargés en 0.1 s. Durées médianes sur 5 exécutions.

### Une commande, magasin fermé

Durée du processus `rusted query`, sous `rdfs` : ouverture du magasin, réponse, arrêt. Le moteur incrémental
calcule les triplets déduits (« calcul », `--entailment-save off`) ou les relit du fichier qu'une commande
précédente a écrit (« relecture » ; ce fichier pèse 2.0 Mio) ; le moteur arrière les prouve.

| Requête | | Réponses | Sans inférence | Incrémental, calcul | Incrémental, relecture | Arrière |
|---|---|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 32.7 ms | 299 ms | 40.1 ms | 30.2 ms |
| L2 | triangle étudiant, université, département | 53 | 25.3 ms | 283 ms | 52.9 ms | 42.7 ms |
| L3 | publications d'un auteur | 5 | 29.0 ms | 284 ms | 38.2 ms | 31.6 ms |
| L4 | professeurs d'un département | 28 | 33.8 ms | 299 ms | 46.2 ms | 33.7 ms |
| L5 | personnes membres d'un département | 442 | 27.7 ms | 289 ms | 39.0 ms | 33.2 ms |
| L6 | tous les étudiants | 10 129 | 25.8 ms | 285 ms | 44.3 ms | 61.6 ms |
| L7 | étudiants des cours d'un enseignant | 42 | 25.1 ms | 284 ms | 44.4 ms | 31.2 ms |
| L8 | étudiants d'une université et leur adresse | 10 129 | 26.7 ms | 314 ms | 68.5 ms | 106 ms |
| L9 | triangle étudiant, directeur, cours | 245 | 27.4 ms | 308 ms | 62.6 ms | 89.2 ms |
| L10 | étudiants d'un cours | 1 | 34.0 ms | 336 ms | 39.4 ms | 27.9 ms |
| L13 | diplômés d'une université | 97 | 29.3 ms | 296 ms | 38.7 ms | 34.2 ms |
| L14 | tous les étudiants de premier cycle | 7 606 | 28.9 ms | 332 ms | 47.1 ms | 38.6 ms |

### Un serveur

Durée de chaque requête, le serveur en régime : sous le moteur incrémental, la fermeture est acquise.

| Requête | | Réponses | Incrémental, rdfs | Arrière, rdfs | Rapport | Incrémental, rhodf | Arrière, rhodf | Rapport |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 0.59 ms | 0.57 ms | 1.0 | 0.46 ms | 0.57 ms | 1.2 |
| L2 | triangle étudiant, université, département | 53 | 2.62 ms | 14.0 ms | 5.4 | 2.44 ms | 13.4 ms | 5.5 |
| L3 | publications d'un auteur | 5 | 0.52 ms | 0.64 ms | 1.2 | 0.61 ms | 0.64 ms | 1.0 |
| L4 | professeurs d'un département | 28 | 0.82 ms | 1.23 ms | 1.5 | 0.69 ms | 1.75 ms | 2.5 |
| L5 | personnes membres d'un département | 442 | 1.27 ms | 5.64 ms | 4.4 | 1.08 ms | 4.56 ms | 4.2 |
| L6 | tous les étudiants | 10 129 | 2.86 ms | 16.4 ms | 5.7 | 2.39 ms | 16.6 ms | 6.9 |
| L7 | étudiants des cours d'un enseignant | 42 | 0.65 ms | 0.58 ms | 0.9 | 0.58 ms | 0.85 ms | 1.5 |
| L8 | étudiants d'une université et leur adresse | 10 129 | 23.8 ms | 97.5 ms | 4.1 | 18.4 ms | 60.2 ms | 3.3 |
| L9 | triangle étudiant, directeur, cours | 245 | 16.4 ms | 41.6 ms | 2.5 | 12.5 ms | 31.1 ms | 2.5 |
| L10 | étudiants d'un cours | 1 | 0.48 ms | 0.50 ms | 1.0 | 0.48 ms | 0.57 ms | 1.2 |
| L13 | diplômés d'une université | 97 | 0.54 ms | 1.06 ms | 2.0 | 0.67 ms | 1.07 ms | 1.6 |
| L14 | tous les étudiants de premier cycle | 7 606 | 2.23 ms | 7.29 ms | 3.3 | 2.56 ms | 3.71 ms | 1.5 |

Première requête sous `rdfs` (toutes les personnes) : 0.46 s sous le moteur incrémental, qui
calcule la fermeture ; 0.05 s sous le moteur arrière.

### Sujet par sujet, et toute la fermeture

| Question | Réponses | Incrémental | Arrière | Rapport |
|---|---:|---:|---:|---:|
| tout ce qu'on sait d'un professeur | 23 | 0.40 ms | 1.26 ms | 3.2 |
| tous les types d'un professeur | 6 | 0.57 ms | 0.84 ms | 1.5 |
| tout ce qu'on sait des professeurs d'un département | 709 | 0.95 ms | 7.83 ms | 8.3 |
| tous les types de chaque étudiant | 1 | 36.0 ms | 323 ms | 9.0 |
| tous les triplets | 1 | 10.0 ms | 253 ms | 25.2 |
| tous les types de tous les sujets | 1 | 5.42 ms | 383 ms | 70.7 |
| toutes les paires de sous-classes | 118 | 0.57 ms | 260 ms | 453.6 |
| toutes les propriétés | 35 | 0.42 ms | 277 ms | 665.1 |

### Mémoire résidente du serveur

Le moteur arrière ne garde rien, mais l'allocateur de la glibc retient, fil par fil, la mémoire que les
requêtes ont rendue ; la troisième colonne est le même serveur lancé avec `MALLOC_ARENA_MAX=2`.

| | Incrémental | Arrière | Arrière, deux arènes |
|---|---:|---:|---:|
| à l'ouverture | 15 Mio | 15 Mio | 15 Mio |
| après les requêtes LUBM, sous `rdfs` puis `rhodf` | 37 Mio | 43 Mio | 20 Mio |
| après les questions qui demandent la fermeture | 37 Mio | 28 Mio | 20 Mio |

### Écrire, puis interroger

Durée de l'écriture, puis de deux requêtes sous `rdfs` : une sélective — les personnes membres d'un
département (L5) — et une qui lit une relation entière — le nombre de personnes.

| Écriture | Écriture, incr. | Écriture, arrière | L5, incr. | L5, arrière | Personnes, incr. | Personnes, arrière |
|---|---:|---:|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 0.96 ms | 1.03 ms | 1.88 ms | 6.52 ms | 1.40 ms | 44.5 ms |
| retrait de ces 3 triplets | 0.60 ms | 0.69 ms | 1.91 ms | 4.54 ms | 1.70 ms | 35.6 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 19.0 ms | 13.9 ms | 28.0 ms | 9.79 ms | 1.59 ms | 46.2 ms |
| retrait de ces 3 000 triplets | 18.8 ms | 22.6 ms | 90.1 ms | 6.55 ms | 1.51 ms | 36.0 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 157 ms | 107 ms | 206 ms | 71.5 ms | 1.48 ms | 57.6 ms |
| retrait de ces 30 000 triplets | 117 ms | 137 ms | 327 ms | 4.65 ms | 1.06 ms | 33.9 ms |
| retrait d'une sous-classe du schéma | 0.46 ms | 0.85 ms | 64.0 ms | 6.34 ms | 1.12 ms | 45.7 ms |
| ajout de cette sous-classe | 0.50 ms | 0.77 ms | 2.50 ms | 5.82 ms | 0.98 ms | 48.0 ms |
| retrait d'un domaine du schéma | 0.36 ms | 0.88 ms | 155 ms | 4.54 ms | 1.02 ms | 30.6 ms |
| ajout de ce domaine | 0.47 ms | 0.67 ms | 3.72 ms | 3.91 ms | 0.88 ms | 39.9 ms |
| INSERT … WHERE sur des triplets déduits | 0.55 ms | 1.12 ms | 1.02 ms | 5.30 ms | 1.38 ms | 42.1 ms |
| DELETE … WHERE sur des triplets déduits | 0.70 ms | 1.29 ms | 1.66 ms | 5.11 ms | 0.96 ms | 36.1 ms |

Après ces écritures, les deux moteurs rendent les mêmes 180 953 triplets sous `rdfs` (même empreinte).

## 5 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites, chargés en 0.4 s. Durées médianes sur 5 exécutions.

### Une commande, magasin fermé

Durée du processus `rusted query`, sous `rdfs` : ouverture du magasin, réponse, arrêt. Le moteur incrémental
calcule les triplets déduits (« calcul », `--entailment-save off`) ou les relit du fichier qu'une commande
précédente a écrit (« relecture » ; ce fichier pèse 8.7 Mio) ; le moteur arrière les prouve.

| Requête | | Réponses | Sans inférence | Incrémental, calcul | Incrémental, relecture | Arrière |
|---|---|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 116 ms | 1387 ms | 200 ms | 151 ms |
| L2 | triangle étudiant, université, département | 247 | 153 ms | 1712 ms | 276 ms | 358 ms |
| L3 | publications d'un auteur | 5 | 153 ms | 1595 ms | 228 ms | 169 ms |
| L4 | professeurs d'un département | 28 | 130 ms | 1729 ms | 219 ms | 164 ms |
| L5 | personnes membres d'un département | 442 | 141 ms | 1796 ms | 219 ms | 177 ms |
| L6 | tous les étudiants | 44 144 | 144 ms | 1686 ms | 218 ms | 293 ms |
| L7 | étudiants des cours d'un enseignant | 42 | 148 ms | 1427 ms | 175 ms | 133 ms |
| L8 | étudiants d'une université et leur adresse | 10 129 | 114 ms | 1278 ms | 173 ms | 221 ms |
| L9 | triangle étudiant, directeur, cours | 1 182 | 134 ms | 1424 ms | 243 ms | 287 ms |
| L10 | étudiants d'un cours | 1 | 142 ms | 1306 ms | 196 ms | 147 ms |
| L13 | diplômés d'une université | 441 | 128 ms | 1305 ms | 167 ms | 147 ms |
| L14 | tous les étudiants de premier cycle | 32 998 | 127 ms | 1297 ms | 160 ms | 148 ms |

### Un serveur

Durée de chaque requête, le serveur en régime : sous le moteur incrémental, la fermeture est acquise.

| Requête | | Réponses | Incrémental, rdfs | Arrière, rdfs | Rapport | Incrémental, rhodf | Arrière, rhodf | Rapport |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 0.48 ms | 0.39 ms | 0.8 | 0.35 ms | 0.67 ms | 1.9 |
| L2 | triangle étudiant, université, département | 247 | 46.6 ms | 116 ms | 2.5 | 43.6 ms | 122 ms | 2.8 |
| L3 | publications d'un auteur | 5 | 0.32 ms | 0.47 ms | 1.5 | 0.35 ms | 0.42 ms | 1.2 |
| L4 | professeurs d'un département | 28 | 0.46 ms | 0.98 ms | 2.2 | 0.59 ms | 1.21 ms | 2.0 |
| L5 | personnes membres d'un département | 442 | 0.74 ms | 4.17 ms | 5.6 | 0.86 ms | 5.87 ms | 6.8 |
| L6 | tous les étudiants | 44 144 | 8.35 ms | 78.5 ms | 9.4 | 9.23 ms | 77.1 ms | 8.4 |
| L7 | étudiants des cours d'un enseignant | 42 | 0.39 ms | 0.84 ms | 2.2 | 0.69 ms | 0.79 ms | 1.1 |
| L8 | étudiants d'une université et leur adresse | 10 129 | 18.1 ms | 86.0 ms | 4.8 | 27.3 ms | 92.8 ms | 3.4 |
| L9 | triangle étudiant, directeur, cours | 1 182 | 64.7 ms | 146 ms | 2.3 | 60.8 ms | 150 ms | 2.5 |
| L10 | étudiants d'un cours | 1 | 0.32 ms | 0.51 ms | 1.6 | 0.54 ms | 0.41 ms | 0.8 |
| L13 | diplômés d'une université | 441 | 1.32 ms | 5.13 ms | 3.9 | 1.69 ms | 5.29 ms | 3.1 |
| L14 | tous les étudiants de premier cycle | 32 998 | 5.91 ms | 15.6 ms | 2.6 | 6.63 ms | 16.6 ms | 2.5 |

Première requête sous `rdfs` (toutes les personnes) : 1.16 s sous le moteur incrémental, qui
calcule la fermeture ; 0.18 s sous le moteur arrière.

### Sujet par sujet, et toute la fermeture

| Question | Réponses | Incrémental | Arrière | Rapport |
|---|---:|---:|---:|---:|
| tout ce qu'on sait d'un professeur | 23 | 0.48 ms | 1.61 ms | 3.4 |
| tous les types d'un professeur | 6 | 0.49 ms | 1.20 ms | 2.5 |
| tout ce qu'on sait des professeurs d'un département | 709 | 0.76 ms | 7.56 ms | 10.0 |
| tous les types de chaque étudiant | 1 | 158 ms | 1426 ms | 9.0 |
| tous les triplets | 1 | 31.9 ms | 1124 ms | 35.2 |
| tous les types de tous les sujets | 1 | 14.4 ms | 1091 ms | 75.9 |
| toutes les paires de sous-classes | 118 | 0.42 ms | 1117 ms | 2691.0 |
| toutes les propriétés | 35 | 0.32 ms | 1152 ms | 3598.2 |

### Mémoire résidente du serveur

Le moteur arrière ne garde rien, mais l'allocateur de la glibc retient, fil par fil, la mémoire que les
requêtes ont rendue ; la troisième colonne est le même serveur lancé avec `MALLOC_ARENA_MAX=2`.

| | Incrémental | Arrière | Arrière, deux arènes |
|---|---:|---:|---:|
| à l'ouverture | 54 Mio | 54 Mio | 54 Mio |
| après les requêtes LUBM, sous `rdfs` puis `rhodf` | 134 Mio | 131 Mio | 70 Mio |
| après les questions qui demandent la fermeture | 134 Mio | 117 Mio | 102 Mio |

### Écrire, puis interroger

Durée de l'écriture, puis de deux requêtes sous `rdfs` : une sélective — les personnes membres d'un
département (L5) — et une qui lit une relation entière — le nombre de personnes.

| Écriture | Écriture, incr. | Écriture, arrière | L5, incr. | L5, arrière | Personnes, incr. | Personnes, arrière |
|---|---:|---:|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 0.72 ms | 0.81 ms | 1.27 ms | 4.39 ms | 2.35 ms | 162 ms |
| retrait de ces 3 triplets | 0.42 ms | 0.65 ms | 1.37 ms | 4.70 ms | 2.27 ms | 169 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 10.2 ms | 10.8 ms | 11.8 ms | 6.60 ms | 2.62 ms | 176 ms |
| retrait de ces 3 000 triplets | 10.1 ms | 10.3 ms | 87.5 ms | 4.49 ms | 2.60 ms | 163 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 98.7 ms | 133 ms | 148 ms | 58.9 ms | 2.73 ms | 214 ms |
| retrait de ces 30 000 triplets | 99.7 ms | 113 ms | 1191 ms | 7.70 ms | 2.65 ms | 164 ms |
| retrait d'une sous-classe du schéma | 0.45 ms | 0.61 ms | 303 ms | 4.23 ms | 2.46 ms | 154 ms |
| ajout de cette sous-classe | 0.43 ms | 0.52 ms | 6.85 ms | 4.03 ms | 2.19 ms | 158 ms |
| retrait d'un domaine du schéma | 0.47 ms | 0.73 ms | 705 ms | 5.47 ms | 2.33 ms | 148 ms |
| ajout de ce domaine | 0.56 ms | 0.60 ms | 13.3 ms | 4.20 ms | 2.39 ms | 169 ms |
| INSERT … WHERE sur des triplets déduits | 1.10 ms | 1.24 ms | 1.42 ms | 4.32 ms | 2.31 ms | 163 ms |
| DELETE … WHERE sur des triplets déduits | 0.72 ms | 1.39 ms | 2.49 ms | 4.04 ms | 2.11 ms | 154 ms |

Après ces écritures, les deux moteurs rendent les mêmes 788 875 triplets sous `rdfs` (même empreinte).

## 5 université(s), mode disk

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites, chargés en 0.7 s. Durées médianes sur 3 exécutions.

### Une commande, magasin fermé

Durée du processus `rusted query`, sous `rdfs` : ouverture du magasin, réponse, arrêt. Le moteur incrémental
calcule les triplets déduits (« calcul », `--entailment-save off`) ou les relit du fichier qu'une commande
précédente a écrit (« relecture » ; ce fichier pèse 8.7 Mio) ; le moteur arrière les prouve.

| Requête | | Réponses | Sans inférence | Incrémental, calcul | Incrémental, relecture | Arrière |
|---|---|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 3.15 ms | 1436 ms | 48.8 ms | 26.0 ms |
| L2 | triangle étudiant, université, département | 247 | 35.4 ms | 1508 ms | 120 ms | 194 ms |
| L3 | publications d'un auteur | 5 | 2.97 ms | 1358 ms | 52.6 ms | 20.3 ms |
| L4 | professeurs d'un département | 28 | 3.26 ms | 1455 ms | 58.7 ms | 35.5 ms |
| L5 | personnes membres d'un département | 442 | 2.80 ms | 1414 ms | 49.1 ms | 29.4 ms |
| L6 | tous les étudiants | 44 144 | 2.91 ms | 1634 ms | 107 ms | 184 ms |
| L7 | étudiants des cours d'un enseignant | 42 | 3.56 ms | 1485 ms | 62.3 ms | 22.7 ms |
| L8 | étudiants d'une université et leur adresse | 10 129 | 3.70 ms | 1444 ms | 80.6 ms | 155 ms |
| L9 | triangle étudiant, directeur, cours | 1 182 | 3.52 ms | 1469 ms | 140 ms | 260 ms |
| L10 | étudiants d'un cours | 1 | 2.81 ms | 1392 ms | 50.5 ms | 21.0 ms |
| L13 | diplômés d'une université | 441 | 2.92 ms | 1642 ms | 76.1 ms | 41.9 ms |
| L14 | tous les étudiants de premier cycle | 32 998 | 22.5 ms | 1441 ms | 90.2 ms | 91.5 ms |

### Un serveur

Durée de chaque requête, le serveur en régime : sous le moteur incrémental, la fermeture est acquise.

| Requête | | Réponses | Incrémental, rdfs | Arrière, rdfs | Rapport | Incrémental, rhodf | Arrière, rhodf | Rapport |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 0.57 ms | 0.59 ms | 1.0 | 0.53 ms | 0.47 ms | 0.9 |
| L2 | triangle étudiant, université, département | 247 | 53.7 ms | 153 ms | 2.9 | 43.5 ms | 128 ms | 2.9 |
| L3 | publications d'un auteur | 5 | 0.51 ms | 0.44 ms | 0.9 | 0.46 ms | 0.42 ms | 0.9 |
| L4 | professeurs d'un département | 28 | 0.68 ms | 1.09 ms | 1.6 | 0.56 ms | 1.04 ms | 1.8 |
| L5 | personnes membres d'un département | 442 | 1.05 ms | 5.16 ms | 4.9 | 0.82 ms | 4.97 ms | 6.1 |
| L6 | tous les étudiants | 44 144 | 18.1 ms | 91.8 ms | 5.1 | 10.4 ms | 93.1 ms | 8.9 |
| L7 | étudiants des cours d'un enseignant | 42 | 0.84 ms | 0.74 ms | 0.9 | 0.43 ms | 0.65 ms | 1.5 |
| L8 | étudiants d'une université et leur adresse | 10 129 | 39.4 ms | 110 ms | 2.8 | 21.5 ms | 115 ms | 5.3 |
| L9 | triangle étudiant, directeur, cours | 1 182 | 66.7 ms | 177 ms | 2.7 | 48.6 ms | 172 ms | 3.5 |
| L10 | étudiants d'un cours | 1 | 0.38 ms | 0.46 ms | 1.2 | 0.43 ms | 0.63 ms | 1.4 |
| L13 | diplômés d'une université | 441 | 1.37 ms | 5.99 ms | 4.4 | 1.36 ms | 6.68 ms | 4.9 |
| L14 | tous les étudiants de premier cycle | 32 998 | 8.95 ms | 21.2 ms | 2.4 | 7.45 ms | 21.7 ms | 2.9 |

Première requête sous `rdfs` (toutes les personnes) : 1.41 s sous le moteur incrémental, qui
calcule la fermeture ; 0.30 s sous le moteur arrière.

### Sujet par sujet, et toute la fermeture

| Question | Réponses | Incrémental | Arrière | Rapport |
|---|---:|---:|---:|---:|
| tout ce qu'on sait d'un professeur | 23 | 0.43 ms | 1.36 ms | 3.1 |
| tous les types d'un professeur | 6 | 0.37 ms | 1.02 ms | 2.8 |
| tout ce qu'on sait des professeurs d'un département | 709 | 0.69 ms | 10.0 ms | 14.6 |
| tous les types de chaque étudiant | 1 | 113 ms | 1620 ms | 14.4 |
| tous les triplets | 1 | 33.2 ms | 1390 ms | 41.8 |
| tous les types de tous les sujets | 1 | 14.1 ms | 1378 ms | 97.5 |
| toutes les paires de sous-classes | 118 | 0.47 ms | 1403 ms | 2985.8 |
| toutes les propriétés | 35 | 0.41 ms | 1383 ms | 3377.3 |

### Mémoire résidente du serveur

Le moteur arrière ne garde rien, mais l'allocateur de la glibc retient, fil par fil, la mémoire que les
requêtes ont rendue ; la troisième colonne est le même serveur lancé avec `MALLOC_ARENA_MAX=2`.

| | Incrémental | Arrière | Arrière, deux arènes |
|---|---:|---:|---:|
| à l'ouverture | 4 Mio | 4 Mio | 4 Mio |
| après les requêtes LUBM, sous `rdfs` puis `rhodf` | 94 Mio | 61 Mio | 43 Mio |
| après les questions qui demandent la fermeture | 94 Mio | 241 Mio | 58 Mio |

### Écrire, puis interroger

Durée de l'écriture, puis de deux requêtes sous `rdfs` : une sélective — les personnes membres d'un
département (L5) — et une qui lit une relation entière — le nombre de personnes.

| Écriture | Écriture, incr. | Écriture, arrière | L5, incr. | L5, arrière | Personnes, incr. | Personnes, arrière |
|---|---:|---:|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 0.95 ms | 0.91 ms | 1.47 ms | 8.82 ms | 2.49 ms | 224 ms |
| retrait de ces 3 triplets | 0.54 ms | 0.65 ms | 1.69 ms | 5.65 ms | 2.17 ms | 215 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 13.5 ms | 13.3 ms | 13.5 ms | 9.03 ms | 2.88 ms | 272 ms |
| retrait de ces 3 000 triplets | 13.7 ms | 15.2 ms | 115 ms | 6.14 ms | 2.50 ms | 313 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 113 ms | 124 ms | 142 ms | 80.9 ms | 3.34 ms | 245 ms |
| retrait de ces 30 000 triplets | 131 ms | 169 ms | 1427 ms | 5.65 ms | 7.09 ms | 240 ms |
| retrait d'une sous-classe du schéma | 1.11 ms | 0.71 ms | 408 ms | 6.64 ms | 2.65 ms | 217 ms |
| ajout de cette sous-classe | 0.55 ms | 0.84 ms | 10.1 ms | 6.14 ms | 2.50 ms | 221 ms |
| retrait d'un domaine du schéma | 0.46 ms | 0.68 ms | 864 ms | 6.93 ms | 2.53 ms | 261 ms |
| ajout de ce domaine | 0.46 ms | 0.64 ms | 17.8 ms | 5.86 ms | 2.37 ms | 231 ms |
| INSERT … WHERE sur des triplets déduits | 0.96 ms | 1.27 ms | 1.64 ms | 5.40 ms | 2.29 ms | 231 ms |
| DELETE … WHERE sur des triplets déduits | 0.88 ms | 1.17 ms | 3.03 ms | 5.08 ms | 2.27 ms | 219 ms |

Après ces écritures, les deux moteurs rendent les mêmes 788 875 triplets sous `rdfs` (même empreinte).

## 20 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 2 586 273 triplets explicites, chargés en 2.5 s. Durées médianes sur 3 exécutions.

### Une commande, magasin fermé

Durée du processus `rusted query`, sous `rdfs` : ouverture du magasin, réponse, arrêt. Le moteur incrémental
calcule les triplets déduits (« calcul », `--entailment-save off`) ou les relit du fichier qu'une commande
précédente a écrit (« relecture » ; ce fichier pèse 40.2 Mio) ; le moteur arrière les prouve.

| Requête | | Réponses | Sans inférence | Incrémental, calcul | Incrémental, relecture | Arrière |
|---|---|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 547 ms | 6231 ms | 770 ms | 586 ms |
| L2 | triangle étudiant, université, département | 1 076 | 701 ms | 7374 ms | 1146 ms | 1360 ms |
| L3 | publications d'un auteur | 5 | 703 ms | 7445 ms | 862 ms | 652 ms |
| L4 | professeurs d'un département | 28 | 636 ms | 6514 ms | 805 ms | 616 ms |
| L5 | personnes membres d'un département | 442 | 582 ms | 6315 ms | 878 ms | 609 ms |
| L6 | tous les étudiants | 207 989 | 560 ms | 6461 ms | 1020 ms | 1043 ms |
| L7 | étudiants des cours d'un enseignant | 42 | 630 ms | 6348 ms | 786 ms | 572 ms |
| L8 | étudiants d'une université et leur adresse | 10 129 | 562 ms | 6262 ms | 774 ms | 663 ms |
| L9 | triangle étudiant, directeur, cours | 5 457 | 515 ms | 6578 ms | 1101 ms | 1320 ms |
| L10 | étudiants d'un cours | 1 | 577 ms | 6128 ms | 779 ms | 606 ms |
| L13 | diplômés d'une université | 1 848 | 560 ms | 6226 ms | 881 ms | 634 ms |
| L14 | tous les étudiants de premier cycle | 156 990 | 612 ms | 6819 ms | 872 ms | 689 ms |

### Un serveur

Durée de chaque requête, le serveur en régime : sous le moteur incrémental, la fermeture est acquise.

| Requête | | Réponses | Incrémental, rdfs | Arrière, rdfs | Rapport | Incrémental, rhodf | Arrière, rhodf | Rapport |
|---|---|---:|---:|---:|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 0.48 ms | 0.60 ms | 1.2 | 0.43 ms | 0.40 ms | 0.9 |
| L2 | triangle étudiant, université, département | 1 076 | 219 ms | 425 ms | 1.9 | 198 ms | 289 ms | 1.5 |
| L3 | publications d'un auteur | 5 | 0.53 ms | 0.85 ms | 1.6 | 0.56 ms | 0.48 ms | 0.9 |
| L4 | professeurs d'un département | 28 | 0.70 ms | 1.54 ms | 2.2 | 0.71 ms | 0.99 ms | 1.4 |
| L5 | personnes membres d'un département | 442 | 0.94 ms | 4.54 ms | 4.8 | 0.99 ms | 5.84 ms | 5.9 |
| L6 | tous les étudiants | 207 989 | 38.7 ms | 416 ms | 10.7 | 49.6 ms | 422 ms | 8.5 |
| L7 | étudiants des cours d'un enseignant | 42 | 0.57 ms | 1.03 ms | 1.8 | 0.56 ms | 0.70 ms | 1.2 |
| L8 | étudiants d'une université et leur adresse | 10 129 | 21.4 ms | 116 ms | 5.4 | 20.7 ms | 134 ms | 6.5 |
| L9 | triangle étudiant, directeur, cours | 5 457 | 397 ms | 707 ms | 1.8 | 312 ms | 642 ms | 2.1 |
| L10 | étudiants d'un cours | 1 | 0.45 ms | 0.68 ms | 1.5 | 0.49 ms | 0.59 ms | 1.2 |
| L13 | diplômés d'une université | 1 848 | 9.27 ms | 23.2 ms | 2.5 | 8.61 ms | 22.5 ms | 2.6 |
| L14 | tous les étudiants de premier cycle | 156 990 | 29.7 ms | 73.6 ms | 2.5 | 28.7 ms | 83.9 ms | 2.9 |

Première requête sous `rdfs` (toutes les personnes) : 5.75 s sous le moteur incrémental, qui
calcule la fermeture ; 1.14 s sous le moteur arrière.

### Sujet par sujet, et toute la fermeture

| Question | Réponses | Incrémental | Arrière | Rapport |
|---|---:|---:|---:|---:|
| tout ce qu'on sait d'un professeur | 23 | 0.43 ms | 1.22 ms | 2.8 |
| tous les types d'un professeur | 6 | 0.39 ms | 0.96 ms | 2.4 |
| tout ce qu'on sait des professeurs d'un département | 709 | 0.76 ms | 7.90 ms | 10.4 |
| tous les types de chaque étudiant | 1 | 689 ms | 6923 ms | 10.0 |
| tous les triplets | 1 | 144 ms | 5703 ms | 39.7 |
| tous les types de tous les sujets | 1 | 67.5 ms | 5411 ms | 80.2 |
| toutes les paires de sous-classes | 118 | 0.42 ms | 5549 ms | 13107.9 |
| toutes les propriétés | 35 | 0.37 ms | 5432 ms | 14596.1 |

### Mémoire résidente du serveur

Le moteur arrière ne garde rien, mais l'allocateur de la glibc retient, fil par fil, la mémoire que les
requêtes ont rendue ; la troisième colonne est le même serveur lancé avec `MALLOC_ARENA_MAX=2`.

| | Incrémental | Arrière | Arrière, deux arènes |
|---|---:|---:|---:|
| à l'ouverture | 233 Mio | 233 Mio | 233 Mio |
| après les requêtes LUBM, sous `rdfs` puis `rhodf` | 435 Mio | 306 Mio | 264 Mio |
| après les questions qui demandent la fermeture | 436 Mio | 285 Mio | 267 Mio |

### Écrire, puis interroger

Durée de l'écriture, puis de deux requêtes sous `rdfs` : une sélective — les personnes membres d'un
département (L5) — et une qui lit une relation entière — le nombre de personnes.

| Écriture | Écriture, incr. | Écriture, arrière | L5, incr. | L5, arrière | Personnes, incr. | Personnes, arrière |
|---|---:|---:|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 1.17 ms | 1.15 ms | 1.66 ms | 6.76 ms | 13.0 ms | 1096 ms |
| retrait de ces 3 triplets | 0.78 ms | 0.63 ms | 2.11 ms | 4.44 ms | 12.5 ms | 1037 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 14.1 ms | 10.1 ms | 16.3 ms | 6.58 ms | 11.1 ms | 1114 ms |
| retrait de ces 3 000 triplets | 13.0 ms | 10.7 ms | 124 ms | 4.67 ms | 8.82 ms | 1100 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 116 ms | 113 ms | 125 ms | 86.3 ms | 12.0 ms | 1209 ms |
| retrait de ces 30 000 triplets | 109 ms | 102 ms | 1009 ms | 4.68 ms | 8.63 ms | 1070 ms |
| retrait d'une sous-classe du schéma | 0.57 ms | 0.54 ms | 1428 ms | 4.24 ms | 9.04 ms | 998 ms |
| ajout de cette sous-classe | 0.49 ms | 0.61 ms | 29.2 ms | 4.07 ms | 8.69 ms | 1024 ms |
| retrait d'un domaine du schéma | 0.49 ms | 0.67 ms | 3539 ms | 5.50 ms | 9.24 ms | 965 ms |
| ajout de ce domaine | 0.50 ms | 0.73 ms | 63.9 ms | 4.37 ms | 10.8 ms | 1026 ms |
| INSERT … WHERE sur des triplets déduits | 3.00 ms | 3.97 ms | 2.46 ms | 4.29 ms | 10.4 ms | 1143 ms |
| DELETE … WHERE sur des triplets déduits | 2.70 ms | 3.95 ms | 10.1 ms | 4.23 ms | 8.76 ms | 1056 ms |

Après ces écritures, les deux moteurs rendent les mêmes 3 671 654 triplets sous `rdfs` (même empreinte).
