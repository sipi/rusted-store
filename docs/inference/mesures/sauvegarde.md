# Sauvegarde des triplets déduits : mesures

Sorties de `bench/restart.py` (voir [`bench/README.md`](../../../bench/README.md)), sur le jeu de type LUBM :

```sh
python3 bench/restart.py --universities 1 --runs 3 --storage memory --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 1 --runs 3 --storage disk --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 5 --runs 3 --storage memory --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 5 --runs 3 --storage disk --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 5 --runs 3 --storage disk --storage-memory 16M --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 20 --runs 3 --storage memory --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 20 --runs 3 --storage disk --report docs/inference/mesures/sauvegarde.md
python3 bench/restart.py --universities 20 --runs 3 --storage disk --storage-memory 16M --report docs/inference/mesures/sauvegarde.md
```

Deux séries de mesures par jeu de données, sous `rdfs` et sous `rhodf`.

- **Commandes.** Des processus `rusted` entiers, lancés l'un après l'autre sur le même magasin : une requête
  sans inférence ; le premier calcul des triplets déduits, sans sauvegarde puis avec ; la même requête
  ensuite, qui les relit ; `rusted checkpoint`, sur un magasin sans fichier de triplets déduits puis avec.
  La requête compte les triplets `rdf:type`, déduits pour la plupart. Ces commandes synchronisent leurs
  écritures sur le disque : la durée d'une sauvegarde comprend la synchronisation du fichier.
- **Serveur.** Un serveur calcule les triplets déduits, puis reçoit vingt écritures de 6 000 triplets, sans
  requête sous inférence entre elles — le cas où les fichiers prennent le plus de retard. Il est tué
  (SIGKILL) dès la dernière écriture acquittée, puis relancé : sont relevés le temps qu'il met à répondre, et
  la durée de sa première requête sous inférence — le nombre de `ub:Person`. La suite est jouée sauvegarde
  désactivée (`--entailment-save off`), puis active. Le serveur est lancé avec `--no-sync`, comme dans les
  autres mesures du projet : ses fichiers de triplets déduits ne sont pas synchronisés, le journal l'est
  avant chacun d'eux.

