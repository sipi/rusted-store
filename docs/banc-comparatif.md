# Banc comparatif : complétude, justesse, performances

> **Rapport d'exemple.** Ce document est la sortie d'une exécution complète du banc comparatif
> (`scripts/benchmark.sh`, décrit dans [`bench/README.md`](../bench/README.md)) sur le bac à sable de
> développement : 2 cœurs virtuels, 3,8 Gio de mémoire. Cette note mise à part, il est versionné tel que le
> banc l'a écrit, pour montrer ce qu'il produit et donner un point de comparaison. Les fichiers qu'il cite
> (`resultats.json`, `ecarts/`) accompagnent chaque exécution dans `target/banc/resultats/` et ne sont pas
> versionnés.
>
> **rusted-store y figure dans ses deux modes de stockage** : `rusted-store` est le mode mémoire, moteur étudié ;
> `rusted-store-disque` est le mode disque, sous son budget par défaut de 256 Mio. **Le jeu de mesure — un million
> de quads, 110 Mio de fichiers — tient tout entier dans le cache du mode disque (192 Mio) et dans la mémoire de
> la machine.** Ce rapport mesure donc ce que coûte le chemin de lecture du mode disque quand rien n'est à
> relire, non son comportement sur des données plus grandes que le cache : à 10 millions de triplets sous le
> même budget, une requête ponctuelle y est 4,9 fois plus lente qu'en mode mémoire
> ([`disque/05-planification.md`](disque/05-planification.md), § D5.6).
>
> **Les durées varient** d'une exécution et d'une machine à l'autre. L'exécution précédente — version antérieure
> de ce document, la veille, sans le mode disque — en donne la mesure. Sondes, accords et nombres de lignes y
> étaient les mêmes. Les latences médianes y étaient plus longues de 3 à 13 % en moyenne selon le moteur, une
> requête donnée s'écartant de −23 % à +96 % ; le rapport des latences entre moteurs valait 7,6 et 3,7 (ici
> 7,75 et 3,47) ; les chargements de rusted-store et d'Oxigraph sur disque étaient plus longs d'un quart. Les
> grandeurs mesurées une seule fois par exécution sont les moins sûres : l'`INSERT DATA` de 10 000 triplets par
> rusted-store y prenait 40,0 ms (ici 23,5), et 21,6 ms dans une exécution plus ancienne encore.
>
> **Ce rapport précède le dernier changement de code de la branche** : `COPY`, `MOVE` et `ADD` lisent désormais
> leur graphe source au fil de l'eau. Le volet de justesse a été rejoué ensuite avec 500 requêtes et 3 000 mises
> à jour aléatoires (graine 23), dont 286 `COPY`, `MOVE` et `ADD` : aucun écart avec Oxigraph, dans les deux
> modes. Les mesures de performances n'ont pas été refaites.

> Produit par `scripts/benchmark.sh` le 2026-11-12 08:06 (mode complet, graine 1) en 11 min 12 s.

|  |  |
|---|---|
| Machine | Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, Linux x86_64 |
| Moteur étudié | **rusted-store** — rusted 0.1.0 |
| Moteur comparé | **rusted-store-disque** — rusted 0.1.0 |
| Moteur comparé | **oxigraph** — oxigraph 0.5.13 |
| Moteur comparé | **oxigraph-memoire** — oxigraph 0.5.13 (variante de oxigraph : mesurée, ni sondée ni comparée) |
| Configuration | rusted-store : données en mémoire vive, journal et points de contrôle sur disque ; plafond de mémoire par requête de 512 Mio (valeur par défaut du serveur) ; rusted-store-disque : rusted-store en mode disque (--storage disk) : données dans des fichiers lus à la demande, mémoire du stockage bornée à 256M (--storage-memory) ; même plafond de mémoire par requête ; oxigraph : stockage sur disque (RocksDB) ; ni plafond de mémoire ni délai par requête (le délai est tenu par le client du banc) ; oxigraph-memoire : Oxigraph sans stockage : données en mémoire vive, chargées par HTTP, rien n'est conservé |
| RDF 1.2 | données et requêtes RDF 1.2 incluses |

## Synthèse

