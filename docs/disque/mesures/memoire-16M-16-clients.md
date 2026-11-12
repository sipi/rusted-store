# Mémoire résidente en mode disque : budget de 16.0 Mio

> Produit par `bench/disk_memory.py` le 2026-11-12 00:44.

- Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, Linux x86_64.
- Exécutable : `rusted 0.1.0`.
- Jeu de données : 2067456 quads (234.4 Mio de N-Quads), dont des graphes nommés et des nœuds anonymes.
- Fichiers du magasin après chargement : 226.8 Mio, soit **14.2 fois le budget**.
- Réglages : `--storage-memory 16777216` (16.0 Mio), `--memory-limit 33554432` (32.0 Mio), `--threads 16` ; 16 clients simultanés.
- Borne au repos et en chargement : 1,25 × budget + 32 Mio = **52.0 Mio**. Sous requêtes simultanées, et après elles, s'y ajoute le plafond par requête (32.0 Mio) pour chacune des 16 requêtes simultanées : **564.0 Mio**.

| Phase | Mesure | Valeur | Borne | Verdict | Remarque |
|---|---|---|---|---|---|
| Chargement (`rusted load`) | plus haut de la mémoire résidente | 18.1 Mio | 52.0 Mio | tenue | 2067456 quads en 10.1 s (205075 quads/s) |
| Serveur au repos | mémoire résidente après l'ouverture | 3.8 Mio | 52.0 Mio | tenue | ouverture en 22 ms |
| Requêtes ponctuelles | mémoire résidente après 3000 requêtes, une à la fois | 15.8 Mio | 52.0 Mio | tenue | 0.24 ms par requête |
| Requêtes ponctuelles | plus haut de la mémoire résidente | 15.8 Mio | 84.0 Mio | tenue |  |
| Corpus du banc | mémoire résidente après 140 requêtes de 64 formes, une à la fois | 27.4 Mio | 52.0 Mio | tenue |  |
| Corpus du banc | plus haut de la mémoire résidente | 29.5 Mio | 84.0 Mio | tenue |  |
| Charge : 16 clients simultanés | plus haut de la mémoire résidente pendant 20 s | 31.2 Mio | 564.0 Mio | tenue | 87634 requêtes, 4367 par seconde |
| Charge : 16 clients simultanés | mémoire résidente ensuite | 31.2 Mio | 564.0 Mio | tenue | borne au repos (52.0 Mio) tenue aussi |
| Export complet (`GET /store`) | plus haut de la mémoire résidente | 31.2 Mio | 564.0 Mio | tenue | 234 Mio de N-Quads en 1.7 s |
| Écritures | mémoire résidente après 300 mises à jour | 31.2 Mio | 564.0 Mio | tenue | borne au repos (52.0 Mio) tenue aussi |
| Fin des mesures | plus haut de la mémoire résidente du serveur, toutes phases | 31.2 Mio | 564.0 Mio | tenue | borne au repos (52.0 Mio) tenue aussi |
| Part fixe | serveur sur un magasin vide, au repos | 3.5 Mio |  |  |  |
| Part fixe | le même après 200 requêtes vides | 3.5 Mio |  |  |  |

**Toutes les bornes sont tenues**, pour des fichiers pesant 14.2 fois le budget.
