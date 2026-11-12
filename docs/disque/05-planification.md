# D5. Stockage sur disque à mémoire bornée — planification

> Chantier « mode disque », document 5/5. Lots, ordonnancement, risques, état d'avancement. La planification
> d'ensemble du projet reste dans [`05-planification.md`](../05-planification.md).

## D5.1 Principes

- **Le mode mémoire ne régresse à aucun moment** : chaque lot se termine avec `cargo test --workspace` au vert.
- **Du bas vers le haut** : formats et structures d'abord, éprouvés isolément ; branchement ensuite.
- **Chaque lot est vérifiable seul** : il apporte ses tests, et ne dépend d'aucun lot ultérieur.
- **Mesurer avant d'affirmer** : les objectifs CD-01 à CD-12 (document D3) sont mesurés à la fin, et rapportés
  tels quels, atteints ou non.

## D5.2 Lots

| Lot | Contenu | Exigences | Vérification |
|---|---|---|---|
| LD0 Conception | Documents D1 à D5 | — | relecture |
| LD1 Socle disque | Contexte disque ; cache de blocs à horloge ; format de tranche : écrivain, recherche de rang, curseur à cache, lecteur séquentiel ; cycle de vie des fichiers | CD-12, CD-D2, CD-R1 | essais unitaires, fichiers altérés |
| LD2 Index à niveaux sur disque | `LsmIndex` à niveaux en mémoire ou sur disque ; fusion en flux ; vidage ; parcours mixtes ; sondes ; décomptes | EF-DSK-OPS-01, CD-K1 | essais de propriété contre un modèle, seuils réduits |
| LD3 Dictionnaire sur disque | Fichier de pages de texte ; page de fin ; vue de texte partagée (`DictStr`, `StrRef`) ; index (hachage, identifiant) ; encodeur de l'écrivain | EF-DSK-MEM-06 | essais unitaires ; essais existants du dictionnaire en mode disque |
| LD4 Persistance | Manifeste ; journal segmenté ; validation ; repères de rejeu par famille ; reprise ; fichiers orphelins | EF-DSK-DUR-01 à 07 | essais de reprise avec interruption injectée à chaque étape |
| LD5 Transactions | Application automatique des lots ; vidage de graphe par tranches ; propagation des erreurs ; point de contrôle ; compactage | EF-DSK-OPS-02 à 06, CD-R2, CD-R3 | essais unitaires et d'intégration |
| LD6 Façade, ligne de commande, serveur | `StoreOptions` ; reconnaissance du mode ; `--storage`, `--storage-memory` ; statistiques | EF-DSK-MODE, EF-DSK-MEM-01 et 02, EF-DSK-OBS-01 et 03 | essais de la façade et de l'exécutable |
| LD7 Équivalence | Essais d'intégration du magasin rejoués en mode disque ; suites du W3C en mode disque ; moteur « rusted-store en mode disque » dans le banc comparatif | EF-DSK-EQ, EF-DSK-OBS-04 | 2 683 tests W3C ; aucun écart au banc |
| LD8 Mesures et publication | Script de mesure de la mémoire sous petit budget ; `rusted bench` en mode disque ; non-régression du mode mémoire ; README, limites, documents | CD-01 à CD-12, EF-DSK-MEM-04 et 05 | valeurs publiées |
| LD9 Filtres de Bloom | Par tranche de l'index primaire et de l'index du dictionnaire | évolution | débit de chargement dans un magasin non vide |
| LD10 Chargement par tri externe | Tranches triées temporaires, fusion à plusieurs voies | EF-DSK-OPS-09 | CD-08 |
| LD11 Compression | Blocs de clés et pages de texte | évolution | CD-09 |
| LD12 Fusions partielles et en arrière-plan | Niveaux partitionnés ; fil de fusion | évolution | pauses d'écriture |
| LD13 Termes-triplets sur disque | Fichier des termes-triplets et index à niveaux. `COPY`, `MOVE` et `ADD` par tranches (EF-DSK-OPS-07), d'abord prévus dans ce lot, ont été réalisés avec la première livraison. | EF-DSK-MEM-07 | mémoire bornée sur données RDF 1.2 |

