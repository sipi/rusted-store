# Banc comparatif : complétude, justesse, performances

> **Rapport d'exemple.** Ce document est la sortie d'une exécution complète du banc comparatif
> (`scripts/benchmark.sh`, décrit dans [`bench/README.md`](../bench/README.md)) sur le bac à sable de
> développement : 2 cœurs virtuels, 3,8 Gio de mémoire. Cette note mise à part, il est versionné tel que le
> banc l'a écrit, pour montrer ce qu'il produit et donner un point de comparaison. Les fichiers qu'il cite
> (`resultats.json`, `ecarts/`) accompagnent chaque exécution dans `target/banc/resultats/` et ne sont pas
> versionnés.
>
> **Les durées varient** d'une exécution et d'une machine à l'autre. Une exécution précédente, sur une autre
> instance du même bac à sable, en donne la mesure. Sondes, accords et nombres de lignes y étaient les mêmes.
> Les latences médianes y étaient plus courtes de 2 à 9 % en moyenne selon le moteur, une requête donnée
> s'écartant de −43 % à +42 % ; le rapport des latences entre moteurs valait 8,1 et 3,8 (ici 7,6 et 3,7) ; les
> chargements de rusted-store et d'Oxigraph sur disque étaient plus courts d'un quart. Les grandeurs mesurées
> une seule fois par exécution sont les moins sûres : l'ouverture d'Oxigraph y prenait 22 ms (ici 42),
> l'`INSERT DATA` de 10 000 triplets par rusted-store 21,6 ms (ici 40,0).

> Produit par `scripts/benchmark.sh` le 2026-11-11 19:41 (mode complet, graine 1) en 9 min 28 s.

|  |  |
|---|---|
| Machine | Intel(R) Xeon(R) Processor @ 2.60GHz, 2 cœur(s), 3.8 Gio de mémoire, Linux x86_64 |
| Moteur étudié | **rusted-store** — rusted 0.1.0 |
| Moteur comparé | **oxigraph** — oxigraph 0.5.13 |
| Moteur comparé | **oxigraph-memoire** — oxigraph 0.5.13 (variante de oxigraph : mesurée, ni sondée ni comparée) |
| Configuration | rusted-store : données en mémoire vive, journal et points de contrôle sur disque ; plafond de mémoire par requête de 512 Mio (valeur par défaut du serveur) ; oxigraph : stockage sur disque (RocksDB) ; ni plafond de mémoire ni délai par requête (le délai est tenu par le client du banc) ; oxigraph-memoire : Oxigraph sans stockage : données en mémoire vive, chargées par HTTP, rien n'est conservé |
| RDF 1.2 | données et requêtes RDF 1.2 incluses |

## Synthèse

|  | rusted-store | oxigraph | oxigraph-memoire |
|---|---|---|---|
| Suites de tests du W3C | 2 683 réussis sur 2 683 exécutés, 147 ignorés | non exécutées par ce banc | non exécutées par ce banc |
| Sondes de fonctionnalités réussies | 278 sur 285 | 277 sur 285 | — |
| Justesse, face à oxigraph | requêtes du corpus : 221 accords sur 221<br>requêtes aléatoires : 3 000 accords sur 3 000<br>mises à jour aléatoires : 600 accords sur 600 | (référence) | — |
| Chargement de 1 014 602 quads | 1,2 s (840 917 quads/s) | 6,3 s (160 042 quads/s) | 2,6 s (397 837 quads/s) |
| Ouverture du serveur sur les données chargées | 247 ms | 42 ms | — |
| Mémoire résidente en fin de mesures | 141 Mio | 94,8 Mio | 352 Mio |
| Latence des requêtes | référence de la comparaison | 7,56 fois celle de rusted-store en moyenne géométrique ; rusted-store plus rapide sur 70 requêtes sur 70 | 3,73 fois celle de rusted-store en moyenne géométrique ; rusted-store plus rapide sur 70 requêtes sur 70 |
| Débit à 4 clients (requêtes/s) | 10 419 | 4 442 | 7 228 |
| `INSERT DATA` d'un triplet (médiane) | 0,65 ms | 0,16 ms | 0,13 ms |

