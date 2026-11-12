# Mémoire résidente en mode disque : budget de 64.0 Mio

> Produit par `bench/disk_memory.py` le 2026-11-12 00:45.

- Machine : Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, Linux x86_64.
- Exécutable : `rusted 0.1.0`.
- Jeu de données : 7972567 quads (910.4 Mio de N-Quads), dont des graphes nommés et des nœuds anonymes.
- Fichiers du magasin après chargement : 870.8 Mio, soit **13.6 fois le budget**.
- Réglages : `--storage-memory 67108864` (64.0 Mio), `--memory-limit 33554432` (32.0 Mio), `--threads 4` ; 4 clients simultanés.
- Borne au repos et en chargement : 1,25 × budget + 32 Mio = **112.0 Mio**. Sous requêtes simultanées, et après elles, s'y ajoute le plafond par requête (32.0 Mio) pour chacune des 4 requêtes simultanées : **240.0 Mio**.

| Phase | Mesure | Valeur | Borne | Verdict | Remarque |
|---|---|---|---|---|---|
| Chargement (`rusted load`) | plus haut de la mémoire résidente | 68.2 Mio | 112.0 Mio | tenue | 7972567 quads en 25.8 s (309547 quads/s) |
| Serveur au repos | mémoire résidente après l'ouverture | 4.1 Mio | 112.0 Mio | tenue | ouverture en 22 ms |
| Requêtes ponctuelles | mémoire résidente après 3000 requêtes, une à la fois | 52.4 Mio | 112.0 Mio | tenue | 0.26 ms par requête |
| Requêtes ponctuelles | plus haut de la mémoire résidente | 52.4 Mio | 144.0 Mio | tenue |  |
| Corpus du banc | mémoire résidente après 140 requêtes de 64 formes, une à la fois | 78.2 Mio | 112.0 Mio | tenue | 3 refusée(s) par le plafond par requête ou le délai |
| Corpus du banc | plus haut de la mémoire résidente | 85.8 Mio | 144.0 Mio | tenue |  |
| Charge : 4 clients simultanés | plus haut de la mémoire résidente pendant 20 s | 85.8 Mio | 240.0 Mio | tenue | 89937 requêtes, 4495 par seconde |
| Charge : 4 clients simultanés | mémoire résidente ensuite | 69.8 Mio | 240.0 Mio | tenue | borne au repos (112.0 Mio) tenue aussi |
| Export complet (`GET /store`) | plus haut de la mémoire résidente | 85.8 Mio | 240.0 Mio | tenue | 909 Mio de N-Quads en 6.2 s |
| Écritures | mémoire résidente après 300 mises à jour | 70.0 Mio | 240.0 Mio | tenue | borne au repos (112.0 Mio) tenue aussi |
| Fin des mesures | plus haut de la mémoire résidente du serveur, toutes phases | 85.8 Mio | 240.0 Mio | tenue | borne au repos (112.0 Mio) tenue aussi |
| Part fixe | serveur sur un magasin vide, au repos | 3.9 Mio |  |  |  |
| Part fixe | le même après 200 requêtes vides | 3.9 Mio |  |  |  |

**Toutes les bornes sont tenues**, pour des fichiers pesant 13.6 fois le budget.