Les lots LD0 à LD8 forment la **première livraison**. Les lots LD9 à LD13 sont des évolutions, ordonnées par
bénéfice attendu.

## D5.3 Ordonnancement

```
LD0 ─► LD1 ─► LD2 ─┬─► LD3 ─┐
                   │        ├─► LD4 ─► LD5 ─► LD6 ─► LD7 ─► LD8
                   └────────┘
                                   puis LD9, LD10, LD11, LD12, LD13
```

LD3 dépend de LD2 parce que l'index du dictionnaire est un index à niveaux. LD4 dépend des deux : le manifeste
décrit les index et le dictionnaire.

## D5.4 Risques

| Risque | Probabilité | Gravité | Parade |
|---|---|---|---|
| Régression du mode mémoire (résultats ou vitesse) par la généralisation de `LsmIndex` et du dictionnaire | Moyenne | Forte | Les chemins tout-en-mémoire gardent leur code ; tests existants à chaque lot ; `rusted bench` avant et après (CD-11) |
| Erreur dans la fusion en flux ou les parcours mixtes | Moyenne | Forte | Essais de propriété contre un modèle, avec des blocs de quelques clés et des niveaux de quelques entrées |
| Fenêtre d'incohérence après panne | Moyenne | Forte | Ordre d'écriture fixé (CD-D1) ; interruption injectée à chaque étape ; règle des repères de rejeu démontrée dans le document D4 |
| Mémoire résidente au-dessus de la borne (allocateur, blocs retenus) | Forte | Moyenne | Mesure (LD8) ; la borne annoncée inclut une marge ; les écarts sont publiés |
| Recherche texte → identifiant lente quand l'index du dictionnaire dépasse le cache | Forte | Moyenne | Table des derniers textes dans l'écrivain ; filtres de Bloom (LD9) ; mesuré et publié |
| Pauses d'écriture pendant la fusion d'un grand niveau | Certaine | Faible à moyenne | Documentée ; fusions partielles et en arrière-plan (LD12) |
| Test de présence coûteux pour les écritures dans un grand magasin | Forte | Moyenne | Sondes triées ; lots plus gros quand le budget le permet ; LD9 |
| Chantier plus long que prévu | Forte | Moyenne | Lots livrables un à un ; l'état d'avancement dit ce qui est fait et ce qui ne l'est pas |

## D5.5 État d'avancement

Légende : ✅ réalisé et vérifié · 🟡 partiel (préciser) · ⬜ à faire.