|  | rusted-store | rusted-store-disque | oxigraph | oxigraph-memoire |
|---|---|---|---|---|
| Suites de tests du W3C | 2 683 réussis sur 2 683 exécutés, 147 ignorés | 2 683 réussis sur 2 683 exécutés, 147 ignorés | non exécutées par ce banc | non exécutées par ce banc |
| Sondes de fonctionnalités réussies | 278 sur 285 | 278 sur 285 | 277 sur 285 | — |
| Justesse, face à oxigraph | requêtes du corpus : 221 accords sur 221<br>requêtes aléatoires : 3 000 accords sur 3 000<br>mises à jour aléatoires : 600 accords sur 600 | requêtes du corpus : 221 accords sur 221<br>requêtes aléatoires : 3 000 accords sur 3 000<br>mises à jour aléatoires : 600 accords sur 600 | (référence) | — |
| Chargement de 1 014 602 quads | 969 ms (1 047 376 quads/s) | 1,4 s (728 250 quads/s) | 5,0 s (201 981 quads/s) | 2,4 s (430 120 quads/s) |
| Ouverture du serveur sur les données chargées | 225 ms | 21 ms | 42 ms | — |
| Mémoire résidente en fin de mesures | 141 Mio | 76,7 Mio | 94,0 Mio | 352 Mio |
| Latence des requêtes | référence de la comparaison | 1,19 fois celle de rusted-store en moyenne géométrique ; rusted-store plus rapide sur 61 requêtes sur 70 | 7,75 fois celle de rusted-store en moyenne géométrique ; rusted-store plus rapide sur 70 requêtes sur 70 | 3,47 fois celle de rusted-store en moyenne géométrique ; rusted-store plus rapide sur 69 requêtes sur 70 |
| Débit à 4 clients (requêtes/s) | 11 396 | 10 747 | 5 419 | 8 471 |
| `INSERT DATA` d'un triplet (médiane) | 0,53 ms | 0,54 ms | 0,11 ms | 0,11 ms |

Chaque chiffre est détaillé dans la section correspondante ; la dernière section dit ce qu'il établit et ce qu'il n'établit pas.

## 1. Complétude

### 1.1 Suites de tests du W3C

Exécutées par le harnais du dépôt (`rusted-testsuite`) sur rusted-store seulement, à la révision `202a74e` de `w3c/rdf-tests`. Les tests ignorés portent sur l'inférence, hors du périmètre du projet (détail et tolérances du harnais : `docs/conformite.md`).