Chaque chiffre est détaillé dans la section correspondante ; la dernière section dit ce qu'il établit et ce qu'il n'établit pas.

## 1. Complétude

### 1.1 Suites de tests du W3C

Exécutées par le harnais du dépôt (`rusted-testsuite`) sur rusted-store seulement, à la révision `202a74e` de `w3c/rdf-tests`. Les tests ignorés portent sur l'inférence, hors du périmètre du projet (détail et tolérances du harnais : `docs/conformite.md`).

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

| Catégorie | Sondes | rusted-store | oxigraph |
|---|---:|---:|---:|
| Formes de requête | 17 | 17 | 17 |
| Motifs de graphe | 22 | 22 | 22 |
| Jeux de données et graphes nommés | 10 | 10 | 10 |
| Modificateurs de solutions | 9 | 9 | 9 |
| Agrégats | 18 | 18 | 18 |
| Chemins de propriétés | 18 | 18 | 16 |
| Opérateurs et types | 23 | 23 | 21 |
| Fonctions sur les termes | 14 | 14 | 14 |
| Fonctions sur les chaînes | 14 | 13 | 13 |
| Fonctions numériques | 4 | 4 | 4 |
| Fonctions sur les dates | 7 | 7 | 7 |
| Fonctions de hachage | 5 | 5 | 5 |
| Conversions de types | 10 | 10 | 10 |
| SPARQL 1.2 : termes-triplets | 15 | 15 | 15 |
| SPARQL 1.2 : direction de base, version | 7 | 7 | 7 |
| Mises à jour | 32 | 32 | 32 |
| Validation des requêtes | 9 | 9 | 9 |
| SPARQL Protocol | 13 | 13 | 12 |
| Formats de résultats | 9 | 7 | 9 |
| Graph Store Protocol | 14 | 12 | 14 |
| Syntaxes RDF en lecture | 9 | 7 | 7 |
| Syntaxes RDF 1.2 en lecture | 6 | 6 | 6 |
| **Total** | **285** | **278** | **277** |

Sondes non réussies par au moins un moteur :

| Catégorie | Sonde | Spécification | rusted-store | oxigraph |
|---|---|---|---|---|
| Chemins de propriétés | Alternative : les doublons sont conservés | SPARQL 1.1 | ✓ | ✗ résultat inattendu |
| Chemins de propriétés | Alternative d'un même prédicat ( p\|p ) : deux solutions | SPARQL 1.1 | ✓ | ✗ résultat inattendu |
| Opérateurs et types | sameTerm distingue les formes lexicales | SPARQL 1.1 | ✓ | ✗ résultat inattendu |
| Opérateurs et types | Comparaison de booléens | SPARQL 1.1 | ✓ | ✗ résultat inattendu |
| Fonctions sur les chaînes | REGEX : référence arrière | SPARQL 1.1 | ✗ résultat inattendu | ✗ résultat inattendu |
| SPARQL Protocol | Mise à jour par GET : refusée | Protocole | ✓ | ✗ résultat inattendu |
| Formats de résultats | CONSTRUCT en RDF/XML | Protocole | ✗ refusé | ✓ |
| Formats de résultats | CONSTRUCT en JSON-LD | Protocole | ✗ refusé | ✓ |
| Graph Store Protocol | GET en RDF/XML | GSP | ✗ refusé | ✓ |
| Graph Store Protocol | GET en JSON-LD | GSP | ✗ refusé | ✓ |
| Syntaxes RDF en lecture | JSON-LD | JSON-LD | ✗ refusé | ✓ |
| Syntaxes RDF en lecture | N3 (sous-ensemble RDF) | soumission W3C | ✗ refusé | ✓ |
| Syntaxes RDF en lecture | Formes lexicales conservées ("01"^^xsd:integer) | RDF 1.1 | ✓ | ✗ résultat inattendu |
| Syntaxes RDF en lecture | Types dérivés conservés ("7"^^xsd:int) | RDF 1.1 | ✓ | ✗ résultat inattendu |