| Lot | État | Précision |
|---|---|---|
| LD0 Conception | ✅ | Documents D1 à D5. D3 et D4 ont été réalignés sur la réalisation ; ce qui diffère de la conception initiale est listé au document D4, § D4.13. |
| LD1 Socle disque | ✅ | Contexte, cache de blocs à horloge, tranches triées (écrivain, curseur, lecteur séquentiel), somme de contrôle par bloc, cycle de vie des fichiers. Ajouté après mesure : les blocs du cache tiennent dans une réserve de tampons réemployés (D4, § D4.2). |
| LD2 Index à niveaux sur disque | ✅ | `LsmIndex` à niveaux en mémoire puis sur disque, fusion en flux, parcours mixtes ; confronté à un modèle sous opérations aléatoires, avec des blocs de quelques clés. |
| LD3 Dictionnaire sur disque | ✅ | Textes dans `strings.dat`, index hachage → identifiant à niveaux. Restent en mémoire : types de données et langues (bornés), termes-triplets (LD13). |
| LD4 Persistance | ✅ | Manifeste, journal segmenté, repères de rejeu par famille, reprise, fichiers orphelins ; arrêt injecté à chaque étape d'une validation, journal tronqué. |
| LD5 Transactions | ✅ | Lots appliqués d'office au-delà du seuil, vidage d'un graphe nommé par tranches, erreurs de lecture et d'écriture propagées (disque plein), point de contrôle, compactage. `COPY`, `MOVE` et `ADD` lisent leur source au fil de l'eau et écrivent par lots : prévus en LD13, réalisés ici parce que leur mémoire échappait à la borne annoncée. |
| LD6 Façade, ligne de commande, serveur | ✅ | `StoreOptions::storage` et `storage_memory` ; `--storage`, `--storage-memory` ; reconnaissance et refus du mode ; `rusted optimize`, `rusted help storage` ; statistiques. |
| LD7 Équivalence | ✅ | Les 16 scénarios d'intégration du magasin rejoués en mode disque ; suites du W3C : 2 683 réussis, 0 échec, 147 ignorés, comme en mode mémoire ; banc comparatif : moteur `rusted-store-disque`, aucun écart avec la référence. |
| LD8 Mesures et publication | 🟡 | Mesures faites et publiées (D5.6) : onze objectifs sur douze atteints, dont CD-11 avec une réserve (parcours brut de l'index en mode mémoire, écart vu sur une machine et non sur une autre). **CD-05 n'est atteint que lorsque les données tiennent dans le cache** : à 10 millions de triplets sous 256 Mio, la requête ponctuelle coûte 4,9 fois celle du mode mémoire, contre 3 visées. |
| LD9 à LD13 Évolutions | ⬜ | Non commencées : filtres de Bloom, chargement par tri externe, compression, fusions partielles et en arrière-plan, termes-triplets sur disque. |

`cargo test --workspace` : 334 tests réussis, contre 240 avant le chantier, plus une campagne ignorée par
défaut (deux minutes : transactions aléatoires, réouvertures et pannes d'écriture simulées sur 60 graines),
rejouée sur le code livré.

## D5.6 Mesures

Machine : bac à sable de développement — Intel Xeon à 2,6 GHz, **2 cœurs virtuels**, 3,8 Gio de mémoire, Linux
x86-64 ; Rust 1.95.0, profil `release`. Données synthétiques de `rusted bench` (98 Mio de N-Triples par million
de triplets) et du banc comparatif. Les sorties des outils sont versionnées dans [`mesures/`](mesures/) ; les
valeurs ci-dessous en sont tirées, sans sélection de la meilleure exécution. `B` désigne le budget
(`--storage-memory`).

**Une réserve vaut pour toutes les durées** : les fichiers du magasin tiennent dans la mémoire de la machine,
et le système d'exploitation garde en mémoire ceux qu'il vient d'écrire. Aucune lecture n'a attendu un disque.
Ces mesures donnent le coût du chemin de lecture — cache de blocs, appels système, sommes de contrôle —, non
celui d'un support lent. Les mesures de mémoire, elles, ne dépendent pas du support.

| Id | Cible | Mesuré | Verdict |
|---|---|---|---|
| CD-01 | mémoire résidente au repos ≤ 1,25 × B + 32 Mio, fichiers ≥ 10 × B | B = 16 Mio (fichiers de 226,8 Mio, 14,2 × B ; borne 52 Mio) : 3,7 Mio à l'ouverture, 15,7 Mio après 3 000 requêtes ponctuelles, 25,7 Mio après le corpus du banc. B = 64 Mio (870,8 Mio, 13,6 × B ; borne 112 Mio) : 4,1, 52,4 et 78,2 Mio | **atteint** |
| CD-02 | mémoire résidente au plus haut d'un chargement, même borne | `rusted load` : 18,1 Mio (B = 16 Mio, 2 millions de quads), 68,2 Mio (B = 64 Mio, 8 millions de quads). `rusted bench`, 10 millions de triplets : 63 Mio sous 64 Mio, 225 Mio sous 256 Mio (borne 352 Mio) | **atteint** |
| CD-03 | sous requêtes simultanées ≤ borne + plafond par requête × requêtes simultanées | plafond de 32 Mio. B = 16 Mio : 27,4 Mio au plus haut à 4 clients (borne 180 Mio), 17,5 Mio ensuite ; 31,2 Mio à 16 clients (borne 564 Mio). B = 64 Mio, 4 clients : 85,8 Mio au plus haut (borne 240 Mio), 69,8 Mio ensuite. La borne au repos est tenue aussi après la charge | **atteint** |
| CD-04 | ouverture ≤ 200 ms, indépendante du nombre de quads | 0,16 à 0,41 ms, de 1 à 10 millions de triplets | **atteint** |
| CD-05 | requête ponctuelle (étoile de 4 motifs) ≤ 3 × le mode mémoire | médianes. 1 million de triplets, B = 256 Mio : 13,5 µs contre 10,8 µs (1,25 ×). 10 millions (mode mémoire : 13,0 µs) : 19,8 µs sous 2 Gio (1,5 ×) ; **63,6 µs sous 256 Mio (4,9 ×)** ; **92,3 µs sous 64 Mio (7,1 ×)** | **atteint quand les données tiennent dans le cache ; non atteint sinon** |
| CD-06 | ≤ 2 blocs lus par niveau sur disque et par recherche, cache vide | par recherche : 0,72 bloc (index d'un niveau), 1,34 à 1,39 (deux niveaux), 1,68 (trois niveaux) | **atteint** |
| CD-07 | parcours complet d'un index ≥ 10 millions de clés/s | 160 millions/s à 1 million de triplets ; à 10 millions : 67 millions/s sous 2 Gio, 40 millions/s sous 256 Mio, 27 millions/s sous 64 Mio | **atteint** |
| CD-08 | chargement de 10 millions de triplets sous 256 Mio ≥ 100 000 triplets/s | 343 000 triplets/s (29,2 s). Sous 64 Mio : 121 000 ; sous 2 Gio : 535 000. Mode mémoire : 1 690 000 | **atteint** |
| CD-09 | ≤ 110 octets par triplet du graphe par défaut ; ≤ 2 × ce volume pendant une fusion | 84 octets par triplet ; au plus haut d'un chargement, 1,05 à 1,49 fois le volume final (relevé toutes les 50 ms). Hors de la cible : un quad d'un graphe nommé, tenu par six index de quatre identifiants au lieu de trois index de trois, occupe environ 200 octets (200 mesurés sur 3 millions de quads, 217 sur 333 000) | **atteint** |
| CD-10 | transaction durable d'un triplet ≤ 1 ms | 0,36 à 0,48 ms (mode mémoire : 0,35 à 0,40 ms) | **atteint** |
| CD-11 | mode mémoire : pas de dégradation au-delà de 10 % | Exécutable final contre celui d'avant le chantier, sur deux machines. Première : mesures porteuses d'un objectif à 3 % près ou meilleures, **sauf le parcours brut de l'index (CP-04)**, de 2 à 7 % plus lent sur 100 exécutions alternées (4 % en moyenne), et de 13 % sur une série de 15. Seconde : l'écart de CP-04 ne se retrouve pas (1,01 sur 80 exécutions) ; la requête ponctuelle (CP-03) est plus lente de 3,5 % sur 60 exécutions | **atteint, avec une réserve sur CP-04** |
| CD-12 | mémoire fixe par fichier d'index ≤ 1 Kio + 128 octets par million de clés | 132 à 276 octets par fichier | **atteint** |

Détail des sources : `mesures/memoire-16M.md`, `memoire-16M-16-clients.md`, `memoire-64M.md` (CD-01 à CD-03) ;
`bench-disque-*.md` et `bench-memoire-*.md` (CD-04 à CD-10, CD-12) ; `non-regression-mode-memoire.md` (CD-11).

### CD-05 : ce que coûte un cache plus petit que les données

La cible a été écrite pour un cache « chaud ». La mesure tire ses sujets au hasard dans tout le jeu, et chaque
requête touche plusieurs blocs : l'index du dictionnaire et la page de texte du sujet, les blocs de l'index des
triplets, puis les pages de texte des valeurs rendues. Quand les fichiers (805 Mio) dépassent le cache (192 Mio
sous un budget de 256 Mio, 48 Mio sous 64 Mio), une part de ces blocs n'y est pas : pendant les recherches
élémentaires qui précèdent, 3 accès sur 100 lisent un fichier sous 256 Mio, 17 sur 100 sous 64 Mio, 1 sur 100
sous 2 Gio. Chaque lecture coûte un appel système, une somme de contrôle et une copie ; sur un disque réellement
sollicité, elle coûterait un accès au support. Le rapport au mode mémoire suit donc la part des données que le
cache contient :

| 10 millions de triplets | Cache | Fichiers | Étoile de 4 motifs (médiane) | Rapport au mode mémoire | Jointure de deux motifs sur tout le graphe |
|---|---:|---:|---:|---:|---:|
| mode mémoire | — | — | 13,0 µs | 1 | 2,9 s |
| B = 2 Gio | 1 792 Mio | 805 Mio | 19,8 µs | 1,5 | 4,7 s |
| B = 256 Mio | 192 Mio | 805 Mio | 63,6 µs | 4,9 | 14,0 s |
| B = 64 Mio | 48 Mio | 805 Mio | 92,3 µs | 7,1 | 54,2 s |

La dernière colonne montre l'autre face du même coût : une jointure qui sonde l'index au hasard, des millions de
fois, est celle que le mode disque pénalise le plus. Les parcours ordonnés (filtre, agrégation, tri sur toutes
les personnes) restent, eux, entre 1,3 et 2,4 fois le temps du mode mémoire quel que soit le budget.

Ce qui réduirait l'écart, par ordre d'effet attendu : la compression des blocs (LD11 : trois à cinq fois plus
de données dans le même cache), les filtres de Bloom (LD9 : une recherche ne lit que les niveaux qui
contiennent la clé), et les jointures par fusion ou par hachage du moteur de requêtes, déjà identifiées au
document 4, § 4.11.

### CD-11 : le mode mémoire avant et après le chantier

La première publication donnait chaque mesure du mode mémoire « à 3 % près ». La comparaison a été refaite sur
l'exécutable final, puis sur une seconde machine — une autre instance du bac à sable, où le parcours de l'index
est mesuré presque deux fois plus lent. Elle ne confirme pas « à 3 % près » ; elle donne ceci.

**Le parcours brut de l'index (CP-04).** Il n'est relevé qu'une fois par exécution — un million de clés en 2 à
4 ms — et ses valeurs se dispersent de ± 15 % pour l'exécutable d'avant comme pour celui d'après.

| Série, face à l'exécutable d'avant le chantier | CP-04, après / avant |
|---|---:|
| Première machine, 15 exécutions alternées, exécutable de la première publication | 0,98 |
| Première machine, 15 exécutions alternées, exécutable final | 0,87 (verdict négatif de `compare_bench.py`) |
| Première machine, 100 exécutions alternées, exécutable final : médianes | 0,93 |
| — premiers quartiles ; troisièmes quartiles ; moyennes | 0,96 ; 0,98 ; 0,96 |
| Seconde machine, 15 exécutions alternées, exécutable final | 0,98 (verdict positif) |
| Seconde machine, 80 exécutions alternées, exécutable final : médianes | 1,01 (intervalle à 95 % : 0,97 à 1,04) |

Le code du parcours n'a pas changé entre les deux exécutables de la branche, et le désassemblage montre les
mêmes instructions sur ce chemin avant et après le chantier, aux décalages de champs et à la forme de deux
comparaisons près : il n'y a pas de travail ajouté par clé. **L'écart de la première machine, de 2 à 7 % sur la
série longue, n'est pas expliqué, et il ne se retrouve pas sur la seconde.** Y recompiler les deux versions en
alignant chaque fonction sur 64 octets, pour éprouver l'hypothèse d'un effet de la place du code, n'a rien pu
montrer, faute d'écart à faire disparaître.

**Les requêtes ponctuelles.** Sur la seconde machine, une série de 60 exécutions alternées de toutes les mesures
en distingue deux de l'égalité, du côté « moins bon » : la requête en étoile (CP-03), plus lente de 3,5 %
(intervalle à 95 % : de 1,4 à 5,6 %), et une jointure à partir d'une personne, de 2,6 % (de 0,3 à 5,7 %). Les
dix-neuf autres ne se distinguent pas de leur valeur d'avant ; le comptage de tous les triplets par une requête
(`SELECT (COUNT(*)) { ?s ?p ?o }`) est à 1,00 sur la première machine et à 1,03 sur la seconde (de 0,99 à 1,08).
Ce coût de 3 % environ, inférieur au seuil, n'apparaît pas dans les séries de 15 exécutions ; sa cause n'a pas
été recherchée.

Tableaux complets, répartition des valeurs et intervalles : `mesures/non-regression-mode-memoire.md`.

### Autres valeurs

| Mesure | 10 millions de triplets, B = 256 Mio |
|---|---|
| Recherche dans l'index, cache établi | 5,0 µs (mode mémoire : 0,8 µs) ; 97,2 % des accès servis par le cache |
| `SELECT (COUNT(*)) { ?s ?p ?o }` | 18 millions de triplets/s (mode mémoire : 40 millions) |
| Réouverture après 5 200 transactions (rejeu du journal) | 35 ms (mode mémoire : 1,7 s) |
| Compactage (`rusted optimize`) | 2,2 s |
| Mémoire résidente au plus haut, toutes mesures | 225 Mio (mode mémoire : 813 Mio pour le magasin seul) |
| Part fixe : serveur sur un magasin vide | 3,5 à 3,9 Mio |

### Graphe nommé plus grand que le budget (EF-DSK-OPS-05)

Mesure à la main, par `rusted load --graph`, puis `rusted update`, sous un budget de 16 Mio (borne : 52 Mio) :

| Opération | Mémoire résidente au plus haut | Remarque |
|---|---:|---|
| Chargement de 3 millions de triplets dans un seul graphe nommé | 17,1 Mio | fichiers de 573 Mio, soit 36 fois le budget |
| `CLEAR GRAPH` de ce graphe | 17,8 Mio | 22 s ; restent 22,7 Mio de fichiers : les textes du dictionnaire, jamais repris |
| `DROP GRAPH` de ce graphe | 17,8 Mio | 21 s |
| `COPY` de ce graphe vers un autre graphe nommé | 19,0 Mio | 23 s ; 1 124 Mio de fichiers ensuite |
| `MOVE` de ce graphe vers un autre graphe nommé | 18,9 Mio | 57 s ; l'export du graphe d'arrivée est identique, ligne pour ligne, au document chargé |
| `MOVE` de ce graphe vers le graphe par défaut | 18,1 Mio | 28 s |
| `COPY`, `ADD`, `MOVE` du graphe par défaut (3 millions de triplets, 229 Mio) vers un graphe nommé | 18,2 Mio | 16 s chacun |
| `CLEAR DEFAULT`, `CLEAR ALL`, `DROP ALL` sur 3 millions de triplets | 10 Mio | 0,04 s : les index sont remplacés, non parcourus |

Avant d'être réalisés au fil de l'eau, `COPY`, `ADD` et `MOVE` lisaient d'abord le graphe source en entier :
85 Mio pour ces 3 millions de triplets, hors de toute borne et hors du plafond par requête. Ce qui reste
proportionnel aux données dans une mise à jour est la mémoire de travail d'une clause `WHERE` — 85 Mio pour un
`DELETE WHERE { ?s ?p ?o }` sur 3 millions de triplets —, que borne le plafond par requête (`--memory-limit`) :
sous 32 Mio, cette mise à jour est refusée d'emblée et le magasin reste intact.

Contrepartie de la lecture au fil de l'eau : pendant un transfert, l'instantané lu retient les fichiers que la
transaction avait écrits avant lui, même quand une fusion les remplace. Un transfert seul n'y change rien
(281 Mio au plus haut pour copier un million de triplets, 283 Mio auparavant, 263 Mio à la fin) ; deux copies
enchaînées dans une même requête occupent 647 Mio au plus haut, contre 469 Mio auparavant, pour 447 Mio à la
fin.

Un essai de l'exécutable en fait une vérification permanente (`disk_mode_fits_a_confined_process`) : dans un
processus confiné à 32 Mio d'espace d'adressage, sous un budget de 16 Mio, 600 000 triplets (49 Mio de fichiers)
sont chargés, comptés, copiés dans un graphe nommé, puis ce graphe est supprimé. Le mode mémoire ne peut pas
charger ces données dans cet espace, et l'ancien `COPY` y échouait.

### Ce qu'un chargement lit et écrit

Un chargement passe par les niveaux de l'index : chaque triplet est réécrit à chaque fusion du niveau qui le
porte, et chaque terme est cherché dans le dictionnaire, chaque clé dans l'index. Plus le budget est petit, plus
ces recherches lisent les fichiers. Volumes relevés par `rusted load` pour 3 millions de triplets (248 Mio de
N-Triples) :

| Destination, budget | Durée | Mémoire au plus haut | Fichiers obtenus | Écrit | Lu dans les fichiers |
|---|---:|---:|---:|---:|---:|
| graphe par défaut, 256 Mio | 4,4 s | 112 Mio | 229 Mio | 828 Mio (3,6 ×) | 880 Mio (3,8 ×) |
| graphe par défaut, 64 Mio | 7,1 s | 62 Mio | 229 Mio | 1 276 Mio (5,6 ×) | 2 447 Mio (11 ×) |
| graphe par défaut, 16 Mio | 24,9 s | 17 Mio | 229 Mio | 2 489 Mio (11 ×) | 19 932 Mio (87 ×) |
| un graphe nommé, 16 Mio | 37,1 s | 17 Mio | 573 Mio | 6 490 Mio (11 ×) | 23 959 Mio (42 ×) |

Ces lectures ont été servies par la mémoire du système. **Sur un disque réellement sollicité, un chargement
sous petit budget serait bien plus lent que ces durées ne le montrent** : c'est ce que visent les filtres de
Bloom (LD9) et le chargement par tri externe (LD10). La dernière ligne a été mesurée pendant qu'une autre tâche
occupait le second cœur ; sa durée est indicative.

Le banc comparatif (`scripts/benchmark.sh`) mesure en outre le mode disque par HTTP, à côté du mode mémoire et
d'Oxigraph, sur un million de quads — jeu qui tient dans le cache : [`../banc-comparatif.md`](../banc-comparatif.md).
Dans ce cas favorable, sous 256 Mio de budget : mêmes réponses que la référence (aucun écart) ; latences médianes
de 70 requêtes à 1,19 fois celles du mode mémoire en moyenne géométrique (de 0,82 à 2,8 selon la requête) ;
débit à 4 clients de 10 700 requêtes par seconde contre 11 400 ; chargement en 1,4 s contre 0,97 s ; ouverture
du serveur en 21 ms contre 225 ms ; 77 Mio de mémoire résidente en fin de mesures contre 141 Mio ; 110 Mio sur
disque contre 33 Mio.

## D5.7 État des exigences

Exigences du document D1, § D1.2. ✅ réalisée et vérifiée · 🟡 partielle · ⬜ non réalisée.

| Exigences | État | Précision |
|---|---|---|
| EF-DSK-MODE-01 à 06 | ✅ | Essais de la façade et de l'exécutable : création, reconnaissance, refus d'un mode contraire (le message nomme le mode trouvé et la conversion par `rusted dump` puis `rusted load`), `--storage disk` refusé sans `--location`. |
| EF-DSK-MODE-07 (P3) | ⬜ | Pas de conversion en place. |
| EF-DSK-MEM-01, 02 | ✅ | Budget réglable, non enregistré ; refusé sous 16 Mio. |
| EF-DSK-MEM-03 | ✅ | Mesuré (CD-01 à CD-03), pour des fichiers de 14 fois le budget. |
| EF-DSK-MEM-04, 05 | ✅ | Ce que le budget couvre et ne couvre pas : document D4, § D4.2, et README. Part fixe mesurée : 3,5 à 3,9 Mio. |
| EF-DSK-MEM-06 | ✅ | Textes et index du dictionnaire sur disque, lus à travers le cache. Types de données et langues restent en mémoire, bornés à 2¹⁹ entrées chacun. |
| EF-DSK-MEM-07 (P2) | ⬜ | Les termes-triplets restent en mémoire : 144 octets par terme-triplet distinct, sans borne. |
| EF-DSK-EQ-01 à 04 | ✅ | Suites du W3C, scénarios d'intégration et banc comparatif en mode disque ; l'évaluateur, ses délais et ses plafonds sont les mêmes. |
| EF-DSK-DUR-01 | 🟡 | Réalisée avec la synchronisation, réglage par défaut. `--no-sync` n'a pas le sens du mode mémoire : seul le journal cesse d'être synchronisé, les fichiers de données le restent (D4, § D4.13). |
| EF-DSK-DUR-02 à 07 | ✅ | Arrêt injecté à chaque étape d'une validation ; ouverture en moins d'une milliseconde, rejeu du journal borné ; bloc altéré : erreur qui nomme le fichier et le bloc ; disque plein : la transaction échoue seule ; verrou ; version de format vérifiée. |
| EF-DSK-OPS-01 à 06 | ✅ | Parcours : un bloc retenu par niveau sur disque. Chargement, export, écritures, point de contrôle et compactage mesurés sous le budget (CD-01 à CD-03) ; vidage et suppression d'un graphe nommé de 36 fois le budget, par tranches (D5.6, « Graphe nommé plus grand que le budget »). Le remplacement d'un graphe par le Graph Store Protocol vide par tranches, puis charge le document reçu : celui-ci est borné par `--max-body-size`, et lu en entier s'il est en Turtle, TriG ou RDF/XML. |
| EF-DSK-OPS-07 (P2) | ✅ | `COPY`, `MOVE` et `ADD` parcourent le graphe source pendant qu'ils écrivent la destination par lots : 18 à 19 Mio pour 3 millions de triplets sous un budget de 16 Mio (D5.6, « Graphe nommé plus grand que le budget »). |
| EF-DSK-OPS-08 (P3) | ⬜ | Turtle, TriG et RDF/XML sont lus en entier avant analyse, dans les deux modes. |
| EF-DSK-OPS-09 (P2) | ⬜ | Pas de tri externe : un chargement passe par les niveaux de l'index. |
| EF-DSK-OBS-01, 03, 04 | ✅ | `rusted stats`, `Store::stats` ; messages d'erreur nommant le fichier et la cause ; moteur `rusted-store-disque` du banc. |
| EF-DSK-OBS-02 (P2) | 🟡 | Compteurs dans `Store::stats` (lectures de blocs, succès et échecs du cache, octets lus et écrits) ; `rusted load` en affiche le bilan. Le serveur HTTP ne les expose pas. |

## D5.8 Critères d'acceptation

Critères du document D1, § D1.4.

| Critère | Verdict | Constat |
|---|---|---|
| 1. Équivalence | **satisfait** | Suites du W3C en mode disque : 2 683 réussis, 0 échec, 147 ignorés, le décompte du mode mémoire. Banc comparatif : aucun écart entre le mode disque et Oxigraph sur le corpus, 3 000 requêtes et 600 mises à jour aléatoires. |
| 2. Mémoire bornée | **satisfait** | `bench/disk_memory.py` : toutes les bornes tenues sous 16 et 64 Mio, pour des fichiers de 14 fois le budget, jusqu'à 16 clients. Opérations sur un graphe de 36 fois le budget : 17 à 19 Mio. Un essai permanent charge, interroge, copie et vide 600 000 triplets dans un processus confiné à 32 Mio. |
| 3. Reprise | **satisfait** | Essais de `disk::store` : arrêt à chaque étape d'une validation, journalisée ou non ; campagne aléatoire à graines multiples avec pannes d'écriture. |
| 4. Non-régression | **satisfait, avec une réserve** | 334 tests réussis ; mode mémoire sous le seuil de 10 % face à l'exécutable d'avant le chantier, sauf sur une série courte du parcours brut de l'index (13 % ; de 2 à 7 % sur la série longue de la même machine, aucun écart sur une seconde machine) ; requêtes ponctuelles plus lentes de 3 % environ (CD-11, ci-dessus). |
| 5. Performances | **satisfait, avec un objectif non atteint** | Mesurées et publiées (D5.6). CD-05 n'est pas atteint quand le cache est plus petit que les données. |
| 6. Documentation | **satisfait** | README, limites connues, documents D1 à D5, présent état. |

Ce qui n'a pas été vérifié : un disque réellement sollicité (jeu plus grand que la mémoire de la machine) ; un
jeu de plus de 10 millions de triplets ; une plate-forme autre que Linux x86-64 ; un arrêt réel du système
pendant une écriture — les essais de reprise simulent l'interruption dans le processus.
