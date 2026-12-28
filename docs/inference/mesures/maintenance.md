# Tenue à jour des triplets déduits : mesures

Sorties de `bench/maintenance.py` (voir [`bench/README.md`](../../../bench/README.md)), sur le jeu de type LUBM :

```sh
python3 bench/maintenance.py --universities 1 --runs 3 --report docs/inference/mesures/maintenance.md
python3 bench/maintenance.py --universities 5 --runs 3 --report docs/inference/mesures/maintenance.md
python3 bench/maintenance.py --universities 1 --runs 3 --storage disk --report docs/inference/mesures/maintenance.md
python3 bench/maintenance.py --universities 20 --runs 1 --report docs/inference/mesures/maintenance.md
```

Un serveur reçoit douze écritures ; après chacune, une requête sous inférence — le nombre de `ub:Person`,
presque tous déduits — demande les triplets déduits. « Référence » : ils sont recalculés de zéro après chaque
écriture (`--entailment-engine reference`). « Incrémental » : ils sont mis à jour (moteur par défaut). À la
fin de chaque suite, le script a vérifié que les deux serveurs rendaient les mêmes triplets. Lecture des
résultats : [I6.7](../06-maintenance-incrementale.md#i67-mesures).

Ces mesures ont été relevées sur le commit `867693e`. Le commit de code qui l'a suivi dans cette étape ne
touche pas au calcul : il réduit ce que le journal du dépôt retient
([I6.4](../06-maintenance-incrementale.md#i64-architecture)). La suite a été rejouée sur le code final, une
fois, à 1 et à 20 universités : mêmes triplets sous les deux moteurs — 180 953 et 159 270, 3 671 654 et
3 237 689 — et durées du même ordre. À 20 universités, où chaque série ne compte qu'une exécution, le plus
grand écart sur une durée de plus de 100 ms est celui de la requête qui suit l'ajout de 30 000 triplets sous
`rdfs` : 136 ms au lieu de 107.

## 1 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites. Durées médianes sur 3 exécution(s) de la suite, chacune sur une copie neuve du magasin.

### Premier calcul, et requête sans écriture

| Régime | Triplets rendus | Premier calcul : référence | Premier calcul : incrémental | Requête, triplets déduits à jour | Mémoire du serveur : référence | incrémental |
|---|---:|---:|---:|---:|---:|---:|
| rdfs | 180 953 | 758 ms | 233 ms | 0.7 ms | 204 Mio | 117 Mio |
| rhodf | 159 270 | 226 ms | 175 ms | 0.7 ms | 125 Mio | 98 Mio |

« Triplets rendus » : explicites et déduits, à la fin de la suite d'écritures — le même ensemble sous les
deux moteurs, vérifié triplet pour triplet. La mémoire résidente est relevée à la fin de la suite.

### Requête qui suit une écriture

Durée de la première requête sous inférence après chaque écriture : c'est elle qui remet les triplets
déduits à jour. Entre parenthèses, la durée de l'écriture elle-même quand sa clause `WHERE` lit des
triplets déduits.

| Écriture | rdfs : référence | rdfs : incrémental | rhodf : référence | rhodf : incrémental |
|---|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 777 ms | 1.0 ms | 230 ms | 1.0 ms |
| retrait de ces 3 triplets | 734 ms | 1.1 ms | 224 ms | 1.0 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 875 ms | 14.3 ms | 253 ms | 4.6 ms |
| retrait de ces 3 000 triplets | 745 ms | 85.6 ms | 224 ms | 51.1 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 1.22 s | 104 ms | 326 ms | 45.0 ms |
| retrait de ces 30 000 triplets | 736 ms | 236 ms | 225 ms | 166 ms |
| retrait d'une sous-classe du schéma | 748 ms | 60.7 ms | 227 ms | 31.2 ms |
| ajout de cette sous-classe | 726 ms | 2.1 ms | 225 ms | 2.0 ms |
| retrait d'un domaine du schéma | 738 ms | 143 ms | 213 ms | 81.9 ms |
| ajout de ce domaine | 752 ms | 3.5 ms | 222 ms | 5.8 ms |
| INSERT … WHERE sur des triplets déduits | 781 ms (755 ms) | 0.9 ms (0.5 ms) | 236 ms (222 ms) | 0.8 ms (0.5 ms) |
| DELETE … WHERE sur des triplets déduits | 723 ms (789 ms) | 1.2 ms (0.4 ms) | 220 ms (235 ms) | 0.9 ms (0.4 ms) |

## 5 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites. Durées médianes sur 3 exécution(s) de la suite, chacune sur une copie neuve du magasin.

### Premier calcul, et requête sans écriture

| Régime | Triplets rendus | Premier calcul : référence | Premier calcul : incrémental | Requête, triplets déduits à jour | Mémoire du serveur : référence | incrémental |
|---|---:|---:|---:|---:|---:|---:|
| rdfs | 788 875 | 3.52 s | 1.08 s | 2.1 ms | 478 Mio | 249 Mio |
| rhodf | 694 956 | 1.18 s | 693 ms | 2.0 ms | 383 Mio | 194 Mio |

« Triplets rendus » : explicites et déduits, à la fin de la suite d'écritures — le même ensemble sous les
deux moteurs, vérifié triplet pour triplet. La mémoire résidente est relevée à la fin de la suite.

### Requête qui suit une écriture

Durée de la première requête sous inférence après chaque écriture : c'est elle qui remet les triplets
déduits à jour. Entre parenthèses, la durée de l'écriture elle-même quand sa clause `WHERE` lit des
triplets déduits.

| Écriture | rdfs : référence | rdfs : incrémental | rhodf : référence | rhodf : incrémental |
|---|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 3.83 s | 2.4 ms | 1.20 s | 2.3 ms |
| retrait de ces 3 triplets | 3.58 s | 2.7 ms | 1.14 s | 2.3 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 3.92 s | 12.0 ms | 1.27 s | 6.1 ms |
| retrait de ces 3 000 triplets | 3.59 s | 107 ms | 1.15 s | 48.3 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 4.36 s | 122 ms | 1.41 s | 47.8 ms |
| retrait de ces 30 000 triplets | 3.56 s | 1.07 s | 1.16 s | 708 ms |
| retrait d'une sous-classe du schéma | 3.69 s | 304 ms | 1.14 s | 160 ms |
| ajout de cette sous-classe | 3.54 s | 8.2 ms | 1.14 s | 7.6 ms |
| retrait d'un domaine du schéma | 3.62 s | 707 ms | 1.10 s | 404 ms |
| ajout de ce domaine | 3.52 s | 14.7 ms | 1.13 s | 25.7 ms |
| INSERT … WHERE sur des triplets déduits | 3.78 s (3.43 s) | 2.6 ms (1.0 ms) | 1.28 s (1.14 s) | 2.3 ms (0.9 ms) |
| DELETE … WHERE sur des triplets déduits | 3.48 s (3.87 s) | 3.9 ms (0.7 ms) | 1.15 s (1.26 s) | 2.5 ms (0.6 ms) |

## 1 université(s), mode disk

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites. Durées médianes sur 3 exécution(s) de la suite, chacune sur une copie neuve du magasin.

### Premier calcul, et requête sans écriture

| Régime | Triplets rendus | Premier calcul : référence | Premier calcul : incrémental | Requête, triplets déduits à jour | Mémoire du serveur : référence | incrémental |
|---|---:|---:|---:|---:|---:|---:|
| rdfs | 180 953 | 1.20 s | 369 ms | 0.9 ms | 180 Mio | 117 Mio |
| rhodf | 159 270 | 500 ms | 193 ms | 0.8 ms | 113 Mio | 95 Mio |

« Triplets rendus » : explicites et déduits, à la fin de la suite d'écritures — le même ensemble sous les
deux moteurs, vérifié triplet pour triplet. La mémoire résidente est relevée à la fin de la suite.

### Requête qui suit une écriture

Durée de la première requête sous inférence après chaque écriture : c'est elle qui remet les triplets
déduits à jour. Entre parenthèses, la durée de l'écriture elle-même quand sa clause `WHERE` lit des
triplets déduits.

| Écriture | rdfs : référence | rdfs : incrémental | rhodf : référence | rhodf : incrémental |
|---|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 1.21 s | 1.3 ms | 477 ms | 1.3 ms |
| retrait de ces 3 triplets | 1.22 s | 1.6 ms | 462 ms | 1.5 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 1.31 s | 18.8 ms | 464 ms | 5.4 ms |
| retrait de ces 3 000 triplets | 1.22 s | 145 ms | 408 ms | 55.7 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 1.91 s | 150 ms | 564 ms | 54.8 ms |
| retrait de ces 30 000 triplets | 1.20 s | 363 ms | 402 ms | 228 ms |
| retrait d'une sous-classe du schéma | 1.16 s | 92.3 ms | 410 ms | 37.9 ms |
| ajout de cette sous-classe | 1.17 s | 3.0 ms | 404 ms | 2.7 ms |
| retrait d'un domaine du schéma | 1.24 s | 236 ms | 378 ms | 92.6 ms |
| ajout de ce domaine | 1.24 s | 5.3 ms | 381 ms | 8.1 ms |
| INSERT … WHERE sur des triplets déduits | 1.25 s (1.16 s) | 1.1 ms (0.7 ms) | 434 ms (405 ms) | 0.9 ms (0.7 ms) |
| DELETE … WHERE sur des triplets déduits | 1.18 s (1.20 s) | 1.5 ms (0.5 ms) | 433 ms (439 ms) | 1.0 ms (0.4 ms) |

## 20 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 2 586 273 triplets explicites. Durées médianes sur 1 exécution(s) de la suite, chacune sur une copie neuve du magasin.

### Premier calcul, et requête sans écriture

| Régime | Triplets rendus | Premier calcul : référence | Premier calcul : incrémental | Requête, triplets déduits à jour | Mémoire du serveur : référence | incrémental |
|---|---:|---:|---:|---:|---:|---:|
| rdfs | 3 671 654 | 18.20 s | 5.66 s | 9.2 ms | 558 Mio | 631 Mio |
| rhodf | 3 237 689 | 6.43 s | 3.70 s | 8.4 ms | 547 Mio | 458 Mio |

« Triplets rendus » : explicites et déduits, à la fin de la suite d'écritures — le même ensemble sous les
deux moteurs, vérifié triplet pour triplet. La mémoire résidente est relevée à la fin de la suite.

### Requête qui suit une écriture

Durée de la première requête sous inférence après chaque écriture : c'est elle qui remet les triplets
déduits à jour. Entre parenthèses, la durée de l'écriture elle-même quand sa clause `WHERE` lit des
triplets déduits.

| Écriture | rdfs : référence | rdfs : incrémental | rhodf : référence | rhodf : incrémental |
|---|---:|---:|---:|---:|
| ajout de 3 triplets (étudiants nouveaux) | 19.31 s | 9.8 ms | 6.86 s | 8.8 ms |
| retrait de ces 3 triplets | 18.42 s | 10.7 ms | 6.64 s | 8.6 ms |
| ajout de 3 000 triplets (étudiants nouveaux) | 21.09 s | 19.0 ms | 7.32 s | 12.6 ms |
| retrait de ces 3 000 triplets | 18.45 s | 121 ms | 6.51 s | 56.4 ms |
| ajout de 30 000 triplets (étudiants nouveaux) | 21.13 s | 107 ms | 7.28 s | 48.8 ms |
| retrait de ces 30 000 triplets | 18.02 s | 1.32 s | 6.51 s | 575 ms |
| retrait d'une sous-classe du schéma | 19.16 s | 1.69 s | 6.74 s | 772 ms |
| ajout de cette sous-classe | 18.47 s | 35.3 ms | 6.56 s | 33.7 ms |
| retrait d'un domaine du schéma | 18.14 s | 4.04 s | 6.23 s | 2.18 s |
| ajout de ce domaine | 17.67 s | 86.7 ms | 6.41 s | 126 ms |
| INSERT … WHERE sur des triplets déduits | 19.82 s (17.96 s) | 15.9 ms (4.6 ms) | 7.26 s (6.65 s) | 9.3 ms (3.6 ms) |
| DELETE … WHERE sur des triplets déduits | 18.05 s (19.94 s) | 28.2 ms (3.3 ms) | 6.49 s (7.32 s) | 10.1 ms (2.4 ms) |