## 2. Justesse

Chaque moteur reçoit les mêmes données (3 242 quads, graine 1, énoncés RDF 1.2 compris), les mêmes requêtes et les mêmes mises à jour ; ses résultats sont comparés à ceux de **oxigraph**. Les résultats sont ramenés à une forme canonique : ordre des lignes ignoré (sauf requête à ordre total), nœuds anonymes appariés, nombres, booléens et dates comparés par valeur.

| Épreuve | Moteur | Cas | Accords avec oxigraph | Détail |
|---|---|---:|---:|---|
| Données chargées puis exportées | rusted-store | 1 | 1 | identiques |
| Requêtes du corpus | rusted-store | 221 | 221 | 179 à résultat non vide, 5 non comparées |
| Requêtes aléatoires | rusted-store | 3 000 | 3 000 | 1 368 à résultat non vide |
| Mises à jour aléatoires | rusted-store | 600 | 600 | 0 refusées par les deux moteurs |

Mises à jour tirées : INSERT DATA (143), INSERT WHERE (101), DELETE/INSERT WHERE (78), DELETE WHERE (76), DELETE DATA (55), DELETE … WHERE (37), CREATE (27), COPY (25), ADD (21), DROP (14), MOVE (12), CLEAR (11).

### Écarts

Aucun écart.

## 3. Performances

Jeu de données : 1 014 602 quads (121 Mo de N-Quads) — 31 000 personnes, 16 000 produits, 22 000 offres, 38 000 avis répartis dans 12 graphes nommés. Chaque moteur est mesuré seul, par le même client HTTP sur la même machine ; son mode de stockage figure en tête de rapport et dans le premier tableau.

### 3.1 Chargement, ouverture, empreinte