Après chaque redémarrage, le script compare tout ce que rendent le serveur qui a relu ses triplets déduits et
celui qui les a recalculés — triplets explicites et déduits —, par une empreinte indépendante de l'ordre, et
échoue au premier écart. Lecture des résultats :
[I7.7](../07-sauvegarde-des-triplets-deduits.md#i77-mesures).

Ces mesures ont été relevées sur le code du commit `1be03df`, en une campagne ; les deux commits de code qui
l'ont suivi dans cette étape ajoutent un essai, et un contrôle avant l'écriture d'un fichier — la lecture
d'un booléen. La mesure « 1 université, mode disque » a été relevée à part, après les autres : sa première
exécution a échoué — « le serveur ne répond pas » —, à un moment où la machine de mesure avait été suspendue
une demi-heure ; la cause n'a pas été établie autrement. Rejouée cinq fois de suite, la mesure a abouti cinq
fois, avec les mêmes triplets et des durées voisines ; le rapport est celui de la première de ces cinq
exécutions. Aucune mesure n'a sollicité un disque lent : le jeu de données et ses fichiers tiennent dans la
mémoire de la machine.

## 1 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 88 889 | 2.0 Mio | 23.4 ms | 269 ms | 284 ms | 41.3 ms | 41.8 ms | 63.3 ms |
| rhodf | 32 173 | 0.7 Mio | 26.5 ms | 176 ms | 195 ms | 32.7 ms | 49.9 ms | 51.7 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 406 ms | 19.3 ms | 27.1 ms | 0 fois | — | 74.7 ms | — | 673 ms |
| rdfs | active | 435 ms | 20.4 ms | 33.0 ms | 0 fois | 2.0 Mio | 553 ms | 448 ms | 2.7 ms |
| rhodf | désactivée | 459 ms | 20.4 ms | 30.1 ms | 0 fois | — | 85.3 ms | — | 346 ms |
| rhodf | active | 508 ms | 22.5 ms | 37.5 ms | 0 fois | 0.7 Mio | 312 ms | 204 ms | 2.8 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 420 953 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 359 270 triplets, explicites et déduits.

## 1 université(s), mode disk

Machine : 2 cœurs, 3.8 Gio de mémoire. 127 092 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 88 889 | 2.0 Mio | 17.8 ms | 354 ms | 347 ms | 20.2 ms | 5.3 ms | 23.2 ms |
| rhodf | 32 173 | 0.7 Mio | 15.6 ms | 217 ms | 196 ms | 16.2 ms | 5.6 ms | 18.6 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 579 ms | 26.1 ms | 73.4 ms | 0 fois | — | 23.5 ms | — | 885 ms |
| rdfs | active | 883 ms | 24.9 ms | 361 ms | 1 fois | 5.1 Mio | 262 ms | 240 ms | 2.5 ms |
| rhodf | désactivée | 670 ms | 28.4 ms | 78.1 ms | 0 fois | — | 25.3 ms | — | 461 ms |
| rhodf | active | 730 ms | 24.3 ms | 225 ms | 1 fois | 1.7 Mio | 138 ms | 104 ms | 2.6 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 420 953 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 359 270 triplets, explicites et déduits.

## 5 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 378 369 | 8.7 Mio | 124 ms | 1.30 s | 1.25 s | 176 ms | 157 ms | 209 ms |
| rhodf | 139 827 | 3.2 Mio | 114 ms | 782 ms | 812 ms | 126 ms | 162 ms | 179 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 430 ms | 20.0 ms | 44.4 ms | 0 fois | — | 169 ms | — | 1.54 s |
| rdfs | active | 499 ms | 21.3 ms | 46.2 ms | 0 fois | 8.7 Mio | 696 ms | 518 ms | 3.9 ms |
| rhodf | désactivée | 445 ms | 20.0 ms | 44.2 ms | 0 fois | — | 167 ms | — | 923 ms |
| rhodf | active | 476 ms | 21.6 ms | 47.4 ms | 0 fois | 3.2 Mio | 405 ms | 211 ms | 4.0 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 1 028 875 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 894 956 triplets, explicites et déduits.

## 5 université(s), mode disk

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 378 369 | 8.7 Mio | 9.1 ms | 1.34 s | 1.49 s | 62.4 ms | 4.5 ms | 85.6 ms |
| rhodf | 139 827 | 3.2 Mio | 10.5 ms | 995 ms | 1.02 s | 33.4 ms | 4.8 ms | 33.3 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 740 ms | 28.0 ms | 182 ms | 0 fois | — | 19.3 ms | — | 2.00 s |
| rdfs | active | 1.27 s | 29.2 ms | 549 ms | 1 fois | 13.6 Mio | 153 ms | 131 ms | 4.1 ms |
| rhodf | désactivée | 692 ms | 25.8 ms | 180 ms | 0 fois | — | 19.0 ms | — | 1.17 s |
| rhodf | active | 878 ms | 25.5 ms | 231 ms | 1 fois | 4.8 Mio | 81.7 ms | 56.0 ms | 3.9 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 1 028 875 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 894 956 triplets, explicites et déduits.

## 5 université(s), mode disk, budget du stockage 16M

Machine : 2 cœurs, 3.8 Gio de mémoire. 555 124 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 378 369 | 8.7 Mio | 9.6 ms | 1.66 s | 1.71 s | 76.7 ms | 4.3 ms | 87.7 ms |
| rhodf | 139 827 | 3.2 Mio | 8.5 ms | 1.07 s | 1.09 s | 29.0 ms | 3.3 ms | 26.8 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 1.15 s | 43.3 ms | 189 ms | 0 fois | — | 4.5 ms | — | 2.23 s |
| rdfs | active | 1.92 s | 105 ms | 252 ms | 10 fois | 14.2 Mio | 76.6 ms | 73.0 ms | 4.0 ms |
| rhodf | désactivée | 1.01 s | 38.3 ms | 169 ms | 0 fois | — | 3.4 ms | — | 1.33 s |
| rhodf | active | 1.38 s | 59.5 ms | 207 ms | 10 fois | 5.0 Mio | 28.4 ms | 25.0 ms | 3.7 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 1 028 875 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 894 956 triplets, explicites et déduits.

## 20 université(s), mode memory

Machine : 2 cœurs, 3.8 Gio de mémoire. 2 586 273 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 1 755 668 | 40.2 Mio | 515 ms | 5.96 s | 6.69 s | 851 ms | 762 ms | 1.27 s |
| rhodf | 651 411 | 14.9 Mio | 525 ms | 4.11 s | 4.19 s | 646 ms | 820 ms | 962 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 520 ms | 24.3 ms | 35.3 ms | 0 fois | — | 631 ms | — | 6.73 s |
| rdfs | active | 428 ms | 20.4 ms | 29.4 ms | 0 fois | 40.2 Mio | 1.38 s | 757 ms | 10.9 ms |
| rhodf | désactivée | 430 ms | 20.4 ms | 36.6 ms | 0 fois | — | 591 ms | — | 4.05 s |
| rhodf | active | 431 ms | 20.5 ms | 30.5 ms | 0 fois | 14.9 Mio | 860 ms | 302 ms | 10.3 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 3 911 654 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 3 437 689 triplets, explicites et déduits.

## 20 université(s), mode disk

Machine : 2 cœurs, 3.8 Gio de mémoire. 2 586 273 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 1 755 668 | 40.2 Mio | 34.2 ms | 7.94 s | 8.20 s | 287 ms | 4.7 ms | 296 ms |
| rhodf | 651 411 | 14.9 Mio | 36.3 ms | 5.50 s | 5.39 s | 136 ms | 11.9 ms | 115 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 897 ms | 31.5 ms | 250 ms | 0 fois | — | 20.3 ms | — | 9.02 s |
| rdfs | active | 1.51 s | 28.5 ms | 727 ms | 1 fois | 45.1 Mio | 336 ms | 316 ms | 14.7 ms |
| rhodf | désactivée | 902 ms | 28.7 ms | 227 ms | 0 fois | — | 21.3 ms | — | 5.97 s |
| rhodf | active | 989 ms | 25.5 ms | 313 ms | 1 fois | 16.6 Mio | 120 ms | 102 ms | 10.4 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 3 911 654 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 3 437 689 triplets, explicites et déduits.

## 20 université(s), mode disk, budget du stockage 16M

Machine : 2 cœurs, 3.8 Gio de mémoire. 2 586 273 triplets explicites.

### Commandes : calcul, sauvegarde, relecture

Chaque mesure est la durée d'un processus `rusted` entier, ouverture du magasin comprise ; médianes sur 3 exécution(s), sauf les deux premiers calculs, faits une fois.

| Régime | Triplets déduits | Fichier | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture | Point de contrôle, sans triplets déduits | avec |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | 1 755 668 | 40.2 Mio | 37.2 ms | 13.02 s | 13.13 s | 316 ms | 4.0 ms | 293 ms |
| rhodf | 651 411 | 14.9 Mio | 36.2 ms | 12.90 s | 12.76 s | 132 ms | 10.2 ms | 111 ms |

### Serveur : écritures soutenues, arrêt brutal, redémarrage

20 écritures de 6 000 triplets, sans requête sous inférence entre elles ; le serveur est tué (SIGKILL) dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse. Médianes sur 3 exécution(s).

| Régime | Sauvegarde | Écritures : total | médiane | la plus longue | Fichier réécrit | À l'arrêt, fichier de | Redémarrage : prêt en | dont relecture | Première requête sous inférence |
|---|---|---:|---:|---:|---:|---:|---:|---:|---:|
| rdfs | désactivée | 1.04 s | 41.2 ms | 143 ms | 0 fois | — | 3.7 ms | — | 13.85 s |
| rdfs | active | 2.51 s | 122 ms | 333 ms | 10 fois | 45.7 Mio | 245 ms | 241 ms | 10.7 ms |
| rhodf | désactivée | 985 ms | 40.5 ms | 128 ms | 0 fois | — | 3.4 ms | — | 12.98 s |
| rhodf | active | 1.59 s | 90.2 ms | 193 ms | 10 fois | 16.7 Mio | 89.4 ms | 85.0 ms | 10.6 ms |

Sous `rdfs`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 3 911 654 triplets, explicites et déduits.
Sous `rhodf`, après le redémarrage, le serveur qui a relu ses triplets déduits et celui qui les a recalculés rendent les mêmes 3 437 689 triplets, explicites et déduits.