Les mêmes suites, les magasins des tests étant en mode disque (`rusted-testsuite --storage disk` : chaque magasin est créé dans des fichiers, fermé puis rouvert avant d'être interrogé ou comparé) : **2683 réussis, 0 échecs, 147 ignorés** — le même décompte.

| Famille | Suites | Réussis | Échecs | Ignorés |
|---|---:|---:|---:|---:|
| RDF 1.1 — syntaxes | 6 | 993 | 0 | 48 |
| RDF 1.2 — syntaxes | 6 | 351 | 0 | 29 |
| SPARQL 1.0 | 29 | 487 | 0 | 0 |
| SPARQL 1.1 — requêtes, mises à jour, formats, protocoles | 34 | 581 | 0 | 70 |
| SPARQL 1.2 | 10 | 271 | 0 | 0 |
| **Total** | 85 | **2683** | **0** | **147** |

### 1.2 Sondes de fonctionnalités

285 sondes, passées sur chaque moteur par HTTP. Chacune vérifie une fonctionnalité sur un jeu de données minuscule et porte son résultat attendu (`bench/benchlib/probes.py`).

| Catégorie | Sondes | rusted-store | rusted-store-disque | oxigraph |
|---|---:|---:|---:|---:|
| Formes de requête | 17 | 17 | 17 | 17 |
| Motifs de graphe | 22 | 22 | 22 | 22 |
| Jeux de données et graphes nommés | 10 | 10 | 10 | 10 |
| Modificateurs de solutions | 9 | 9 | 9 | 9 |
| Agrégats | 18 | 18 | 18 | 18 |
| Chemins de propriétés | 18 | 18 | 18 | 16 |
| Opérateurs et types | 23 | 23 | 23 | 21 |
| Fonctions sur les termes | 14 | 14 | 14 | 14 |
| Fonctions sur les chaînes | 14 | 13 | 13 | 13 |
| Fonctions numériques | 4 | 4 | 4 | 4 |
| Fonctions sur les dates | 7 | 7 | 7 | 7 |
| Fonctions de hachage | 5 | 5 | 5 | 5 |
| Conversions de types | 10 | 10 | 10 | 10 |
| SPARQL 1.2 : termes-triplets | 15 | 15 | 15 | 15 |
| SPARQL 1.2 : direction de base, version | 7 | 7 | 7 | 7 |
| Mises à jour | 32 | 32 | 32 | 32 |
| Validation des requêtes | 9 | 9 | 9 | 9 |
| SPARQL Protocol | 13 | 13 | 13 | 12 |
| Formats de résultats | 9 | 7 | 7 | 9 |
| Graph Store Protocol | 14 | 12 | 12 | 14 |
| Syntaxes RDF en lecture | 9 | 7 | 7 | 7 |
| Syntaxes RDF 1.2 en lecture | 6 | 6 | 6 | 6 |
| **Total** | **285** | **278** | **278** | **277** |

Sondes non réussies par au moins un moteur :

| Catégorie | Sonde | Spécification | rusted-store | rusted-store-disque | oxigraph |
|---|---|---|---|---|---|
| Chemins de propriétés | Alternative : les doublons sont conservés | SPARQL 1.1 | ✓ | ✓ | ✗ résultat inattendu |
| Chemins de propriétés | Alternative d'un même prédicat ( p\|p ) : deux solutions | SPARQL 1.1 | ✓ | ✓ | ✗ résultat inattendu |
| Opérateurs et types | sameTerm distingue les formes lexicales | SPARQL 1.1 | ✓ | ✓ | ✗ résultat inattendu |
| Opérateurs et types | Comparaison de booléens | SPARQL 1.1 | ✓ | ✓ | ✗ résultat inattendu |
| Fonctions sur les chaînes | REGEX : référence arrière | SPARQL 1.1 | ✗ résultat inattendu | ✗ résultat inattendu | ✗ résultat inattendu |
| SPARQL Protocol | Mise à jour par GET : refusée | Protocole | ✓ | ✓ | ✗ résultat inattendu |
| Formats de résultats | CONSTRUCT en RDF/XML | Protocole | ✗ refusé | ✗ refusé | ✓ |
| Formats de résultats | CONSTRUCT en JSON-LD | Protocole | ✗ refusé | ✗ refusé | ✓ |
| Graph Store Protocol | GET en RDF/XML | GSP | ✗ refusé | ✗ refusé | ✓ |
| Graph Store Protocol | GET en JSON-LD | GSP | ✗ refusé | ✗ refusé | ✓ |
| Syntaxes RDF en lecture | JSON-LD | JSON-LD | ✗ refusé | ✗ refusé | ✓ |
| Syntaxes RDF en lecture | N3 (sous-ensemble RDF) | soumission W3C | ✗ refusé | ✗ refusé | ✓ |
| Syntaxes RDF en lecture | Formes lexicales conservées ("01"^^xsd:integer) | RDF 1.1 | ✓ | ✓ | ✗ résultat inattendu |
| Syntaxes RDF en lecture | Types dérivés conservés ("7"^^xsd:int) | RDF 1.1 | ✓ | ✓ | ✗ résultat inattendu |

## 2. Justesse

Chaque moteur reçoit les mêmes données (3 242 quads, graine 1, énoncés RDF 1.2 compris), les mêmes requêtes et les mêmes mises à jour ; ses résultats sont comparés à ceux de **oxigraph**. Les résultats sont ramenés à une forme canonique : ordre des lignes ignoré (sauf requête à ordre total), nœuds anonymes appariés, nombres, booléens et dates comparés par valeur.

| Épreuve | Moteur | Cas | Accords avec oxigraph | Détail |
|---|---|---:|---:|---|
| Données chargées puis exportées | rusted-store | 1 | 1 | identiques |
| Requêtes du corpus | rusted-store | 221 | 221 | 179 à résultat non vide, 5 non comparées |
| Requêtes aléatoires | rusted-store | 3 000 | 3 000 | 1 368 à résultat non vide |
| Mises à jour aléatoires | rusted-store | 600 | 600 | 0 refusées par les deux moteurs |
| Données chargées puis exportées | rusted-store-disque | 1 | 1 | identiques |
| Requêtes du corpus | rusted-store-disque | 221 | 221 | 179 à résultat non vide, 5 non comparées |
| Requêtes aléatoires | rusted-store-disque | 3 000 | 3 000 | 1 368 à résultat non vide |
| Mises à jour aléatoires | rusted-store-disque | 600 | 600 | 0 refusées par les deux moteurs |

Mises à jour tirées : INSERT DATA (143), INSERT WHERE (101), DELETE/INSERT WHERE (78), DELETE WHERE (76), DELETE DATA (55), DELETE … WHERE (37), CREATE (27), COPY (25), ADD (21), DROP (14), MOVE (12), CLEAR (11).

### Écarts

Aucun écart.

## 3. Performances

Jeu de données : 1 014 602 quads (121 Mo de N-Quads) — 31 000 personnes, 16 000 produits, 22 000 offres, 38 000 avis répartis dans 12 graphes nommés. Chaque moteur est mesuré seul, par le même client HTTP sur la même machine ; son mode de stockage figure en tête de rapport et dans le premier tableau.

### 3.1 Chargement, ouverture, empreinte

|  | rusted-store | rusted-store-disque | oxigraph | oxigraph-memoire |
|---|---:|---:|---:|---:|
| Mode de chargement | commande de chargement | commande de chargement | commande de chargement | envoi par HTTP |
| Chargement | 969 ms (1 047 376 quads/s) | 1,4 s (728 250 quads/s) | 5,0 s (201 981 quads/s) | 2,4 s (430 120 quads/s) |
| Mémoire résidente au plus haut pendant le chargement (Mio) | 190 | 44,1 | 1 125 | — |
| Taille sur disque après chargement (Mio) | 33,3 | 110 | 103 | — |
| Ouverture du serveur sur les données chargées (jusqu'à la première réponse) | 225 ms | 21 ms | 42 ms | — |
| Mémoire résidente après ouverture (Mio) | 121 | 8,1 | 19,2 | 344 |
| Mémoire résidente en fin de mesures (Mio) | 141 | 76,7 | 94,0 | 352 |
| Mémoire résidente au plus haut du serveur (Mio) | 156 | 78,7 | 94,0 | 372 |
| Quads comptés après chargement | 1 014 602 | 1 014 602 | 1 014 602 | 1 014 602 |

### 3.2 Requêtes

Latence médiane d'une requête, vue du client, résultats lus en entier (JSON pour `SELECT` et `ASK`, N-Triples pour `CONSTRUCT`). Chaque requête à paramètres est jouée avec 10 jeux de paramètres, les mêmes pour tous les moteurs, pendant au moins 2,0 s par moteur.

| Requête | Lignes | rusted-store (ms) | rusted-store-disque (ms) | oxigraph (ms) | oxigraph-memoire (ms) | rusted-store / rusted-store-disque | rusted-store / oxigraph | rusted-store / oxigraph-memoire | Mêmes résultats |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| **accès ponctuels** |  |  |  |  |  |  |  |  |  |
| `10-fiche-personne`<br>Toutes les propriétés d'une personne | 13 | 0,14 | 0,15 | 0,25 | 0,18 | 0,93 | 0,57 | 0,81 | oui |
| `11-etoile-personne`<br>Étoile autour d'une personne, avec propriétés facultatives | 1 | 0,16 | 0,18 | 0,29 | 0,22 | 0,91 | 0,55 | 0,73 | oui |
| `12-fiche-produit`<br>Fiche d'un produit : libellé, prix, producteur, catégories | 1 | 0,17 | 0,18 | 0,28 | 0,21 | 0,91 | 0,61 | 0,81 | oui |
| `13-offres-produit`<br>Dix offres les moins chères d'un produit | 2 | 0,16 | 0,18 | 0,25 | 0,22 | 0,89 | 0,64 | 0,74 | oui |
| `14-avis-produit`<br>Vingt derniers avis sur un produit, toutes sources confondues | 3 | 0,18 | 0,20 | 0,42 | 0,25 | 0,91 | 0,42 | 0,72 | oui |
| `15-existe-lien`<br>Deux personnes se connaissent-elles ? | 1 | 0,14 | 0,15 | 0,16 | 0,16 | 0,95 | 0,87 | 0,92 | oui |
| `16-description`<br>DESCRIBE d'une personne (contenu propre à chaque moteur : non comparé) | 14 | 0,15 | 0,15 | 0,26 | 0,17 | 0,98 | 0,58 | 0,91 | non comparé |
| **jointures** |  |  |  |  |  |  |  |  |  |
| `20-amis-meme-pays`<br>Amis d'une personne vivant dans le même pays | 0 | 0,15 | 0,17 | 0,21 | 0,18 | 0,93 | 0,73 | 0,85 | oui |
| `21-amis-d-amis`<br>Amis d'amis, sans doublon | 4 | 0,16 | 0,17 | 0,24 | 0,20 | 0,94 | 0,65 | 0,78 | oui |
| `22-collegues`<br>Collègues d'une personne | 29 | 0,19 | 0,22 | 0,59 | 0,26 | 0,86 | 0,31 | 0,71 | oui |
| `23-collegues-qui-se-connaissent`<br>Collègues qui se connaissent, sur tout le graphe | 1 | 34,4 | 43,9 | 546 | 137 | 0,78 | 0,063 | 0,25 | oui |
| `24-triangles`<br>Triangles du réseau de connaissances | 1 | 54,1 | 75,7 | 1 198 | 240 | 0,72 | 0,045 | 0,23 | oui |
| `25-meilleures-offres-pays`<br>Produits d'un pays vendus sous leur prix de référence | 10 | 1,90 | 2,65 | 18,7 | 5,84 | 0,72 | 0,10 | 0,32 | oui |
| `26-avis-de-collegues`<br>Avis rédigés par les collègues d'une personne | 22 | 0,28 | 0,30 | 0,68 | 0,27 | 0,92 | 0,41 | 1,04 | oui |
| `27-vendeur-et-producteur-du-meme-pays`<br>Offres dont vendeur et producteur sont du même pays | 1 | 20,9 | 29,7 | 439 | 88,2 | 0,70 | 0,048 | 0,24 | oui |
| **filtres** |  |  |  |  |  |  |  |  |  |
| `30-tranche-d-age`<br>Personnes d'une tranche d'âge | 1 | 1,47 | 1,66 | 9,86 | 9,35 | 0,88 | 0,15 | 0,16 | oui |
| `31-prix-categorie`<br>Produits d'une catégorie dans une fourchette de prix | 15 | 0,20 | 0,25 | 0,73 | 0,26 | 0,81 | 0,27 | 0,77 | oui |
| `32-recherche-nom`<br>Recherche par expression rationnelle sur les noms | 776 | 1,72 | 3,58 | 20,2 | 10,4 | 0,48 | 0,085 | 0,16 | oui |
| `33-recherche-sous-chaine`<br>Sous-chaîne insensible à la casse | 1 | 5,69 | 10,3 | 20,6 | 12,7 | 0,55 | 0,28 | 0,45 | oui |
| `34-libelles-langue`<br>Libellés dans une langue | 1 | 6,72 | 5,51 | 79,0 | 14,4 | 1,22 | 0,085 | 0,47 | oui |
| `35-inscrits-annee`<br>Inscriptions d'une année (fonction sur la date) | 1 | 2,63 | 4,25 | 9,81 | 10,4 | 0,62 | 0,27 | 0,25 | oui |
| `36-inscrits-periode`<br>Inscriptions d'un mois (comparaison de dates) | 165 | 5,77 | 8,27 | 10,1 | 9,88 | 0,70 | 0,57 | 0,58 | oui |
| `37-fonctions-chaines`<br>Fonctions de chaînes dans le filtre et la projection | 50 | 7,92 | 11,1 | 297 | 32,1 | 0,71 | 0,027 | 0,25 | oui |
| **optionnels et négation** |  |  |  |  |  |  |  |  |  |
| `40-optionnels`<br>Trois OPTIONAL indépendants | 1 675 | 2,05 | 2,65 | 27,8 | 7,64 | 0,77 | 0,074 | 0,27 | oui |
| `41-union-contacts`<br>Connaissances dans les deux sens (UNION) | 5 | 0,16 | 0,16 | 0,24 | 0,18 | 0,99 | 0,66 | 0,88 | oui |
| `42-produits-sans-avis`<br>Produits d'une catégorie sans aucun avis (MINUS) | 9 | 0,22 | 0,22 | 14,6 | 15,7 | 1,00 | 0,015 | 0,014 | oui |
| `43-produits-sans-offre`<br>Produits sans offre (FILTER NOT EXISTS) | 1 | 3,73 | 5,18 | 71,7 | 15,2 | 0,72 | 0,052 | 0,25 | oui |
| `44-auteurs-cinq-etoiles`<br>Personnes d'un pays ayant donné cinq étoiles (FILTER EXISTS) | 1 | 3,00 | 3,72 | 1 523 | 1 355 | 0,80 | 0,0020 | 0,0022 | oui |
| `45-optionnel-filtre-externe`<br>OPTIONAL dont le filtre porte sur une variable externe | 1 982 | 2,87 | 3,59 | 39,6 | 12,5 | 0,80 | 0,072 | 0,23 | oui |
| **agrégats** |  |  |  |  |  |  |  |  |  |
| `50-comptage-total`<br>Nombre de triplets du graphe par défaut | 1 | 23,5 | 28,7 | 200 | 143 | 0,82 | 0,12 | 0,16 | oui |
| `51-comptage-par-predicat`<br>Triplets par prédicat | 42 | 30,9 | 37,6 | 233 | 166 | 0,82 | 0,13 | 0,19 | oui |
| `52-personnes-par-pays`<br>Effectif et âges par pays | 23 | 13,0 | 15,7 | 190 | 60,8 | 0,83 | 0,069 | 0,21 | oui |
| `53-meilleures-notes`<br>Dix produits les mieux notés (au moins cinq avis) | 10 | 20,7 | 28,2 | 200 | 78,4 | 0,73 | 0,10 | 0,26 | oui |
| `54-prix-par-secteur`<br>Montant des offres par secteur du vendeur | 10 | 10,8 | 14,4 | 235 | 44,5 | 0,75 | 0,046 | 0,24 | oui |
| `55-valeurs-distinctes`<br>Nombre de personnes connues d'au moins une autre | 1 | 3,22 | 3,45 | 21,2 | 17,2 | 0,93 | 0,15 | 0,19 | oui |
| `56-etiquettes`<br>Étiquettes de produits, triées | 20 | 10,4 | 19,6 | 10,4 | 24,0 | 0,53 | 1,00 | 0,43 | oui |
| `57-plus-connectes`<br>Dix personnes qui en connaissent le plus | 10 | 14,7 | 15,8 | 1 071 | 121 | 0,93 | 0,014 | 0,12 | oui |
| `58-meilleurs-scores`<br>Dix meilleurs scores (tri de toute une colonne) | 10 | 10,6 | 12,2 | 197 | 66,6 | 0,87 | 0,054 | 0,16 | oui |
| `59-histogramme-notes`<br>Notes par source | 60 | 1,81 | 1,92 | 12,4 | 9,41 | 0,95 | 0,15 | 0,19 | oui |
| **chemins** |  |  |  |  |  |  |  |  |  |
| `60-amis-a-deux-sauts`<br>Chemin de longueur deux | 4 | 0,16 | 0,15 | 0,21 | 0,17 | 1,07 | 0,76 | 0,96 | oui |
| `61-amis-transitifs`<br>Personnes atteignables par connaissances (fermeture transitive) | 1 | 5,03 | 6,37 | 67,7 | 15,8 | 0,79 | 0,074 | 0,32 | oui |
| `62-ancetres-categorie`<br>Catégories englobantes | 6 | 0,15 | 0,15 | 0,23 | 0,16 | 1,00 | 0,65 | 0,92 | oui |
| `63-produits-sous-categorie`<br>Produits d'une catégorie et de ses sous-catégories | 1 | 0,16 | 0,18 | 498 | 65,9 | 0,90 | 0,00032 | 0,0025 | oui |
| `64-organisation-racine`<br>Organisation de tête d'une filiale | 1 | 0,16 | 0,15 | 0,24 | 0,17 | 1,00 | 0,65 | 0,92 | oui |
| `65-voisins-deux-sens`<br>Voisins dans les deux sens (alternative et inverse) | 8 | 0,15 | 0,15 | 0,22 | 0,17 | 1,01 | 0,69 | 0,88 | oui |
| `66-proprietes-hors-liens`<br>Valeurs d'une personne hors liens (ensemble nié) | 10 | 0,15 | 0,15 | 0,20 | 0,17 | 0,98 | 0,76 | 0,89 | oui |
| `67-chemin-existe`<br>Existe-t-il un chemin de connaissances entre deux personnes ? | 1 | 1,47 | 1,84 | 64,5 | 13,8 | 0,80 | 0,023 | 0,11 | oui |
| `68-filiales`<br>Toutes les filiales d'une organisation | 1 | 0,15 | 0,15 | 0,18 | 0,16 | 1,00 | 0,83 | 0,95 | oui |
| **graphes nommés** |  |  |  |  |  |  |  |  |  |
| `70-avis-par-source`<br>Avis par graphe nommé | 12 | 1,68 | 1,71 | 10,5 | 8,14 | 0,98 | 0,16 | 0,21 | oui |
| `71-graphe-precis`<br>Avis d'un produit dans une source donnée | 1 | 0,15 | 0,18 | 0,20 | 0,16 | 0,84 | 0,77 | 0,91 | oui |
| `72-sources-fiables`<br>Cinq étoiles par source fiable (jointure défaut / nommés) | 5 | 0,26 | 0,27 | 36,2 | 7,10 | 0,96 | 0,0072 | 0,037 | oui |
| `73-from-named`<br>FROM NAMED : un seul graphe nommé visible | 1 | 0,79 | 0,84 | 4,86 | 4,03 | 0,94 | 0,16 | 0,20 | oui |
| `74-from`<br>FROM : un graphe nommé comme graphe par défaut | 1 | 0,23 | 0,23 | 0,86 | 1,31 | 1,00 | 0,27 | 0,18 | oui |
| `75-tous-les-graphes`<br>Nombre de quads des graphes nommés | 1 | 7,91 | 8,11 | 229 | 142 | 0,98 | 0,035 | 0,056 | oui |
| **sous-requêtes et construction** |  |  |  |  |  |  |  |  |  |
| `80-sous-requete-top`<br>Offres des cinq produits les plus commentés (sous-requête) | 5 | 7,58 | 8,21 | 713 | 56,6 | 0,92 | 0,011 | 0,13 | oui |
| `81-values-pays`<br>Effectifs de pays donnés par VALUES, dont un inconnu | 4 | 0,51 | 0,53 | 3,02 | 3,01 | 0,97 | 0,17 | 0,17 | oui |
| `82-prix-ttc`<br>Valeurs calculées : arrondi et condition | 44 | 0,29 | 0,41 | 1,61 | 0,45 | 0,69 | 0,18 | 0,64 | oui |
| `83-construct-voisinage`<br>CONSTRUCT du voisinage d'une personne | 5 | 0,15 | 0,15 | 0,20 | 0,17 | 1,00 | 0,76 | 0,91 | oui |
| `84-construct-avis`<br>CONSTRUCT avec nœud anonyme dans le gabarit | 17 | 1,70 | 1,68 | 10,3 | 9,15 | 1,01 | 0,16 | 0,19 | oui |
| `85-adresses`<br>Adresses (nœuds anonymes des données dans les résultats) | 904 | 4,52 | 7,91 | 85,2 | 16,9 | 0,57 | 0,053 | 0,27 | oui |
| **RDF 1.2** |  |  |  |  |  |  |  |  |  |
| `90-reifications`<br>Triplets réifiés filtrés sur une annotation | 822 | 2,98 | 4,41 | 109 | 13,8 | 0,67 | 0,027 | 0,22 | oui |
| `91-reification-syntaxe`<br>Syntaxe << >> avec réificateur | 0 | 0,42 | 0,43 | 60,1 | 6,52 | 0,99 | 0,0070 | 0,064 | oui |
| `92-termes-imbriques`<br>Termes-triplets imbriqués | 1 600 | 1,11 | 1,15 | 32,3 | 5,27 | 0,96 | 0,034 | 0,21 | oui |
| `93-fonctions-triplet`<br>SUBJECT() et regroupement | 10 | 3,62 | 4,34 | 257 | 29,4 | 0,83 | 0,014 | 0,12 | oui |
| `94-direction`<br>Littéraux à direction de base | 1 600 | 5,65 | 15,8 | 82,3 | 15,6 | 0,36 | 0,069 | 0,36 | oui |
| `95-triplets-en-resultat`<br>Termes-triplets dans les résultats | 710 | 2,89 | 4,28 | 44,4 | 8,97 | 0,68 | 0,065 | 0,32 | oui |
| **zoo** |  |  |  |  |  |  |  |  |  |
| `96-zoo`<br>Termes inhabituels rendus tels quels | 46 | 0,16 | 0,16 | 0,43 | 0,21 | 1,02 | 0,38 | 0,78 | oui |
| `97-zoo-chaines`<br>Fonctions de chaînes sur des textes inhabituels | 17 | 0,21 | 0,21 | 0,51 | 0,29 | 0,99 | 0,40 | 0,72 | oui |
| `98-zoo-types`<br>Types, langues et natures des termes inhabituels | 46 | 0,20 | 0,23 | 0,68 | 0,37 | 0,88 | 0,30 | 0,55 | oui |
| `99-zoo-construct`<br>Termes inhabituels à travers CONSTRUCT | 46 | 0,18 | 0,18 | 0,43 | 0,22 | 0,96 | 0,41 | 0,79 | oui |

Résultats comparés entre moteurs : 1 233 ; différents : 0.

Rapport des latences **rusted-store / rusted-store-disque** par catégorie (inférieur à 1 : rusted-store est plus rapide) :

| Catégorie | Requêtes | Moyenne géométrique | Plus petit | Plus grand | Requêtes où rusted-store est plus rapide |
|---|---:|---:|---:|---:|---:|
| accès ponctuels | 7 | 0,93 | 0,89 | 0,98 | 7 |
| jointures | 8 | 0,82 | 0,70 | 0,94 | 8 |
| filtres | 8 | 0,72 | 0,48 | 1,22 | 7 |
| optionnels et négation | 6 | 0,84 | 0,72 | 1,00 | 6 |
| agrégats | 10 | 0,81 | 0,53 | 0,95 | 10 |
| chemins | 9 | 0,94 | 0,79 | 1,07 | 4 |
| graphes nommés | 6 | 0,95 | 0,84 | 1,00 | 5 |
| sous-requêtes et construction | 6 | 0,84 | 0,57 | 1,01 | 5 |
| RDF 1.2 | 6 | 0,71 | 0,36 | 0,99 | 6 |
| zoo | 4 | 0,96 | 0,88 | 1,02 | 3 |
| **Ensemble** | **70** | **0,84** | 0,36 | 1,22 | 61 |

Rapport des latences **rusted-store / oxigraph** par catégorie (inférieur à 1 : rusted-store est plus rapide) :

| Catégorie | Requêtes | Moyenne géométrique | Plus petit | Plus grand | Requêtes où rusted-store est plus rapide |
|---|---:|---:|---:|---:|---:|
| accès ponctuels | 7 | 0,59 | 0,42 | 0,87 | 7 |
| jointures | 8 | 0,17 | 0,045 | 0,73 | 8 |
| filtres | 8 | 0,15 | 0,027 | 0,57 | 8 |
| optionnels et négation | 6 | 0,042 | 0,0020 | 0,66 | 6 |
| agrégats | 10 | 0,098 | 0,014 | 1,00 | 10 |
| chemins | 9 | 0,16 | 0,00032 | 0,83 | 9 |
| graphes nommés | 6 | 0,11 | 0,0072 | 0,77 | 6 |
| sous-requêtes et construction | 6 | 0,11 | 0,011 | 0,76 | 6 |
| RDF 1.2 | 6 | 0,027 | 0,0070 | 0,069 | 6 |
| zoo | 4 | 0,37 | 0,30 | 0,41 | 4 |
| **Ensemble** | **70** | **0,13** | 0,00032 | 1,00 | 70 |

Rapport des latences **rusted-store / oxigraph-memoire** par catégorie (inférieur à 1 : rusted-store est plus rapide) :

| Catégorie | Requêtes | Moyenne géométrique | Plus petit | Plus grand | Requêtes où rusted-store est plus rapide |
|---|---:|---:|---:|---:|---:|
| accès ponctuels | 7 | 0,80 | 0,72 | 0,92 | 7 |
| jointures | 8 | 0,46 | 0,23 | 1,04 | 7 |
| filtres | 8 | 0,33 | 0,16 | 0,77 | 8 |
| optionnels et négation | 6 | 0,086 | 0,0022 | 0,88 | 6 |
| agrégats | 10 | 0,20 | 0,12 | 0,43 | 10 |
| chemins | 9 | 0,33 | 0,0025 | 0,96 | 9 |
| graphes nommés | 6 | 0,15 | 0,037 | 0,91 | 6 |
| sous-requêtes et construction | 6 | 0,29 | 0,13 | 0,91 | 6 |
| RDF 1.2 | 6 | 0,19 | 0,064 | 0,36 | 6 |
| zoo | 4 | 0,70 | 0,55 | 0,79 | 4 |
| **Ensemble** | **70** | **0,29** | 0,0022 | 1,04 | 69 |

### 3.3 Débit

Requêtes « interactives » du corpus (marquées `mix`), tirées au hasard et enchaînées sans pause pendant 10 s.

|  | rusted-store | rusted-store-disque | oxigraph | oxigraph-memoire |
|---|---:|---:|---:|---:|
| 1 client(s) : requêtes par seconde | 5 356 | 4 928 | 2 729 | 4 309 |
| 4 client(s) : requêtes par seconde | 11 396 | 10 747 | 5 419 | 8 471 |

### 3.4 Écritures

|  | rusted-store | rusted-store-disque | oxigraph | oxigraph-memoire |
|---|---:|---:|---:|---:|
| `INSERT DATA` d'un triplet : latence médiane (ms) | 0,53 | 0,54 | 0,11 | 0,11 |
| `INSERT DATA` d'un triplet : 95ᵉ centile (ms) | 0,63 | 0,63 | 0,16 | 0,15 |
| `INSERT DATA` de 10 000 triplets (ms) | 23,5 | 36,6 | 44,7 | 30,9 |
| `DELETE WHERE` de ces triplets (ms) | 3,99 | 3,92 | 34,4 | 13,8 |

## 4. Lecture et limites

**Complétude.** Les suites du W3C sont la mesure de référence, mais seul rusted-store y est soumis par ce banc. Les sondes
donnent la même grille à tous les moteurs ; leurs résultats attendus viennent de la lecture des spécifications par l'auteur du
banc : une sonde en échec se vérifie d'abord contre la spécification. Un échec n'est pas toujours un défaut de conformité :
les sondes de formats (lire ou écrire RDF/XML, JSON-LD, N3, exporter le jeu de données) mesurent une couverture qu'aucune
spécification n'impose, et quelques autres portent sur des points recommandés ou facultatifs, ce que dit leur intitulé.

**Justesse.** Un accord entre deux moteurs n'est pas une preuve : ils peuvent se tromper de la même façon. Un écart désigne une
requête à examiner, pas un coupable. La comparaison porte sur les valeurs, non sur les formes lexicales des nombres calculés,
que les spécifications laissent libres. Les requêtes aléatoires évitent ce qui est laissé au choix des moteurs : `LIMIT` sans
ordre total, `GROUP_CONCAT`, `SAMPLE`, fonctions non déterministes, `DESCRIBE`. Le jeu de données n'utilise que des formes
lexicales qu'aucun moteur ne réécrit ; les sondes « formes lexicales conservées » et « types dérivés conservés » montrent ce
que fait chaque moteur des autres.

**Performances.** Les temps sont ceux d'un client sur la même machine que le serveur : ils comprennent l'aller-retour HTTP et
le travail du client (de l'ordre du dixième de milliseconde par requête), qui dominent les requêtes les plus courtes et
bornent le débit mesuré sur une petite machine. Les moteurs sont dans leur configuration par défaut et n'ont pas la même
architecture — voir la ligne « Configuration » en tête de rapport : une empreinte mémoire et une durée d'ouverture ne se
comparent qu'en gardant cela en tête. Le banc ne vérifie pas ce que chaque moteur garantit quand une écriture est acquittée :
les latences d'écriture ne sont comparables qu'à garanties égales. Les données sont synthétiques ; les durées varient d'une
exécution à l'autre.

**Rejouer.** `scripts/benchmark.sh` avec la même graine redonne les mêmes données, les mêmes paramètres et les mêmes requêtes
aléatoires. Mesures brutes : `resultats.json`, à côté de ce rapport.