|  | rusted-store | oxigraph | oxigraph-memoire |
|---|---:|---:|---:|
| Mode de chargement | commande de chargement | commande de chargement | envoi par HTTP |
| Chargement | 1,2 s (840 917 quads/s) | 6,3 s (160 042 quads/s) | 2,6 s (397 837 quads/s) |
| Mémoire résidente au plus haut pendant le chargement (Mio) | 189 | 1 125 | — |
| Taille sur disque après chargement (Mio) | 33,3 | 103 | — |
| Ouverture du serveur sur les données chargées (jusqu'à la première réponse) | 247 ms | 42 ms | — |
| Mémoire résidente après ouverture (Mio) | 121 | 19,4 | 344 |
| Mémoire résidente en fin de mesures (Mio) | 141 | 94,8 | 352 |
| Mémoire résidente au plus haut du serveur (Mio) | 156 | 94,8 | 373 |
| Quads comptés après chargement | 1 014 602 | 1 014 602 | 1 014 602 |

### 3.2 Requêtes

Latence médiane d'une requête, vue du client, résultats lus en entier (JSON pour `SELECT` et `ASK`, N-Triples pour `CONSTRUCT`). Chaque requête à paramètres est jouée avec 10 jeux de paramètres, les mêmes pour tous les moteurs, pendant au moins 2,0 s par moteur.

| Requête | Lignes | rusted-store (ms) | oxigraph (ms) | oxigraph-memoire (ms) | rusted-store / oxigraph | rusted-store / oxigraph-memoire | Mêmes résultats |
|---|---:|---:|---:|---:|---:|---:|---|
| **accès ponctuels** |  |  |  |  |  |  |  |
| `10-fiche-personne`<br>Toutes les propriétés d'une personne | 13 | 0,16 | 0,25 | 0,18 | 0,63 | 0,89 | oui |
| `11-etoile-personne`<br>Étoile autour d'une personne, avec propriétés facultatives | 1 | 0,18 | 0,30 | 0,24 | 0,58 | 0,72 | oui |
| `12-fiche-produit`<br>Fiche d'un produit : libellé, prix, producteur, catégories | 1 | 0,16 | 0,25 | 0,23 | 0,65 | 0,72 | oui |
| `13-offres-produit`<br>Dix offres les moins chères d'un produit | 2 | 0,17 | 0,34 | 0,21 | 0,49 | 0,80 | oui |
| `14-avis-produit`<br>Vingt derniers avis sur un produit, toutes sources confondues | 3 | 0,18 | 0,58 | 0,25 | 0,31 | 0,71 | oui |
| `15-existe-lien`<br>Deux personnes se connaissent-elles ? | 1 | 0,13 | 0,17 | 0,15 | 0,76 | 0,87 | oui |
| `16-description`<br>DESCRIBE d'une personne (contenu propre à chaque moteur : non comparé) | 14 | 0,14 | 0,28 | 0,15 | 0,51 | 0,96 | non comparé |
| **jointures** |  |  |  |  |  |  |  |
| `20-amis-meme-pays`<br>Amis d'une personne vivant dans le même pays | 0 | 0,16 | 0,22 | 0,19 | 0,72 | 0,84 | oui |
| `21-amis-d-amis`<br>Amis d'amis, sans doublon | 4 | 0,14 | 0,25 | 0,18 | 0,56 | 0,80 | oui |
| `22-collegues`<br>Collègues d'une personne | 29 | 0,17 | 0,74 | 0,29 | 0,23 | 0,60 | oui |
| `23-collegues-qui-se-connaissent`<br>Collègues qui se connaissent, sur tout le graphe | 1 | 40,4 | 554 | 146 | 0,073 | 0,28 | oui |
| `24-triangles`<br>Triangles du réseau de connaissances | 1 | 55,1 | 1 116 | 284 | 0,049 | 0,19 | oui |
| `25-meilleures-offres-pays`<br>Produits d'un pays vendus sous leur prix de référence | 10 | 2,21 | 18,7 | 8,33 | 0,12 | 0,27 | oui |
| `26-avis-de-collegues`<br>Avis rédigés par les collègues d'une personne | 22 | 0,29 | 0,80 | 0,31 | 0,36 | 0,93 | oui |
| `27-vendeur-et-producteur-du-meme-pays`<br>Offres dont vendeur et producteur sont du même pays | 1 | 24,4 | 405 | 115 | 0,060 | 0,21 | oui |
| **filtres** |  |  |  |  |  |  |  |
| `30-tranche-d-age`<br>Personnes d'une tranche d'âge | 1 | 1,64 | 10,2 | 11,8 | 0,16 | 0,14 | oui |
| `31-prix-categorie`<br>Produits d'une catégorie dans une fourchette de prix | 15 | 0,20 | 0,75 | 0,32 | 0,26 | 0,60 | oui |
| `32-recherche-nom`<br>Recherche par expression rationnelle sur les noms | 776 | 1,81 | 19,5 | 12,3 | 0,093 | 0,15 | oui |
| `33-recherche-sous-chaine`<br>Sous-chaîne insensible à la casse | 1 | 6,05 | 20,6 | 15,4 | 0,29 | 0,39 | oui |
| `34-libelles-langue`<br>Libellés dans une langue | 1 | 6,34 | 78,3 | 25,7 | 0,081 | 0,25 | oui |
| `35-inscrits-annee`<br>Inscriptions d'une année (fonction sur la date) | 1 | 2,85 | 10,5 | 12,4 | 0,27 | 0,23 | oui |
| `36-inscrits-periode`<br>Inscriptions d'un mois (comparaison de dates) | 165 | 5,98 | 10,8 | 11,2 | 0,55 | 0,53 | oui |
| `37-fonctions-chaines`<br>Fonctions de chaînes dans le filtre et la projection | 50 | 8,59 | 266 | 54,3 | 0,032 | 0,16 | oui |
| **optionnels et négation** |  |  |  |  |  |  |  |
| `40-optionnels`<br>Trois OPTIONAL indépendants | 1 675 | 2,26 | 29,6 | 7,83 | 0,076 | 0,29 | oui |
| `41-union-contacts`<br>Connaissances dans les deux sens (UNION) | 5 | 0,16 | 0,23 | 0,18 | 0,69 | 0,88 | oui |
| `42-produits-sans-avis`<br>Produits d'une catégorie sans aucun avis (MINUS) | 9 | 0,23 | 16,3 | 20,9 | 0,014 | 0,011 | oui |
| `43-produits-sans-offre`<br>Produits sans offre (FILTER NOT EXISTS) | 1 | 3,45 | 72,7 | 27,9 | 0,047 | 0,12 | oui |
| `44-auteurs-cinq-etoiles`<br>Personnes d'un pays ayant donné cinq étoiles (FILTER EXISTS) | 1 | 3,26 | 1 461 | 1 635 | 0,0022 | 0,0020 | oui |
| `45-optionnel-filtre-externe`<br>OPTIONAL dont le filtre porte sur une variable externe | 1 982 | 3,42 | 44,0 | 15,2 | 0,078 | 0,23 | oui |
| **agrégats** |  |  |  |  |  |  |  |
| `50-comptage-total`<br>Nombre de triplets du graphe par défaut | 1 | 22,9 | 213 | 138 | 0,11 | 0,17 | oui |
| `51-comptage-par-predicat`<br>Triplets par prédicat | 42 | 29,1 | 222 | 176 | 0,13 | 0,17 | oui |
| `52-personnes-par-pays`<br>Effectif et âges par pays | 23 | 15,8 | 184 | 62,8 | 0,086 | 0,25 | oui |
| `53-meilleures-notes`<br>Dix produits les mieux notés (au moins cinq avis) | 10 | 23,7 | 179 | 87,0 | 0,13 | 0,27 | oui |
| `54-prix-par-secteur`<br>Montant des offres par secteur du vendeur | 10 | 14,1 | 211 | 52,8 | 0,067 | 0,27 | oui |
| `55-valeurs-distinctes`<br>Nombre de personnes connues d'au moins une autre | 1 | 3,26 | 20,2 | 22,2 | 0,16 | 0,15 | oui |
| `56-etiquettes`<br>Étiquettes de produits, triées | 20 | 10,2 | 10,8 | 25,7 | 0,95 | 0,40 | oui |
| `57-plus-connectes`<br>Dix personnes qui en connaissent le plus | 10 | 17,3 | 1 041 | 124 | 0,017 | 0,14 | oui |
| `58-meilleurs-scores`<br>Dix meilleurs scores (tri de toute une colonne) | 10 | 10,4 | 198 | 71,3 | 0,052 | 0,15 | oui |
| `59-histogramme-notes`<br>Notes par source | 60 | 1,90 | 11,8 | 10,6 | 0,16 | 0,18 | oui |
| **chemins** |  |  |  |  |  |  |  |
| `60-amis-a-deux-sauts`<br>Chemin de longueur deux | 4 | 0,15 | 0,21 | 0,16 | 0,70 | 0,92 | oui |
| `61-amis-transitifs`<br>Personnes atteignables par connaissances (fermeture transitive) | 1 | 7,20 | 71,6 | 31,1 | 0,10 | 0,23 | oui |
| `62-ancetres-categorie`<br>Catégories englobantes | 6 | 0,15 | 0,22 | 0,17 | 0,72 | 0,92 | oui |
| `63-produits-sous-categorie`<br>Produits d'une catégorie et de ses sous-catégories | 1 | 0,17 | 489 | 67,8 | 0,00034 | 0,0025 | oui |
| `64-organisation-racine`<br>Organisation de tête d'une filiale | 1 | 0,14 | 0,26 | 0,17 | 0,55 | 0,84 | oui |
| `65-voisins-deux-sens`<br>Voisins dans les deux sens (alternative et inverse) | 8 | 0,16 | 0,22 | 0,17 | 0,73 | 0,95 | oui |
| `66-proprietes-hors-liens`<br>Valeurs d'une personne hors liens (ensemble nié) | 10 | 0,16 | 0,23 | 0,17 | 0,68 | 0,90 | oui |
| `67-chemin-existe`<br>Existe-t-il un chemin de connaissances entre deux personnes ? | 1 | 1,70 | 74,1 | 20,0 | 0,023 | 0,085 | oui |
| `68-filiales`<br>Toutes les filiales d'une organisation | 1 | 0,15 | 0,18 | 0,18 | 0,86 | 0,86 | oui |
| **graphes nommés** |  |  |  |  |  |  |  |
| `70-avis-par-source`<br>Avis par graphe nommé | 12 | 1,73 | 11,8 | 10,1 | 0,15 | 0,17 | oui |
| `71-graphe-precis`<br>Avis d'un produit dans une source donnée | 1 | 0,15 | 0,22 | 0,17 | 0,70 | 0,87 | oui |
| `72-sources-fiables`<br>Cinq étoiles par source fiable (jointure défaut / nommés) | 5 | 0,26 | 36,4 | 7,36 | 0,0072 | 0,036 | oui |
| `73-from-named`<br>FROM NAMED : un seul graphe nommé visible | 1 | 0,81 | 5,29 | 5,01 | 0,15 | 0,16 | oui |
| `74-from`<br>FROM : un graphe nommé comme graphe par défaut | 1 | 0,23 | 0,93 | 1,59 | 0,24 | 0,14 | oui |
| `75-tous-les-graphes`<br>Nombre de quads des graphes nommés | 1 | 8,15 | 240 | 141 | 0,034 | 0,058 | oui |
| **sous-requêtes et construction** |  |  |  |  |  |  |  |
| `80-sous-requete-top`<br>Offres des cinq produits les plus commentés (sous-requête) | 5 | 8,65 | 652 | 64,7 | 0,013 | 0,13 | oui |
| `81-values-pays`<br>Effectifs de pays donnés par VALUES, dont un inconnu | 4 | 0,56 | 3,32 | 3,50 | 0,17 | 0,16 | oui |
| `82-prix-ttc`<br>Valeurs calculées : arrondi et condition | 44 | 0,29 | 1,79 | 0,48 | 0,16 | 0,62 | oui |
| `83-construct-voisinage`<br>CONSTRUCT du voisinage d'une personne | 5 | 0,16 | 0,19 | 0,18 | 0,84 | 0,92 | oui |
| `84-construct-avis`<br>CONSTRUCT avec nœud anonyme dans le gabarit | 17 | 1,72 | 11,0 | 9,50 | 0,16 | 0,18 | oui |
| `85-adresses`<br>Adresses (nœuds anonymes des données dans les résultats) | 904 | 4,69 | 79,2 | 18,4 | 0,059 | 0,26 | oui |
| **RDF 1.2** |  |  |  |  |  |  |  |
| `90-reifications`<br>Triplets réifiés filtrés sur une annotation | 822 | 2,80 | 114 | 14,3 | 0,024 | 0,20 | oui |
| `91-reification-syntaxe`<br>Syntaxe << >> avec réificateur | 0 | 0,48 | 57,9 | 8,20 | 0,0083 | 0,059 | oui |
| `92-termes-imbriques`<br>Termes-triplets imbriqués | 1 600 | 1,36 | 31,9 | 5,62 | 0,043 | 0,24 | oui |
| `93-fonctions-triplet`<br>SUBJECT() et regroupement | 10 | 3,82 | 231 | 34,0 | 0,017 | 0,11 | oui |
| `94-direction`<br>Littéraux à direction de base | 1 600 | 5,81 | 63,3 | 20,3 | 0,092 | 0,29 | oui |
| `95-triplets-en-resultat`<br>Termes-triplets dans les résultats | 710 | 2,97 | 43,9 | 10,1 | 0,068 | 0,29 | oui |
| **zoo** |  |  |  |  |  |  |  |
| `96-zoo`<br>Termes inhabituels rendus tels quels | 46 | 0,17 | 0,49 | 0,24 | 0,35 | 0,74 | oui |
| `97-zoo-chaines`<br>Fonctions de chaînes sur des textes inhabituels | 17 | 0,23 | 0,52 | 0,28 | 0,43 | 0,80 | oui |
| `98-zoo-types`<br>Types, langues et natures des termes inhabituels | 46 | 0,23 | 0,72 | 0,30 | 0,32 | 0,77 | oui |
| `99-zoo-construct`<br>Termes inhabituels à travers CONSTRUCT | 46 | 0,20 | 0,50 | 0,24 | 0,40 | 0,83 | oui |

Résultats comparés entre moteurs : 822 ; différents : 0.

Rapport des latences **rusted-store / oxigraph** par catégorie (inférieur à 1 : rusted-store est plus rapide) :

| Catégorie | Requêtes | Moyenne géométrique | Plus petit | Plus grand | Requêtes où rusted-store est plus rapide |
|---|---:|---:|---:|---:|---:|
| accès ponctuels | 7 | 0,54 | 0,31 | 0,76 | 7 |
| jointures | 8 | 0,17 | 0,049 | 0,72 | 8 |
| filtres | 8 | 0,16 | 0,032 | 0,55 | 8 |
| optionnels et négation | 6 | 0,043 | 0,0022 | 0,69 | 6 |
| agrégats | 10 | 0,11 | 0,017 | 0,95 | 10 |
| chemins | 9 | 0,17 | 0,00034 | 0,86 | 9 |
| graphes nommés | 6 | 0,099 | 0,0072 | 0,70 | 6 |
| sous-requêtes et construction | 6 | 0,12 | 0,013 | 0,84 | 6 |
| RDF 1.2 | 6 | 0,031 | 0,0083 | 0,092 | 6 |
| zoo | 4 | 0,37 | 0,32 | 0,43 | 4 |
| **Ensemble** | **70** | **0,13** | 0,00034 | 0,95 | 70 |

Rapport des latences **rusted-store / oxigraph-memoire** par catégorie (inférieur à 1 : rusted-store est plus rapide) :

| Catégorie | Requêtes | Moyenne géométrique | Plus petit | Plus grand | Requêtes où rusted-store est plus rapide |
|---|---:|---:|---:|---:|---:|
| accès ponctuels | 7 | 0,81 | 0,71 | 0,96 | 7 |
| jointures | 8 | 0,43 | 0,19 | 0,93 | 8 |
| filtres | 8 | 0,26 | 0,14 | 0,60 | 8 |
| optionnels et négation | 6 | 0,073 | 0,0020 | 0,88 | 6 |
| agrégats | 10 | 0,20 | 0,14 | 0,40 | 10 |
| chemins | 9 | 0,31 | 0,0025 | 0,95 | 9 |
| graphes nommés | 6 | 0,14 | 0,036 | 0,87 | 6 |
| sous-requêtes et construction | 6 | 0,29 | 0,13 | 0,92 | 6 |
| RDF 1.2 | 6 | 0,17 | 0,059 | 0,29 | 6 |
| zoo | 4 | 0,78 | 0,74 | 0,83 | 4 |
| **Ensemble** | **70** | **0,27** | 0,0020 | 0,96 | 70 |

### 3.3 Débit

Requêtes « interactives » du corpus (marquées `mix`), tirées au hasard et enchaînées sans pause pendant 10 s.

|  | rusted-store | oxigraph | oxigraph-memoire |
|---|---:|---:|---:|
| 1 client(s) : requêtes par seconde | 4 817 | 2 387 | 4 197 |
| 4 client(s) : requêtes par seconde | 10 419 | 4 442 | 7 228 |

### 3.4 Écritures

|  | rusted-store | oxigraph | oxigraph-memoire |
|---|---:|---:|---:|
| `INSERT DATA` d'un triplet : latence médiane (ms) | 0,65 | 0,16 | 0,13 |
| `INSERT DATA` d'un triplet : 95ᵉ centile (ms) | 1,03 | 0,26 | 0,19 |
| `INSERT DATA` de 10 000 triplets (ms) | 40,0 | 47,1 | 37,7 |
| `DELETE WHERE` de ces triplets (ms) | 4,05 | 35,8 | 19,1 |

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
