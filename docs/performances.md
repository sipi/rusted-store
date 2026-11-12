# Mesures de performance

> Résultats du banc `rusted bench` (lot L11). Les objectifs CP-01 à CP-08 sont ceux du document 3, § 3.3.
> Les §§ 1 à 5 portent sur le mode mémoire, mode de stockage par défaut ; le mode disque est au § 7.

## 1. Conditions

| | |
|---|---|
| Machine | bac à sable de développement : Intel Xeon à 2,6 GHz, **2 cœurs virtuels**, 3,8 Gio de mémoire, Linux x86_64 |
| Compilation | Rust 1.95.0, profil `release` de l'espace de travail (`opt-level = 3`, LTO « thin », 4 unités de génération de code) |
| Commande | `cargo run --release -p rusted-cli -- bench --triples 1000000` (puis `5000000`) |
| Données | synthétiques, engendrées par un générateur pseudo-aléatoire à graine fixe : des personnes (10 triplets chacune : type, nom, âge, courriel, score décimal, ville, employeur, trois connaissances) ; 98 Mio de N-Triples par million de triplets |

Le banc est reproductible : mêmes options, même travail. Les durées, elles, varient d'une exécution à
l'autre et d'une instance du bac à sable à l'autre ; les valeurs ci-dessous sont celles d'une exécution
du code livré, sans sélection de la meilleure. Une exécution antérieure — autre instance, code d'avant le
plafond de mémoire — avait rendu des valeurs moins bonnes de 20 à 40 % (chargement : 1,1 à 1,3 million de
triplets/s ; étoile de 4 motifs : 14 à 16 µs ; réouverture : 2,2 à 3,0 s pour 10 millions de triplets).
L'écart tient à la machine : à machine égale, les deux codes ne diffèrent que de quelques pour cent
(§ 4.3). Les ordres de grandeur et les verdicts du § 3 sont les mêmes dans les deux cas, CP-08 compris.

Le chargement se fait depuis une zone de mémoire (pas de lecture de disque). Les requêtes passent par
l'API publique `Store::query` : analyse du texte, planification, évaluation et collecte des résultats en
mémoire sont comprises ; la sérialisation ne l'est pas.

## 2. Résultats

| Id | Mesure | 1 million de triplets | 5 millions de triplets | Objectif |
|---|---|---|---|---|
| CP-01 | chargement N-Triples en mémoire (analyse, dictionnaire, index) | 1 868 221 triplets/s (98 Mio en 535.3 ms) | 1 454 013 triplets/s (498 Mio en 3.44 s) | ≥ 300 000 triplets/s |
| CP-07 | mémoire des index du graphe par défaut | 72.0 octets par triplet | 72.0 octets par triplet | ≤ 80 octets par triplet |
| — | mémoire résidente du magasin (index et dictionnaire) | 87 octets par triplet (83 Mio) | 85 octets par triplet (407 Mio) |  |
| CP-05 | prise d'un instantané | 37 ns | 37 ns | ≤ 1 µs |
| CP-02 | premier triplet d'un sujet donné (recherche dans l'index) | 421 ns | 934 ns | ≤ 2 µs |
| — | identifiant d'une IRI (recherche dans le dictionnaire) | 247 ns | 468 ns |  |
| CP-04 | parcours de tous les triplets (index) | 326 691 585 triplets/s | 268 622 251 triplets/s | ≥ 20 000 000 triplets/s |
| — | SELECT (COUNT(*)) { ?s ?p ?o } | 33 905 995 triplets/s (29.5 ms) | 34 659 987 triplets/s (144.3 ms) |  |
| CP-03 | requête en étoile de 4 motifs sur un sujet (analyse et évaluation) | moyenne 13.7 µs, médiane 13.1 µs, 99ᵉ centile 34.2 µs | moyenne 15.1 µs, médiane 14.4 µs, 99ᵉ centile 39.5 µs | ≤ 1 ms |
| — | jointure : connaissances d'une personne, nom et ville | moyenne 17.6 µs, médiane 16.7 µs, 99ᵉ centile 42.4 µs | moyenne 20.3 µs, médiane 19.4 µs, 99ᵉ centile 51.9 µs |  |
| — | chemin :knows/:knows/:knows depuis une personne | moyenne 22.6 µs, médiane 21.0 µs, 99ᵉ centile 50.9 µs | moyenne 28.4 µs, médiane 26.8 µs, 99ᵉ centile 60.5 µs |  |
| — | employés d'une organisation : OPTIONAL, FILTER, ORDER BY, LIMIT | moyenne 165.1 µs, médiane 162.4 µs, 99ᵉ centile 218.2 µs | moyenne 225.3 µs, médiane 222.3 µs, 99ᵉ centile 290.1 µs |  |
| — | filtre numérique sur toutes les personnes (COUNT … FILTER(?age > 80)) | 3.4 ms (29 033 779 personnes/s) | 17.2 ms (29 110 097 personnes/s) |  |
| — | agrégation : personnes par ville, dix premières (GROUP BY, ORDER BY) | 5.1 ms (19 478 403 personnes/s) | 24.1 ms (20 738 401 personnes/s) |  |
| — | tri : dix meilleurs scores (ORDER BY DESC … LIMIT 10) | 41.0 ms (2 440 999 personnes/s) | 198.0 ms (2 524 696 personnes/s) |  |
| — | jointure de deux motifs sur tout le graphe (collègues qui se connaissent) | 165.6 ms (604 009 personnes/s) | 1.70 s (293 921 personnes/s) |  |
| CP-06 | transaction d'un triplet, en mémoire | 6.1 µs sur le magasin chargé, 5.6 µs sur un magasin vide | 6.1 µs sur le magasin chargé, 5.6 µs sur un magasin vide | ≤ 100 µs, quelle que soit la taille |
| — | chargement N-Triples dans un magasin durable | 1 723 348 triplets/s (580.3 ms) | 1 354 559 triplets/s (3.69 s) |  |
| — | transaction d'un triplet, durable (journal synchronisé sur disque) | 403.4 µs | 413.8 µs |  |
| — | transaction d'un triplet, journalisée sans synchronisation | 7.8 µs | 8.7 µs |  |
| — | réouverture avec rejeu d'un journal de 5 200 transactions | 161.0 ms | 922.9 ms |  |
| — | écriture d'un point de contrôle | 69.1 ms (31 octets par triplet sur disque) | 380.1 ms (31 octets par triplet sur disque) |  |
| CP-08 | réouverture d'un magasin durable (après point de contrôle) | 156.3 ms (1.55 s pour 10 millions de triplets) | 895.4 ms (1.79 s pour 10 millions de triplets) | de l'ordre de 1 s pour 10 millions |

