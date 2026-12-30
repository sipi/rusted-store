# I5. Inférence RDFS — planification

> Chantier « inférence », document 5/8 : lots, ordre, risques, avancement, mesures, feuille de route. Les
> sections I5.4 à I5.8 décrivent l'état réel à la fin de la version simple ; leurs chiffres sont ceux de
> cette version, qui est aujourd'hui le moteur de référence. L'état de la version optimisée est en
> [I6](06-maintenance-incrementale.md) et [I7](07-sauvegarde-des-triplets-deduits.md).

## I5.1 Principes

- **Simple d'abord.** Cette livraison ne cherche pas la vitesse. Chaque choix qui opposait simplicité et
  performance a été tranché pour la simplicité ; la vitesse est l'objet de la livraison suivante, qui aura
  celle-ci pour référence.
- **Vérifier par plusieurs chemins indépendants** ([I3.7](03-contraintes-techniques.md#i37-vérification)) :
  aucun n'est suffisant seul.
- **Ne rien changer quand l'inférence est désactivée**, et le mesurer.
- **Un lot = un commit poussé**, tests verts.

## I5.2 Lots

| Lot | Contenu | État |
|---|---|---|
| LI0 | Documents I1 à I5. | ✅ |
| LI1 | *Crate* `rusted-inference` : termes, règles, `TripleSet`, moteur naïf, tables `rdf`, `rdfs`, `rhodf`, témoins, cohérence. | ✅ |
| LI2 | Types de données ; « S entraîne E » ; table de termes autonome. | ✅ |
| LI3 | Banc W3C : exécution des tests `rdf-mt` et `rdf-semantics`. | ✅ 48 + 29 réussis |
| LI4 | Contrôle par le modèle ; propriétés ; `rhodf` face à `rdfs`. | ✅ |
| LI5 | Jonction SPARQL : vue, termes privés, conditions de réponse, chemins, `DESCRIBE`, mises à jour. | ✅ |
| LI6 | Façade, dépôt des fermetures, budget ; ligne de commande ; serveur. | ✅ |
| LI7 | Banc W3C : exécution des tests `sparql11/entailment` (RDF, RDFS, D). | ✅ 40 réussis, deux modes |
| LI8 | Second calcul par `INSERT … WHERE` ; moteur de requêtes face à la norme ; mutations. | ✅ |
| LI9 | Jeu de type LUBM ; mesures ; non-régression sans inférence. | ✅ |
| LI10 | Documentation du projet, seuils de l'intégration continue, demande de fusion. | ✅ |

Ajouté en cours de route, parce que les mesures l'ont demandé : l'optimiseur de requêtes compte les triplets
déduits (I5.5, « Requêtes »). Retiré en cours de route : la distinction, dans l'évaluateur de chemins, entre
pas « explicites » et pas « déduits » — l'analyseur traduit déjà les séquences en motifs de triplets, ce
qu'une mutation restée sans effet a révélé. Corrigé à la relecture finale : la reconnaissance du vocabulaire
entré au dictionnaire après le calcul d'une fermeture, puis celle du vocabulaire qu'un écrivain y fait
entrer pendant qu'une requête s'exécute (I5.5, « Mutations ») ; et le calcul d'une fermeture, retenté à
chaque motif de la requête quand il échouait (plafond de mémoire, échéance) ou quand le graphe était
incohérent et qu'aucun dépôt ne gardait sa fermeture (régime `d`, mises à jour) — il a lieu désormais une
fois par évaluation (I4.7 ; essais dans `crates/rusted-sparql/tests/entailment.rs`).

Corrigé aussi, **hors du périmètre de l'inférence** : un défaut de l'arrêt du serveur, antérieur à ce
chantier, qu'une campagne de mutations a fait apparaître en restant bloquée. `ServerHandle::stop` levait le
drapeau d'arrêt sans tenir le verrou de la file des connexions ; l'ordre pouvait tomber entre l'instant où
un fil de traitement lisait « pas d'arrêt » et celui où il se mettait en attente : son réveil était perdu,
et l'arrêt attendait ce fil sans fin. Sont concernés l'arrêt programmé d'un serveur embarqué et les essais,
qui démarrent et arrêtent des serveurs par milliers ; `rusted serve` ne s'arrête qu'avec son processus.
Mesuré sur un essai qui arrête le serveur aussitôt la réponse reçue : quatre blocages en 264 000 arrêts
avant la correction, aucun en 500 000 après. L'essai est gardé, raccourci, dans
`crates/rusted-server/tests/server.rs`.

## I5.3 Ordonnancement

LI0 → LI1 → LI2 → LI3 → LI4 → LI5 → LI6 → LI7 → LI8 → LI9 → LI10. LI3 est venu avant la jonction SPARQL :
la lecture des normes a été validée par le W3C avant que le moteur de requêtes ne s'appuie dessus.

## I5.4 Risques

| Risque | Parade | Constat |
|---|---|---|
| Mauvaise lecture d'une norme | Tests du W3C (117) ; exemples des normes repris à la lettre. | Les 117 tests passent ; un scénario écrit de mémoire attendait une ligne de trop, la réalisation donnait le tableau de la norme. |
| Règle ou axiome oublié (incomplétude) | Contrôle par le modèle, écrit d'après les conditions normatives et non d'après les règles. | Aucune violation ; a fait ajouter la contradiction K3 (un type de données rangé parmi des valeurs). |
| Règle fausse (incorrection) | Tests négatifs du W3C ; chaque règle est un schéma de la norme ; second calcul. | — |
| Erreur d'appariement dans le moteur | Second calcul par le moteur SPARQL ; propriétés. | Mêmes fermetures. |
| Erreur dans le raccourci des témoins | Comparaison avec la procédure de la norme, sans témoins, sur triplets aléatoires. | Mêmes réponses ; les mutations ont fait ajouter le cas d'une IRI connue du dictionnaire mais absente du graphe. |
| Complétude non garantie pour les termes-triplets et les types de données | Énoncé comme limite (EF-INF-LIM-01, -02) ; tests W3C correspondants. | Une lacune trouvée et documentée dans « S entraîne E » (I4.6). |
| Régression quand l'inférence est désactivée | Tests et banc avant/après. | Aucune. |
| Mémoire | Plafond, imputé pendant le calcul ; test de dépassement. | — |
| Lenteur de la version simple sur de gros graphes | Assumée et mesurée ; objet de la version optimisée. | 6 µs par triplet explicite sous `rdfs`. |

## I5.5 Mesures

Machine : 2 cœurs virtuels, 3,8 Gio de mémoire, Linux x86-64, Rust 1.95.0, construction `release`.

### Suites du W3C

`w3c/rdf-tests` à la révision `202a74e`, dans les deux modes de stockage.

| | Avant le chantier | Après |
|---|---:|---:|
| Tests réussis | 2683 | **2800** |
| Tests en échec | 0 | 0 |
| Tests ignorés | 147 | **30** |

| Suite | Tests | Réussis | Ignorés |
|---|---:|---:|---:|
| `rdf/rdf11/rdf-mt` — sémantique RDF 1.1 | 48 | 48 | 0 |
| `rdf/rdf12/rdf-semantics` — sémantique RDF 1.2 | 29 | 29 | 0 |
| `sparql/sparql11/entailment` — régimes RDF, RDFS, D | 40 | 40 | 0 |
| `sparql/sparql11/entailment` — régimes OWL (26) et RIF (4) seulement | 30 | — | 30 |

### Contrôles internes

| Contrôle | Étendue | Résultat |
|---|---|---|
| Contrôle par le modèle (CA-INF-03) | 1 800 fermetures de graphes aléatoires (300 graines, trois formes de graphes, `rdf` et `rdfs`) ; plus de 400 fermetures de graphes des tests du W3C, avec et sans types numériques | aucune violation |
| Sensibilité du contrôle par le modèle | chacune des 17 règles de `rdfs` retirée tour à tour | 17 retraits signalés sur 17 |
| Triplets axiomatiques | 11 + 47 triplets recopiés de la norme, un à un ; décompte de la table | tous entraînés par le graphe vide ; ni plus ni moins |
| Second calcul par le moteur SPARQL (CA-INF-04) | 40 graines × 3 régimes | fermetures isomorphes |
| Moteur de requêtes contre fermeture hors magasin | 120 graines × 4 régimes (`rdf`, `rdfs`, `rhodf`, `d`), plus 5 graphes incohérents | mêmes triplets, chacun une fois ; mêmes refus |
| `ASK` contre « S entraîne E » vers le triplet | 9 000 triplets, dont des IRI et des `rdf:_n` absents du graphe | mêmes réponses |
| Témoins contre procédure de la norme, hors magasin | 300 graines × 4 régimes × 40 triplets | mêmes réponses |
| `rhodf` face à `rdfs` (CA-INF-05) | 300 graphes ρdf | mêmes triplets purs ; et 300 graphes quelconques : ρdf inclus, strictement plus faible sur certains |
| Idempotence, monotonie, ordre, renommage, `rdf` ⊆ `rdfs` | 300 graines | tenues |
| Scénarios de bout en bout (CA-INF-08) | 20, dont les exemples de *Entailment Regimes* § 1.2, 3.1 à 3.5, 9, 10 | identiques en mode mémoire et en mode disque |
| Vie du dictionnaire : un écrivain nomme du vocabulaire RDFS pendant une requête | 3 régimes × 6 requêtes × 3 conduites de l'écrivain × 2 instants du calcul, à instant choisi ; un fil écrivain et trois fils lecteurs, 4 régimes, 2 modes, scénario répété 30 fois par mode sans un échec | réponses de la requête laissée seule |
| Mise à jour qui écrit le vocabulaire puis raisonne avec lui | 5 opérations × 4 régimes : en une requête, une à une, refusée à la dernière | même état, mêmes réponses qu'un magasin chargé d'emblée |

### Mutations

`scripts/inference-mutations.sh`. Le tableau qui suit est celui de la version simple ; le catalogue a grandi
depuis ([I6.6](06-maintenance-incrementale.md#i66-vérification),
[I7.6](07-sauvegarde-des-triplets-deduits.md#i76-vérification),
[I8.6](08-chainage-arriere.md#i86-vérification)), et [`mesures/mutations.md`](mesures/mutations.md) en donne
le bilan courant.

| Famille | Mutations | Détectées |
|---|---:|---:|
| Tables : règle retirée | 38 | 38 |
| Tables : triplet d'amorce retiré (axiome, témoin) | 86 | 86 |
| Tables : constante remplacée par sa voisine (`rdfs:domain` ↔ `rdfs:range`, `rdfs:subClassOf` ↔ `rdfs:subPropertyOf`…) | 38 | 38 |
| Tables : tête inversée (sujet ↔ objet) | 28 | 28 |
| Tables : prémisse retirée ; tête tronquée | 8 | 8 |
| Code : moteur, vue, cohérence, « S entraîne E » | 16 | 16 |
| Code : jonction SPARQL, dépôt des fermetures | 14 | 14 |
| **Total** | **228** | **228** |

Les tables mutées sont celles de `rdf`, `rdfs` et `rhodf`, les deux premières avec les types `xsd:integer` et
`xsd:decimal` reconnus pour que les règles d'inclusion existent. 188 mutations sont détectées par les tests
unitaires de `rusted-inference`, 6 par les essais de la jonction SPARQL (`rusted-sparql`), 23 par les
propriétés sur graphes aléatoires, 11 par les scénarios — chaque mutation est attribuée à la première
batterie qui échoue, de la plus rapide à la plus lente. Une batterie qui ne rend pas de verdict en cinq
minutes n'a rien prouvé : la campagne s'interrompt (code 2) plutôt que de compter un blocage pour une
détection. Aucune détection publiée n'est un blocage : la campagne publiée a duré cinq minutes en tout,
le temps d'un seul délai.

Une première campagne avait laissé **sept survivantes** sur 225. Ce qu'elles ont appris :

| Survivante | Ce qui manquait | Suite donnée |
|---|---|---|
| règle d'inclusion sous `rdf` (trois mutations) | aucun test ne rangeait une ressource dans `xsd:int` sous le régime RDF | tests ajoutés |
| garde « prédicat IRI » de la règle 2b de ρdf | sans effet sur les triplets visibles ; seul l'ensemble interne s'en écarte de l'article | test de l'ensemble interne ajouté |
| absence d'une IRI *connue du dictionnaire* | les scénarios n'employaient que des IRI inconnues du magasin | scénario ajouté : IRI servant dans un autre graphe, IRI dont le dernier triplet a été supprimé |
| typage des littéraux de la conclusion | jugé à tort sans effet ; un nœud anonyme de la conclusion peut désigner le littéral lui-même | tests ajoutés ; et, par le même raisonnement, Grdfs14 pour les termes-triplets de la conclusion (I4.6) |
| séquences de chemins évaluées sur les triplets explicites | code mort : l'analyseur traduit les séquences avant l'évaluateur de chemins | code simplifié, mutation retirée |

La 226ᵉ mutation n'est pas née d'une survivante mais d'un **défaut trouvé à la relecture**, que ni les
suites du W3C, ni les contrôles internes, ni les 225 mutations d'alors ne voyaient : une IRI du vocabulaire
RDFS entrée au dictionnaire sans que l'état du magasin change — une mise à jour refusée, ou une transaction
encore ouverte, nomment des termes sans rien publier — n'était plus reconnue par une fermeture déjà
déposée ; jusqu'à l'écriture suivante, un motif qui la nommait (`?c rdfs:subClassOf ?d`) ne trouvait plus
les triplets déduits. Aucun triplet rendu n'était faux, mais il en manquait — et une requête qui nie ou qui
compte (`NOT EXISTS`, `MINUS`, `COUNT`) raisonnait sur ce manque. Corrigé (I4.7, « Termes privés ») ; le
scénario « le vocabulaire n'a pas à être stocké » rejoue le cas, et la mutation qui défait la correction est
détectée. Ce que ce défaut apprend : les contrôles comparent des fermetures et des réponses sur des magasins
dont le dictionnaire ne bouge pas entre le calcul et la requête ; la vie du dictionnaire est un axe d'essai
à part, que ce scénario ouvre.

Suivre cet axe a fait trouver un **second défaut**, de la même famille, que seule la concurrence
déclenchait. Une requête garde jusqu'à sa fin le nom qu'elle a donné à un terme. Si elle nommait une IRI du
vocabulaire que le dictionnaire ignorait, puis qu'un écrivain l'y faisait entrer avant que la requête
n'obtienne la fermeture d'un graphe — calculée par elle ou par une autre —, cette fermeture portait l'IRI
sous son identifiant du magasin, que la requête ne reconnaissait pas. Pour cette requête-là, et pour elle
seule — la suivante répondait juste —, les motifs nommant l'IRI ne trouvaient plus les triplets déduits ;
et, le même terme portant alors deux noms dans la requête, une jointure entre deux graphes pouvait se vider,
un `DISTINCT` ou un `GROUP BY` le compter deux fois. La fenêtre est étroite : il faut qu'une IRI du
vocabulaire RDFS entre pour la première fois au dictionnaire pendant la requête. Le scénario à fils réels
l'a pourtant atteinte à chacune de ses douze exécutions sous la mutation qui défait la correction.

Corrigé (I4.7, « Le dictionnaire bouge pendant qu'on raisonne ») : la liaison traduit le nom de chaque IRI
de la théorie, et une théorie ne nomme chaque IRI qu'une fois. Deux mutations défont ces deux corrections
(227ᵉ et 228ᵉ) ; les essais de `crates/rusted-sparql/tests/entailment.rs`, où l'écrivain intervient à un
instant choisi du calcul, les détectent, et ils ont rejoint les batteries de la campagne. Le cas voisin
d'une mise à jour qui écrit le vocabulaire puis raisonne avec lui dans ses opérations suivantes a été essayé
de même : il était juste.

### Coût de l'inférence, jeu de type LUBM

`python3 bench/inference.py` ; sorties dans [`mesures/lubm.md`](mesures/lubm.md). Le jeu
([`bench/lubm.py`](../../bench/lubm.py)) reproduit la forme des données de LUBM — universités, départements,
enseignants, étudiants, cours, publications — avec un schéma ramené à RDFS ; ses chiffres ne sont pas
comparables aux résultats publiés de LUBM.

**Calcul des triplets déduits**, à la première requête qui suit une écriture :

| Universités | Mode | Triplets explicites | `rdfs` : déduits | durée | mémoire | `rhodf` : déduits | durée | mémoire |
|---:|---|---:|---:|---:|---:|---:|---:|---:|
| 1 | mémoire | 127 092 | 88 889 | 0,69 s | 6,1 Mio | 32 173 | 0,22 s | 2,2 Mio |
| 1 | disque | 127 092 | 88 889 | 0,85 s | 6,1 Mio | 32 173 | 0,34 s | 2,2 Mio |
| 5 | mémoire | 555 124 | 378 369 | 3,38 s | 26,0 Mio | 139 827 | 1,22 s | 9,6 Mio |
| 20 | mémoire | 2 586 273 | 1 755 668 | 15,29 s | 120,6 Mio | 651 411 | 5,25 s | 44,7 Mio |

- Le coût est **linéaire** : 6 µs par triplet explicite sous `rdfs`, 2 µs sous `rhodf` ; quatre tours et trois
  tours de point fixe, quelle que soit la taille (les hiérarchies du schéma sont peu profondes).
- La mémoire est de **72 octets par triplet déduit**, comme annoncé (CI-L1).
- Sous `rdfs`, les deux tiers des triplets déduits sont de la forme `x rdf:type rdfs:Resource` ou portent sur
  des littéraux (triplets généralisés, jamais rendus) : c'est le prix des axiomes, que `rhodf` ne paie pas.
- Ces mesures précèdent les corrections de la relecture finale (I5.2). Rejouées avant et après elles sur
  5 universités, deux fois chacune, sur une machine plus lente que celle des tableaux, elles ne s'en
  distinguent pas. Fermeture `rdfs` : 4,1 s et 4,2 s avant les deux premières corrections, 4,0 s et 4,3 s
  après ; 3,8 s et 4,1 s avant la troisième (les noms du vocabulaire sous écriture concurrente), 4,0 s et
  4,0 s après. Mêmes durées de requêtes, au bruit près.

**Requêtes**, fermeture acquise (20 universités, mode mémoire, médiane de 3 exécutions) :

| Requête | Réponses sans inférence | Réponses `rdfs` et `rhodf` | Durée sans inférence | Durée `rdfs` | Durée `rhodf` |
|---|---:|---:|---:|---:|---:|
| L1 étudiants de cycle supérieur d'un cours | 1 | 1 | 0,47 ms | 0,56 ms | 0,36 ms |
| L2 triangle étudiant, université, département | 1 076 | 1 076 | 57,6 ms | 106,9 ms | 100,5 ms |
| L3 publications d'un auteur | 5 | 5 | 0,58 ms | 0,60 ms | 0,42 ms |
| L4 professeurs d'un département | 0 | 28 | 0,52 ms | 0,65 ms | 0,61 ms |
| L5 personnes membres d'un département | 0 | 442 | 0,45 ms | 0,81 ms | 0,81 ms |
| L6 tous les étudiants | 0 | 207 989 | 0,43 ms | 34,1 ms | 42,1 ms |
| L7 étudiants des cours d'un enseignant | 0 | 42 | 0,55 ms | 0,64 ms | 0,39 ms |
| L8 étudiants d'une université et leur adresse | 0 | 10 129 | 0,57 ms | 15,3 ms | 13,7 ms |
| L9 triangle étudiant, directeur, cours | 0 | 5 457 | 0,59 ms | 166,2 ms | 132,8 ms |
| L10 étudiants d'un cours | 0 | 1 | 0,50 ms | 0,62 ms | 0,47 ms |
| L13 diplômés d'une université | 0 | 1 848 | 0,74 ms | 4,32 ms | 3,19 ms |
| L14 tous les étudiants de premier cycle | 156 990 | 156 990 | 28,1 ms | 25,8 ms | 24,6 ms |

- Sans inférence, huit requêtes sur douze ne trouvent rien : les données n'énoncent que les classes et les
  propriétés les plus précises. `rdfs` et `rhodf` rendent les mêmes réponses à toutes.
- Une fois la fermeture acquise, une requête sous inférence coûte ce que coûte la lecture de ses réponses.
  L2, qui ne demande aucune inférence, est deux fois plus lente sous inférence : chaque motif consulte les
  index du magasin puis la fermeture.
- **L'optimiseur doit compter les triplets déduits.** Avec les seules statistiques des triplets explicites,
  un motif comme `?x a ub:Student`, dont toutes les réponses sont déduites, passait pour vide et était
  évalué en premier : L9 demandait 1,07 s sur une université ; 6,5 ms depuis que les vues donnent leurs
  décomptes à l'optimiseur.

### Sans inférence : avant et après

`python3 bench/compare_bench.py`, 9 exécutions de chaque exécutable sur un million de triplets ; sortie dans
[`mesures/sans-inference.md`](mesures/sans-inference.md).

| Mesure | Avant (`main`) | Après | Après / avant |
|---|---:|---:|---:|
| CP-01 chargement N-Triples en mémoire | 1 918 426 triplets/s | 1 892 593 triplets/s | 0,99 |
| CP-02 premier triplet d'un sujet | 518 ns | 501 ns | 0,97 |
| CP-03 requête en étoile de 4 motifs | 10,7 µs | 11,0 µs | 1,03 |
| CP-04 parcours de tous les triplets | 359,7 M triplets/s | 369,8 M triplets/s | 1,03 |
| CP-06 transaction d'un triplet, en mémoire | 5,7 µs | 5,7 µs | 1,00 |
| CP-07 mémoire des index | 72 octets par triplet | 72 octets par triplet | 1,00 |
| jointure : connaissances d'une personne | 14,8 µs | 15,0 µs | 1,01 |
| chemin `:knows/:knows/:knows` | 17,9 µs | 18,6 µs | 1,04 |
| jointure de deux motifs sur tout le graphe | 204,9 ms | 206,1 ms | 1,01 |

Aucune mesure porteuse d'un objectif ne varie de plus de 3 % ; les écarts des autres sont dans le bruit
(étendues recouvrantes). Les 334 tests et les 2683 tests du W3C d'avant le chantier donnent les mêmes
résultats.

## I5.6 Feuille de route

| Étape | Contenu | Référence de vérification |
|---|---|---|
| **1. Version simple** (cette demande de fusion) | Ce chantier. | W3C, contrôles internes |
| **2. Version optimisée** | Matérialisation incrémentale **ou** chaînage arrière, au choix de l'exploitant ; réécriture, en tout ou partie, des requêtes préparées et des requêtes nommées enregistrées dans le magasin (fonction nouvelle). En quatre étapes ([I6.1](06-maintenance-incrementale.md#i61-objet)) : tenue à jour des triplets déduits en mémoire — **livrée** ([I6](06-maintenance-incrementale.md)) — ; sauvegarde des triplets déduits, relus au redémarrage — **livrée** ([I7](07-sauvegarde-des-triplets-deduits.md)) — ; chaînage arrière — **livré** ([I8](08-chainage-arriere.md)) — ; requêtes nommées et réécriture. | la version simple, triplet pour triplet |
| **3. Règles de l'utilisateur** | Datalog simple et règles SPARQL `CONSTRUCT`, sur le même moteur. | la version simple du moteur |
| **4. OWL 2** | Profils RL, EL, QL. Les 26 tests OWL de `sparql11/entailment` serviront. | suites du W3C |
| **5. SWRL** | Atomes prédéfinis. | — |

Ce que les mesures disent à la version optimisée :

- le recalcul complet après chaque écriture (15 s pour 2,6 millions de triplets) est le premier coût à
  supprimer : maintenance incrémentale, ou pas de fermeture du tout (chaînage arrière, réécriture) — c'est
  fait par la première ([I6.7](06-maintenance-incrementale.md#i67-mesures)) ;
- sous `rdfs`, deux tiers des triplets déduits (`rdf:type rdfs:Resource`, triplets sur les littéraux) n'ont
  pas à être stockés : ils se répondent par calcul ;
- un motif qui ne demande aucune inférence ne devrait pas consulter la fermeture.

Le moteur arrière de la troisième étape ([I8](08-chainage-arriere.md)) répond aux deux derniers points à sa
façon : il ne stocke aucun triplet déduit, et un motif n'y coûte que ce qu'il demande. Le moteur incrémental,
lui, garde et tient à jour tous les siens, comme avant.

## I5.7 État des exigences

| Exigence | État | Vérification |
|---|---|---|
| EF-INF-REG-01 à -05 (régimes `rdfs`, `rdf`, ajouts RDF 1.2, `rhodf`, `d`) | Réalisé | suites du W3C ; exemples des normes ; scénarios |
| EF-INF-REG-06 (correct et complet) | Réalisé, dans les limites EF-INF-LIM-01 et -02 | I5.5, « Contrôles internes » et « Mutations » |
| EF-INF-PORTEE-01 à -03 (graphe par graphe, fusion des `FROM`, graphes vides) | Réalisé | scénario § 9 de la norme |
| EF-INF-REP-01 à -06 (conditions de réponse, multiplicité) | Réalisé | scénarios § 3.1 à 3.5 ; contrôles croisés |
| EF-INF-REP-07 (chemins) | Réalisé | scénario § 10 |
| EF-INF-REP-08 (`DESCRIBE`) | Réalisé | scénario |
| EF-INF-REP-09 (formes canoniques sous `d`) | Réalisé | scénario ; contrôle croisé du régime `d` |
| EF-INF-ACT-01 à -04 (désactivée par défaut ; par magasin, par requête ; données intactes) | Réalisé | scénarios ; tests du serveur et de la ligne de commande ; banc avant/après |
| EF-INF-MAJ-01 à -05 (mises à jour) | Réalisé | scénario des mises à jour ; Graph Store |
| EF-INF-COH-01 à -04 (graphes incohérents) | Réalisé | scénario ; `rusted entail --check` |
| EF-INF-ENT-01, -02 (« S entraîne E ») | Réalisé | 77 tests du W3C ; `rusted entail` |
| EF-INF-EXP-01 (export des triplets déduits) | Réalisé | `rusted dump --entailment` ; scénario |
| EF-INF-LIM-01 à -05 | Limites assumées | énoncées dans le README, « Limites connues » |

## I5.8 Critères d'acceptation

| Id | Critère | Résultat |
|---|---|---|
| CA-INF-01 | Tests W3C de sémantique RDF 1.1 et 1.2 | ✅ 48 sur 48, 29 sur 29 |
| CA-INF-02 | Tests W3C `sparql11/entailment` sous RDF, RDFS ou D, deux modes | ✅ 40 sur 40 dans chaque mode ; 30 ignorés (OWL, RIF), motif à l'appui |
| CA-INF-03 | Contrôle par le modèle | ✅ aucune violation |
| CA-INF-04 | Second calcul | ✅ fermetures isomorphes |
| CA-INF-05 | ρdf face à RDFS | ✅ sous l'hypothèse de I4.4 |
| CA-INF-06 | Mutations | ✅ 228 mutations, toutes détectées |
| CA-INF-07 | Sans inférence : mêmes résultats, pas de ralentissement | ✅ 334 tests et 2683 tests W3C inchangés ; banc : aucune mesure porteuse d'objectif au-delà de 3 % |
| CA-INF-08 | Scénarios identiques dans les deux modes | ✅ 20 scénarios |
| CA-INF-09 | Coût mesuré et publié | ✅ I5.5 |