## 3. Lecture des résultats

| Objectif | Verdict | Commentaire |
|---|---|---|
| CP-01 chargement ≥ 300 000 triplets/s | **atteint** | 1,5 à 1,9 million de triplets/s en mémoire ; presque autant dans un magasin durable (le chargement est journalisé jusqu'à 2²⁰ quads, validé par un point de contrôle au-delà). |
| CP-02 premier résultat d'un motif à préfixe constant ≤ 2 µs | **atteint** | 0,4 µs à 1 million de triplets, 0,9 µs à 5 millions. |
| CP-03 requête ponctuelle ≤ 1 ms | **atteint** | 14 à 15 µs en moyenne pour une étoile de 4 motifs, analyse du texte comprise ; 99ᵉ centile sous 40 µs. |
| CP-04 parcours ≥ 20 millions de triplets/s | **atteint** | 270 à 330 millions de triplets/s au niveau de l'index ; 34 millions/s pour un `COUNT(*)` SPARQL complet. |
| CP-05 instantané ≤ 1 µs | **atteint** | une quarantaine de nanosecondes. |
| CP-06 petite transaction ≤ 100 µs, indépendante de la taille | **atteint** | 6 µs, magasin vide ou chargé de 5 millions de triplets. Durable : ~0,4 ms avec synchronisation du journal sur disque (`fsync`), 8 à 9 µs sans. |
| CP-07 ≤ 80 octets d'index par triplet | **atteint** | 72 octets (trois permutations de 24 octets). Mémoire résidente totale, dictionnaire compris : 85 à 87 octets par triplet sur ce jeu de données. |
| CP-08 réouverture ≈ 1 s pour 10 millions de triplets | **non atteint** | 1,6 à 1,8 s pour 10 millions ; 2,2 à 3,0 s sur l'instance la plus lente. Voir ci-dessous. |

### CP-08 : où passe le temps de réouverture

Mesure instrumentée sur 5 millions de triplets (1,5 million de chaînes), relevée sur l'instance la plus
lente — réouverture en 1,3 à 1,6 s, contre 0,9 s dans le tableau ci-dessus :

| Étape | Durée |
|---|---|
| lecture du fichier et somme de contrôle (157 Mo) | ~0,1 s |
| reconstruction du dictionnaire (tables de hachage) | ~0,4 s |
| lecture des clés, vérification de leur ordre | ~0,1 s |
| reconstruction des deux autres permutations, par tri, sur deux fils | 0,6 à 1,0 s |

Le point de contrôle ne contient qu'une permutation des triplets (31 octets par triplet sur disque) ;
les deux autres sont retriées à l'ouverture. Les écrire toutes les trois supprimerait le tri, au prix
d'un fichier et d'un temps d'écriture multipliés par 2,5 environ ; paralléliser la reconstruction du
dictionnaire demande un format à sections indexées. Ces deux évolutions sont identifiées (document 4,
§ 4.11) et n'ont pas été faites.

### Requêtes

- Les accès ponctuels (étoile, connaissances d'une personne, chemin de longueur 3) restent sous
  40 µs en moyenne à 5 millions de triplets.
- Les requêtes qui parcourent toutes les personnes traitent 20 à 30 millions de personnes par seconde
  pour un filtre numérique ou une agrégation, 2,4 à 2,5 millions par seconde pour un tri (`ORDER BY … LIMIT`
  ne conserve que la tranche demandée ; les clés numériques sont décodées une fois par ligne).
- Le point faible mesuré est la jointure de deux motifs non sélectifs sur tout le graphe (« collègues
  qui se connaissent ») : 0,3 à 0,6 million de personnes par seconde. L'évaluation procède par boucles
  imbriquées sur les index ; une jointure par fusion ou par hachage entre deux parcours ordonnés serait
  plus rapide sur ce cas.

## 4. Robustesse et coût

### 4.1 Pile et ordonnancement

Les protections contre les entrées hostiles (document 3, § 3.7) ont été mesurées :

- une requête ordinaire est analysée et évaluée sur la pile de l'appelant, sans surcoût ; elle y
  consomme au plus 150 Kio (mesuré sur les cas les plus défavorables encore évalués sur place) ;
- une requête très imbriquée (plus de 24 niveaux de parenthèses ou d'accolades) ou très longue (un
  besoin de pile estimé à plus de 256 Kio, soit une centaine de motifs de triplets) est traitée dans un
  fil créé pour elle. Le surcoût mesuré sur cette machine est d'environ 0,2 ms par requête (création
  du fil et de sa pile) : 0,17 ms pour une requête de 100 motifs évaluée sur place, 0,34 ms pour une
  requête de 104 motifs évaluée dans un fil dédié ;
- l'ordonnancement d'un motif de base demande un nombre d'estimations proportionnel à sa taille :
  un `DELETE WHERE` de 20 000 motifs s'exécute en 0,07 s (6,5 s avant correction), une requête de
  20 000 motifs de triplets en 0,1 s.

### 4.2 Lecture des documents en temps linéaire

Plusieurs formes de documents ou de requêtes demandaient un temps quadratique à la lecture. Elles ont été
corrigées, et un test de durée les tient (`crates/rusted-store/tests/limits.rs`). Exécutable optimisé,
avant et après correction :

| Forme | Avant | Après |
|---|---:|---:|
| Document RDF/XML sur une seule ligne, 100 000 éléments | 3,08 s | 0,10 s |
| 80 000 déclarations d'espaces de noms, résolution des attributs | 21,84 s | 0,22 s |
| 80 000 déclarations d'espaces de noms, résolution des éléments enfants | 14,14 s | 0,22 s |
| 80 000 attributs de propriété sur un même élément | 8,14 s | 0,08 s |
| `VALUES` de 90 000 variables | 8,7 s | 0,10 à 0,18 s |

Les autres formes essayées (longues listes, imbrications, répétitions) étaient déjà lues en temps
linéaire, en moins de 0,8 s.

### 4.3 Plafond de mémoire : coût en temps

Le compte de la mémoire s'exécute que le plafond soit fixé ou non. Son coût a été mesuré en comparant
l'exécutable à ce qu'il était avant l'introduction du plafond, par cinq exécutions alternées du banc à
1 million de triplets (médianes). L'écart comprend donc aussi les autres changements faits depuis —
lecture XML, mémoire des index — qui ne touchent pas ces mesures, sauf les transactions.

| Mesure | Sans compte | Avec compte | Avec / sans |
|---|---:|---:|---:|
| Chargement N-Triples en mémoire (1 million de triplets) | 540 ms | 569 ms | 1,05 |
| Prise d'un instantané | 37,0 ns | 37,0 ns | 1,00 |
| Premier triplet d'un sujet donné | 424 ns | 434 ns | 1,02 |
| Identifiant d'une IRI | 232 ns | 247 ns | 1,06 |
| Parcours de tous les triplets (par triplet) | 3,16 ns | 3,14 ns | 0,99 |
| `SELECT (COUNT(*))` sur tout le graphe | 28,9 ms | 28,9 ms | 1,00 |
| Requête en étoile de 4 motifs | 12,7 µs | 13,7 µs | 1,08 |
| Jointure : connaissances d'une personne | 17,1 µs | 17,9 µs | 1,05 |
| Chemin de longueur 3 | 21,1 µs | 22,7 µs | 1,08 |
| `OPTIONAL`, `FILTER`, `ORDER BY`, `LIMIT` | 157 µs | 162 µs | 1,03 |
| Filtre numérique sur toutes les personnes | 3,40 ms | 3,50 ms | 1,03 |
| Agrégation (`GROUP BY`, `ORDER BY`) | 4,70 ms | 4,70 ms | 1,00 |
| Tri (`ORDER BY DESC … LIMIT 10`) | 39,9 ms | 40,5 ms | 1,01 |
| Jointure de deux motifs sur tout le graphe | 172 ms | 179 ms | 1,04 |
| Transaction d'un triplet, en mémoire | 5,90 µs | 6,00 µs | 1,02 |
| Chargement N-Triples dans un magasin durable | 654 ms | 620 ms | 0,95 |
| Transaction d'un triplet, durable | 447 µs | 405 µs | 0,91 |
| Transaction d'un triplet, journalisée sans synchronisation | 7,90 µs | 8,00 µs | 1,01 |
| Réouverture avec rejeu d'un journal | 156 ms | 159 ms | 1,02 |
| Écriture d'un point de contrôle | 66,6 ms | 64,8 ms | 0,97 |
| Réouverture d'un magasin durable | 152 ms | 156 ms | 1,03 |

Les requêtes ponctuelles coûtent 3 à 8 % de plus, soit environ 1 µs par requête : compte du texte et des
unités lexicales à l'analyse, budget de l'évaluation, compte des résultats rendus en mémoire. Les autres
écarts, dans les deux sens, sont de l'ordre de la dispersion entre exécutions sur cette machine.

### 4.4 Plafond de mémoire : étalonnage

Le plafond (document 4, § 4.5.9) repose sur une estimation. Elle a été confrontée à la mémoire réellement
prise, de deux façons.

**Dans le processus**, pour l'évaluation et les mises à jour : un programme d'étalonnage remplace
l'allocateur global par un compteur. Il relève le **tas alloué au plus haut** pendant l'opération — chaque
bloc compté pour ce que l'allocateur du système lui accorde (la demande et 8 octets, arrondis à 16, 32 au
moins ; à la page au-delà de 128 Kio) — et la **mémoire résidente au plus haut** (`VmHWM`, remise à zéro
avant l'opération). Il cherche ensuite, par dichotomie à 0,5 % près, le **plus petit plafond** sous lequel
l'opération aboutit : c'est ce que l'estimation compte. Ce programme n'est pas livré : remplacer
l'allocateur demande du code `unsafe`, que le dépôt s'interdit.

**Par l'exécutable**, pour l'analyse, la planification, `SERVICE` et `LOAD` : mémoire résidente maximale
du processus (`getrusage`), diminuée de celle d'une opération vide, rapportée au plus petit plafond, cherché
à 1 % près.

Les tailles sont choisies aux moments défavorables : 1 000 000 de lignes, 917 505 (7/8 × 2²⁰ + 1 : une table
de hachage vient de doubler, l'ancienne et la nouvelle coexistent) et 524 289 (2¹⁹ + 1 : un vecteur vient de
doubler). Un rapport de 1,00 dit que l'estimation est exacte ; inférieur, qu'elle majore.

#### Évaluation

Sur un magasin de 2,4 millions de triplets ; trois valeurs par case, dans l'ordre des tailles ci-dessus.

| Forme | Plafond minimal (Mio) | Tas / plafond | Résident / plafond |
|---|---|---|---|
| Tri, 1 clé, 2 colonnes | 172,0 ; 164,5 ; 128,5 | 1,00 | 0,98 ; 0,94 ; 0,68 |
| Tri, 2 clés, 1 colonne | 187,0 ; 178,5 ; 136,5 | 1,00 | 0,98 ; 0,94 ; 0,70 |
| `DISTINCT`, 1 colonne | 87,0 ; 79,8 ; 45,6 | 0,91 ; 0,99 ; 0,87 | 0,91 ; 0,98 ; 0,86 |
| `DISTINCT`, 2 colonnes | 87,0 ; 79,8 ; 45,6 | 0,91 ; 0,99 ; 0,87 | 0,91 ; 0,99 ; 0,86 |
| `DISTINCT`, 4 colonnes | 102,5 ; 93,8 ; 53,8 | 0,91 ; 0,99 ; 0,87 | 0,91 ; 0,99 ; 0,86 |
| `GROUP BY` 1 clé, `COUNT` | 290,0 ; 270,0 ; 171,5 | 0,93 ; 1,00 ; 0,89 | 0,91 ; 0,98 ; 0,78 |
| `GROUP BY` 2 clés, 3 agrégats | 474,0 ; 438,0 ; 268,0 | 0,93 ; 1,00 ; 0,93 | 0,93 ; 0,99 ; 0,85 |
| `COUNT(DISTINCT ?s)`, peu de groupes | 30,6 ; 28,1 ; 16,1 | 0,35 ; 0,35 ; 0,37 | 0,40 ; 0,39 ; 0,41 |
| `COUNT(DISTINCT *)` | 87,0 ; 79,8 ; 45,6 | 0,91 ; 0,99 ; 0,87 | 0,90 ; 0,98 ; 0,86 |
| Jointure de sous-requêtes, clés distinctes | 171,0 ; 158,0 ; 97,2 | 0,84 ; 0,91 ; 0,82 | 0,83 ; 0,89 ; 0,77 |
| Jointure de sous-requêtes, 1 000 lignes par clé | 16,1 | 1,00 | 1,00 ; 0,91 ; 0,54 |
| Jointure, 1 à 3 lignes par clé | 236,0 | 0,81 | 0,69 |
| Jointure, 3 clés, jusqu'à 1 million de lignes par clé | 92,0 | 0,83 | 0,59 |
| `OPTIONAL` sur sous-requête | 171,0 ; 158,0 ; 97,2 | 0,84 ; 0,91 ; 0,82 | 0,83 ; 0,89 ; 0,77 |
| `MINUS` sur sous-requête | 163,0 ; 150,0 ; 89,2 | 0,83 ; 0,90 ; 0,80 | 0,82 ; 0,89 ; 0,79 |
| Termes calculés (`CONCAT`), tous distincts | 150,0 ; 137,5 ; 78,5 | 0,89 ; 0,97 ; 0,85 | 0,87 ; 0,95 ; 0,94 |
| Termes-triplets calculés, tous distincts | 137,5 ; 126,5 ; 72,2 | 0,89 ; 0,97 ; 0,85 | **1,00** ; **1,09** ; 0,93 |
| Chemin `p*` depuis tous les nœuds | 84,0 | 0,83 | 0,88 |
| Chemin `p+` entre variables | 42,0 ; 38,6 ; 22,1 | 0,83 ; 0,91 ; 0,79 | 0,90 ; 0,99 ; 0,92 |
| Chemin `p?` entre variables | 84,0 | 0,83 | **1,00** ; **1,00** ; 0,88 |
| `DESCRIBE` de tous les sujets | 42,0 ; 38,6 ; 22,1 | 0,83 ; 0,91 ; 0,79 | 0,90 ; 0,98 ; 0,90 |
| Sous-requête triée avec `LIMIT` | 153,5 ; 153,5 ; 128,5 | 1,00 | 0,87 ; 0,87 ; 0,68 |
| Résultats rendus en mémoire, `SELECT` (`Store::query`) | 177,0 ; 164,5 ; 104,5 | 1,00 | 0,99 ; 0,98 ; 0,99 |
| Résultats rendus en mémoire, `CONSTRUCT` (`Store::query`) | 256,0 ; 242,0 ; 172,5 | 0,93 ; 0,99 ; 0,89 | 0,89 ; 0,94 ; 0,69 |

(Une seule valeur quand les trois sont égales.)

Lecture :

- **Le tas alloué ne dépasse le plafond minimal sur aucune des 24 formes** : de 0,35 à 1,00 fois. Les
  rapports de 1,00 sont ceux des vecteurs, comptés pour leur capacité exacte.
- **La mémoire résidente le dépasse sur deux formes** (en gras) : de 9 % au plus pour les termes-triplets
  calculés, de moins de 1 % pour le chemin `p?`. Ce n'est pas un défaut du compte — le tas y vaut 0,97 et
  0,83 fois le plafond — mais des blocs libérés que l'allocateur du système garde : avec
  `MALLOC_MMAP_THRESHOLD_=131072`, qui lui fait rendre les grands blocs dès leur libération, les mêmes
  formes donnent 0,95 et 0,82.
- Un `CONSTRUCT` écrit au fil de l'eau n'a pas de plafond minimal : la table qui écarte les triplets déjà
  émis est abandonnée quand elle atteint le plafond, et la requête se poursuit sans dédoublonner. Sans
  plafond, cette table a occupé 75 Mio de tas pour un million de triplets.
- L'estimation précédente comptait un coût fixe par élément, juste en moyenne ; aux mêmes tailles, la
  mémoire réelle la dépassait de 3 à 32 % sur quatre formes (index de jointure : 1,32 ; `DISTINCT` et
  `GROUP BY` : 1,03 ; résultats de `CONSTRUCT` rendus en mémoire : 1,16). Elle a été remplacée par les trois
  règles du document 4.

#### Mises à jour

Magasin de la taille du lot écrit (1 000 000, 917 505 et 524 289 triplets), sauf mention : c'est le cas où
le lot est fusionné dans un niveau de l'index de sa propre taille, que l'estimation couvre. « Tas au plus
haut » est mesuré par rapport au tas avant la mise à jour : il comprend ce que le magasin garde.

| Mise à jour | Tas au plus haut (Mio) | Plafond minimal (Mio) | Plus haut / plafond |
|---|---|---|---|
| `INSERT` de triplets | 160,2 ; 147,0 ; 84,0 | 161,5 ; 150,5 ; 96,2 | 0,99 ; 0,98 ; 0,87 |
| `INSERT` de triplets déjà présents | 46,9 ; 45,0 ; 36,0 | 161,5 ; 150,5 ; 96,2 | 0,29 ; 0,30 ; 0,37 |
| `INSERT`, un nœud anonyme par solution | 160,2 ; 147,0 ; 84,0 | 218,0 ; 202,0 ; 126,0 | 0,73 ; 0,73 ; 0,67 |
| `INSERT` de termes calculés | 189,5 ; 175,3 ; 128,0 | 370,0 ; 341,0 ; 205,0 | 0,51 ; 0,51 ; 0,62 |
| `INSERT` de termes-triplets calculés | 258,3 ; 245,1 ; 146,5 | 436,0 ; 404,0 ; 241,0 | 0,59 ; 0,61 ; 0,61 |
| `INSERT` dans un graphe nommé, index vide | 183,1 ; 168,0 ; 96,0 | 400,0 ; 369,0 ; 225,0 | 0,46 ; 0,46 ; 0,43 |
| `INSERT` dans un graphe nommé, index de même taille | 396,8 ; 364,0 ; 208,0 | 400,0 ; 369,0 ; 225,0 | 0,99 ; 0,99 ; 0,92 |
| `DELETE` de tous les triplets | 114,5 ; 105,0 ; 60,0 | 161,5 ; 150,5 ; 96,2 | 0,71 ; 0,70 ; 0,62 |
| `DELETE WHERE` de tous les triplets | 91,6 ; 105,0 ; 60,0 | 161,5 ; 150,5 ; 96,2 | 0,57 ; 0,70 ; 0,62 |
| `DELETE` d'un triplet sur deux | 80,1 ; 73,5 ; 42,0 | 80,8 ; 75,2 ; 48,1 | 0,99 ; 0,98 ; 0,87 |
| `DELETE` de tout un graphe nommé | 152,6 ; 140,0 ; 80,0 | 400,0 ; 369,0 ; 225,0 | 0,38 ; 0,38 ; 0,36 |
| `DELETE` d'un graphe nommé sur deux | 274,7 ; 252,0 ; 144,0 | 400,0 ; 369,0 ; 225,0 | 0,69 ; 0,68 ; 0,64 |
| `DELETE` et `INSERT` (remplacement du prédicat) | 138,5 ; 129,0 ; 84,0 | 323,0 ; 301,0 ; 192,5 | 0,43 ; 0,43 ; 0,44 |
| `LOAD` du même document (rien de neuf) | 88,0 ; 88,0 ; 56,0 | 203,0 ; 188,0 ; 118,0 | 0,43 ; 0,47 ; 0,47 |
| `LOAD` dans un magasin vide | 170,6 ; 170,6 ; 100,6 | 315,0 ; 291,0 ; 176,5 | 0,54 ; 0,59 ; 0,57 |
| `LOAD` dans un graphe nommé, magasin vide | 254,0 ; 237,6 ; 140,6 | 552,0 ; 510,0 ; 305,0 | 0,46 ; 0,47 ; 0,46 |
| `LOAD` dans un graphe nommé, termes connus, index vide | 183,1 ; 168,0 ; 96,0 | 440,0 ; 406,0 ; 246,0 | 0,42 ; 0,41 ; 0,39 |
| `LOAD` dans un graphe nommé, index de même taille | 396,8 ; 364,0 ; 208,0 | 440,0 ; 406,0 ; 246,0 | 0,90 ; 0,90 ; 0,85 |

Lecture :

- **Le tas alloué ne dépasse le plafond minimal sur aucune des 18 formes** : de 0,29 à 0,99 fois. Les
  rapports voisins de 1 sont ceux où l'index réécrit un niveau de la taille du lot : la nouvelle version
  (deux fois les entrées du lot) et le lot lui-même coexistent, ce que l'estimation compte exactement. À
  une puissance de deux exacte (1 048 576 triplets), le rapport mesuré est de 1,00.
- Quand l'index n'a rien à réécrire (index vide, ou lot qui devient un niveau à lui seul), la moitié du
  compte reste inemployée : rapports de 0,4 à 0,6.
- `INSERT DATA` et `DELETE DATA` ne passent pas par ce compte : celui de leur analyse suffit. Mesuré par
  l'exécutable, 300 000 triplets, magasin de même taille : 0,50 (graphe par défaut), 0,66 (graphe nommé),
  0,52 (`DELETE DATA` d'un triplet sur deux).
- Avant cette mesure, un quad en attente ne comptait que pour sa place dans la liste : l'`INSERT` d'un
  million de triplets passait sous 32 Mio de plafond et en allouait 160.

#### Analyse et planification

Par l'exécutable ; requêtes de 20 Ko à 16 Mo conçues pour faire grossir une structure à la fois.

| Famille | Formes | Résident / plafond | Extrêmes |
|---|---:|---|---|
| Analyse : texte, unités lexicales, arbre, IRI développées | 17 | 0,36 à 0,98 | motifs de triplets 0,36 ; littéral de 8 Mo 0,98 |
| Structures de la requête et planification | 21 | 0,21 à 0,94 | `GROUP BY` de nombreuses clés 0,21 ; collections en données 0,94 |
| Unions et `OPTIONAL` larges (20 000 variables × 3 000 branches, 0,24 Mo de texte) | 6 | 0,46 à 0,86 | requêtes 0,81 à 0,84 ; mise à jour sans sous-requête 0,46 |

Une requête de 48 000 variables et 2 100 branches d'union demande 98 Mio de plafond et en occupe 88 ; sous `--memory-limit 32M`, elle est refusée à 23–29 Mio de mémoire résidente ;
sans plafond, dans un espace d'adressage de 64 Mio, le processus meurt. Trois formes (imbrications de
graphes, de groupes et de sous-requêtes sur plus de 1 024 niveaux d'opérations) sont refusées par les
bornes de structure avant toute mesure.

#### `SERVICE`

Par l'exécutable ; 300 000 solutions rendues par un second serveur `rusted` ou par un serveur de test
rendant un document préparé.

| Réponse | Taille | Résident (Mio) | Plafond minimal (Mio) | Résident / plafond |
|---|---:|---:|---:|---:|
| `rusted`, 2 colonnes | — | 97,2 | 202,0 | 0,48 |
| `rusted`, 1 colonne (IRI) | — | 66,6 | 98,0 | 0,68 |
| `rusted`, 1 colonne (littéral) | — | 64,2 | 122,0 | 0,53 |
| `rusted`, termes-triplets | — | 144,3 | 272,0 | 0,53 |
| XML, 2 colonnes | 37,8 Mio | 104,1 | 202,0 | 0,52 |
| XML, termes-triplets | 57,6 Mio | 133,4 | 238,0 | 0,56 |
| JSON, 2 colonnes | 27,3 Mio | 102,5 | 202,0 | 0,51 |
| JSON, termes-triplets | 53,3 Mio | 128,5 | 234,0 | 0,55 |

Avant le décodage borné des réponses, les mêmes mesures donnaient de 2,10 à 2,87 : la réponse était
décodée en entier, hors de tout compte. Une réponse hostile de 1,8 Mo — 3 000 variables, 50 000 solutions
d'une seule liaison chacune — illustre l'enjeu : sans plafond, le processus est tué par le système à
3,7 Gio de mémoire résidente ; sous 512 Mio de plafond, la requête est refusée en 0,2 s, à 387 Mio.

#### `LOAD`

Par l'exécutable, dans un magasin vide ; la mémoire résidente comprend ici ce que le magasin garde.

| Document | Texte (Mio) | Triplets | Résident (Mio) | Plafond minimal (Mio) | Résident / plafond |
|---|---:|---:|---:|---:|---:|
| N-Triples | 14,7 | 300 000 | 42,2 | 105,0 | 0,40 |
| N-Triples, 0,75 × 2¹⁸ + 1 triplets (table du dictionnaire tout juste doublée) | 13,9 | 196 609 | 39,9 | 73,5 | 0,54 |
| N-Triples, 2¹⁸ + 1 triplets (liste des triplets tout juste doublée) | 18,5 | 262 145 | 48,4 | 102,0 | 0,47 |
| N-Triples, nœuds anonymes | 9,8 | 300 000 | 64,0 | 141,0 | 0,45 |
| Turtle | 15,4 | 900 000 | 92,0 | 316,0 | 0,29 |
| Turtle, 300 000 préfixes, aucun triplet | 10,7 | 0 | 95,2 | 264,0 | 0,36 |
| Turtle, préfixe de 100 Ko employé 3 000 fois | 0,1 | 1 500 | 286,2 | 384,0 | 0,75 |
| RDF/XML | 25,8 | 300 000 | 361,9 | 620,0 | 0,58 |
| RDF/XML, 600 000 éléments de 12 octets | 6,9 | 1 | 251,5 | 480,0 | 0,52 |
| RDF/XML, 1 800 000 éléments vides | 8,6 | 1 | 349,5 | 1 032,0 | 0,34 |
| RDF/XML, espace de noms de 20 Ko employé par 10 000 éléments | 0,1 | 1 | 2,8 | 7,9 | 0,35 |

Les rapports sont bas parce que le magasin est vide : l'index n'a aucun niveau à réécrire, et la moitié du
compte d'application reste inemployée (voir les mises à jour ci-dessus, où `LOAD` atteint 0,90). Avant le
compte des termes ajoutés au dictionnaire, le premier document donnait 1,88 : un préfixe ou une IRI de base
très longs décrivent en quelques kilooctets des centaines de mégaoctets de termes (septième ligne).
Le chargement d'un document RDF/XML a occupé de 14 à 41 fois son texte.

### 4.5 Ce que le plafond ne couvre pas

**L'entretien de l'index.** Les index sont faits de niveaux immuables (document 4, § 4.4.3). Une écriture qui
fusionne des niveaux en construit de nouveaux pendant que l'état publié référence encore les anciens. Tas au
plus haut pendant une écriture, sur un magasin de 5 millions de triplets (722 Mio) :

| Écriture | Tas au plus haut | Tas après |
|---|---:|---:|
| 300 transactions d'un triplet (`INSERT DATA`, puis `DELETE DATA`) | moins de 0,1 Mio | — |
| `INSERT` de 100 000 triplets, douze fois de suite | **+444,0 Mio** (une fois, à la fusion dans le dernier niveau) | +82,4 Mio |
| `INSERT` de 1 000 000 de triplets (le lot devient un niveau) | +68,7 Mio | +68,7 Mio |
| `DELETE` de 1 000 000 de triplets (suppressions en attente : un quart des clés, seuil non franchi) | +68,7 Mio | +68,7 Mio |
| `DELETE` de 2 000 000 de triplets (seuil franchi : fusion complète) | +366,2 Mio | −137,3 Mio |

Une écriture peut donc demander en pointe jusqu'à une fois la taille des index en plus, quelle que soit sa
propre taille ; et une suppression massive peut d'abord accroître la mémoire du magasin, jusqu'à ce que
les suppressions en attente dépassent le quart des clés ou que `Store::optimize` soit appelé.

**La gestion de graphes.** `COPY`, `MOVE`, `ADD`, `CLEAR GRAPH` et `DROP GRAPH` ne sont pas soumis au plafond.
Tas au plus haut pour un graphe d'un million de triplets, en mode mémoire (en mode disque, ces opérations
procèdent par tranches : 18 à 19 Mio résidents pour 3 millions de triplets sous un budget de 16 Mio, § 7) :

| Opération | Tas au plus haut | Tas après |
|---|---:|---:|
| `COPY DEFAULT TO <g>` (index des graphes nommés vide) | +183,1 Mio | +183,1 Mio |
| `ADD DEFAULT TO <g>` (index des graphes nommés de même taille) | +396,8 Mio | +183,1 Mio |
| `COPY <g> TO <h>` (`<h>` de même taille, remplacé) | +366,2 Mio | 0 |
| `MOVE <g> TO <h>` | +579,9 Mio | 0 |
| `MOVE DEFAULT TO <h>` | +183,1 Mio | +114,4 Mio |
| `DROP GRAPH <g>` ou `CLEAR GRAPH <g>`, seul graphe nommé | +152,6 Mio | −183,1 Mio |
| `DROP GRAPH <g>`, un graphe nommé sur deux | +305,2 Mio | −183,1 Mio |
| `CLEAR DEFAULT`, `DROP ALL` | 0 | −68,7 Mio ; −251,8 Mio |

**La mémoire des index après suppression.** Ces mesures ont révélé deux défauts du stockage, corrigés :
un niveau gardait la capacité des clés qu'une fusion en retirait, et les suppressions en attente n'étaient
jamais fusionnées d'office. Avant correction, supprimer tous les triplets d'un magasin d'un million de
triplets ne rendait rien (68,7 Mio d'index conservés) ; `DROP GRAPH` d'un graphe d'un million de triplets
non plus (183,1 Mio) ; et `MOVE <g> TO <h>` triplait la mémoire du graphe (+366,2 Mio après l'opération).
Après correction : −68,7 Mio, −183,1 Mio et 0. La mémoire des chaînes du dictionnaire, elle, n'est jamais
rendue.

### 4.6 Ce que le plafond interdit en pratique

Sous `--memory-limit 512M` (la valeur par défaut du serveur), plus grande opération acceptée, cherchée par
dichotomie avec l'exécutable :

| Opération | Plus grande acceptée | Refusée à |
|---|---:|---:|
| `INSERT DATA`, IRI complètes et littéraux chaînes (90 octets par triplet) | 367 000 triplets (31,7 Mio de texte) | 375 000 |
| `INSERT DATA`, noms préfixés et entiers (21 octets par triplet) | 437 500 triplets (8,6 Mio) | 445 000 |
| `LOAD` N-Triples, magasin vide | 1 500 000 triplets (75 Mio) | 1 531 000 |
| `LOAD` Turtle, magasin vide | 1 406 000 triplets (24 Mio) | 1 437 000 |
| `LOAD` RDF/XML, magasin vide | 250 000 triplets (21 Mio) | 281 000 |
| `INSERT … WHERE` dans le graphe par défaut | 3 008 000 triplets | 3 047 000 |
| `INSERT … WHERE` dans un graphe nommé | 1 211 000 quads | 1 250 000 |
| `DELETE … WHERE` dans le graphe par défaut | 3 008 000 triplets | 3 047 000 |

Au-delà : relever le plafond, ou charger par le Graph Store Protocol ou `rusted load`, qui n'y sont pas
soumis.

## 5. Reproduire

```sh
scripts/bootstrap-toolchain.sh              # si la chaîne d'outils Rust est absente
cargo run --release -p rusted-cli -- bench --triples 1000000
cargo run --release -p rusted-cli -- bench --triples 5000000 --location /chemin/vers/un/dossier/vide
```

Le tableau est écrit sur la sortie standard au format Markdown ; la progression, sur la sortie d'erreur.

Les mesures du § 4 qui passent par l'exécutable se rejouent avec l'option `--memory-limit` des commandes
`query` et `update`, en relevant la mémoire résidente maximale du processus (`getrusage`, ou `time -v`) et
en cherchant par dichotomie le plus petit plafond accepté. Le programme d'étalonnage interne au processus
n'est pas livré : il remplace l'allocateur global par un compteur, ce qui demande du code `unsafe`. Les
coûts unitaires qu'il a servi à fixer sont tenus par les tests de `crates/rusted-store/tests/memory.rs`,
qui échouent si l'un d'eux est abaissé, et ceux du stockage par `index_memory_follows_the_content` et
`pending_deletions_are_bounded` (`crates/rusted-storage`).

## 6. Comparaison avec un autre moteur

Les mesures ci-dessus sont prises dans le processus. Le banc comparatif (`scripts/benchmark.sh`,
[`bench/README.md`](../bench/README.md)) mesure, lui, ce que voit un client HTTP, et soumet aux mêmes épreuves
rusted-store dans ses deux modes de stockage et Oxigraph 0.5.13 ; rapport d'une exécution :
[`banc-comparatif.md`](banc-comparatif.md). Sur un million de quads et la machine du § 1 :

| | rusted-store, mode mémoire | rusted-store, mode disque (budget de 256 Mio) | Oxigraph, sur disque | Oxigraph, en mémoire |
|---|---:|---:|---:|---:|
| Chargement | 0,97 s | 1,4 s | 5,0 s | 2,4 s (par HTTP) |
| Mémoire résidente au plus haut du chargement | 190 Mio | 44 Mio | 1 125 Mio | — |
| Taille sur disque | 33 Mio | 110 Mio | 103 Mio | — |
| Ouverture du serveur sur les données chargées | 225 ms | 21 ms | 42 ms | — |
| Mémoire résidente en fin de mesures | 141 Mio | 77 Mio | 94 Mio | 352 Mio |
| Latence médiane de 70 requêtes, rapportée à celle du mode mémoire (moyenne géométrique) | 1 | 1,19 | 7,75 | 3,47 |
| Débit à 4 clients | 11 400 requêtes/s | 10 700 | 5 400 | 8 500 |
| `INSERT DATA` d'un triplet (médiane) | 0,53 ms | 0,54 ms | 0,11 ms | 0,11 ms |

À lire avec six réserves, détaillées dans le rapport.

- **Le mode disque est mesuré ici dans son cas favorable** : le jeu (110 Mio de fichiers) tient dans son cache
  (192 Mio) et dans la mémoire de la machine. Le rapport de 1,19 est le surcoût du chemin de lecture quand rien
  n'est à relire — de 0,82 à 2,8 selon la requête, 1,02 à 1,13 sur les accès ponctuels ; les plus pénalisées
  lisent le texte de nombreux littéraux (expressions rationnelles, tris de libellés, littéraux à direction de
  base). Quand les données dépassent le cache, l'écart se creuse : § 7.
- **Les durées varient d'une exécution à l'autre.** L'exécution précédente, la veille et sans le mode disque,
  donnait 7,6 et 3,7 pour les rapports de latence face à Oxigraph, 1,2 s et 6,3 s pour les chargements ; une
  plus ancienne, sur une autre instance du bac à sable, 8,1 et 3,8, 0,9 s et 4,8 s, et 22 ms pour l'ouverture
  d'Oxigraph. Chargement et ouverture ne sont mesurés qu'une fois par exécution.
- **La moyenne recouvre des rapports très inégaux.** Face à Oxigraph, leur médiane est de 6,4 (sur disque) et
  3,7 (en mémoire). Sur les accès ponctuels ils vont de 1,1 à 2,4 ; quatre requêtes dépassent 100 face à
  Oxigraph sur disque, deux face à Oxigraph en mémoire, et sans elles la moyenne serait de 6,1 et 3,0.
- **Les architectures diffèrent.** En mode mémoire, rusted-store garde tout en mémoire vive et relit son point
  de contrôle à l'ouverture : son ouverture est plus lente et croît avec les données (CP-08, § 3), sa mémoire
  résidente dépasse celle d'Oxigraph sur disque. En mode disque, il s'ouvre sans rien relire et sa mémoire est
  bornée par son budget.
- **Les latences comprennent l'aller-retour HTTP et le client**, soit l'essentiel du temps des requêtes
  ponctuelles : 0,14 à 0,18 ms vues du client, contre une quinzaine de microsecondes dans le processus pour une
  requête en étoile (§ 2).
- **Les écritures ne se comparent qu'à garanties égales.** rusted-store synchronise son journal sur disque à
  chaque transaction, dans les deux modes ; le banc ne vérifie pas ce que garantit Oxigraph quand il acquitte
  une écriture.

## 7. Mode disque

Le mode disque (`--storage disk`) garde les données dans des fichiers lus à la demande et borne la mémoire du
stockage par un budget (`--storage-memory`). Ses objectifs, numérotés à part, sont au document
[`disque/03-contraintes-techniques.md`](disque/03-contraintes-techniques.md), § D3.3 ; ses mesures complètes,
leurs sources et leurs réserves, au document [`disque/05-planification.md`](disque/05-planification.md), § D5.6.
Onze objectifs sur douze sont atteints, dont un avec une réserve (la non-régression du mode mémoire,
ci-dessous). L'essentiel, sur la machine du § 1 et les données du § 1 :

| 10 millions de triplets | Mode mémoire | Mode disque, budget de 2 Gio | Budget de 256 Mio | Budget de 64 Mio |
|---|---:|---:|---:|---:|
| Chargement (triplets/s) | 1 690 000 | 535 000 | 343 000 | 121 000 |
| Mémoire résidente : magasin chargé (mode mémoire), plus haut du chargement (mode disque) | 813 Mio | 422 Mio | 225 Mio | 63 Mio |
| Espace disque | 31 octets par triplet | 84 octets par triplet | 84 | 84 |
| Ouverture | 1,7 s | 0,3 ms | 0,4 ms | 0,3 ms |
| Recherche dans l'index, cache établi | 0,8 µs | 2,5 µs | 5,0 µs | 15,3 µs |
| Requête en étoile de 4 motifs (médiane) | 13,0 µs | 19,8 µs | 63,6 µs | 92,3 µs |
| Parcours d'un index (triplets/s) | 282 millions | 67 millions | 40 millions | 27 millions |
| `SELECT (COUNT(*))` (triplets/s) | 40 millions | 24 millions | 18 millions | 16 millions |
| Filtre numérique sur toutes les personnes | 27,6 ms | 67,0 ms | 63,1 ms | 64,5 ms |
| Jointure de deux motifs sur tout le graphe | 2,9 s | 4,7 s | 14,0 s | 54,2 s |
| Transaction durable d'un triplet | 0,35 ms | 0,40 ms | 0,39 ms | 0,48 ms |

- **Mémoire.** Sous 16 Mio de budget et des fichiers de 227 Mio, le serveur occupe 3,7 Mio à l'ouverture,
  25,7 Mio après le corpus du banc, 31,2 Mio au plus haut sous 16 clients ; la borne annoncée — 1,25 × budget
  + 32 Mio, plus le plafond par requête pour chaque requête simultanée — est tenue dans toutes les phases
  (`bench/disk_memory.py`).
- **Graphe plus grand que le budget.** Sous 16 Mio, un graphe nommé de 3 millions de triplets — 573 Mio de
  fichiers, 36 fois le budget — est chargé, copié (`COPY`), déplacé (`MOVE`), vidé (`CLEAR GRAPH`) ou supprimé
  (`DROP GRAPH`) avec 17 à 19 Mio résidents, en 21 à 57 secondes.
- **Objectif non atteint.** La requête ponctuelle devait coûter au plus 3 fois celle du mode mémoire : 1,5 fois
  quand les données tiennent dans le cache, 4,9 fois sous 256 Mio et 7,1 fois sous 64 Mio, où le cache contient
  le quart puis le seizième des fichiers.
- **Aucune de ces durées n'a attendu un disque** : les fichiers tenaient dans la mémoire de la machine. Elles
  mesurent le chemin de lecture, non un support lent.
- **Le mode mémoire a gardé ses performances à quelques pour cent près**, pour un seuil fixé à 10 %. La
  comparaison à l'exécutable d'avant le mode disque a été faite sur deux machines
  ([`disque/mesures/non-regression-mode-memoire.md`](disque/mesures/non-regression-mode-memoire.md)) :
  - *parcours brut de l'index (CP-04)* : sur la première, de 2 à 7 % plus lent sur cent exécutions alternées
    (4 % en moyenne), et 13 % sur une série de quinze — au-delà du seuil ; sur la seconde, aucun écart (1,01 sur
    quatre-vingts exécutions). Cette mesure, relevée une fois par exécution, se disperse de ± 15 % ; les
    instructions du chemin sont les mêmes dans les deux exécutables. La cause de l'écart de la première machine
    n'est pas établie ;
  - *requêtes ponctuelles* : plus lentes de 3 % environ sur soixante exécutions alternées (requête en étoile :
    de 1,4 à 5,6 %), sur la seconde machine ; cause non recherchée ;
  - *les autres mesures* ne se distinguent pas de leur valeur d'avant.

```sh
cargo run --release -p rusted-cli -- bench --storage disk --storage-memory 256M --triples 10000000 --location /chemin/vide
python3 bench/disk_memory.py --budget 16M          # mémoire résidente contre la borne annoncée
python3 bench/compare_bench.py avant/rusted apres/rusted --runs 15
```
