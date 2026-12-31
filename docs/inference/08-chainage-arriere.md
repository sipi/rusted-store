# I8. Inférence — chaînage arrière

> Chantier « inférence », document 8/8 : troisième étape de la **version optimisée**. Elle ajoute un moteur
> à côté de ceux des étapes précédentes ([I6](06-maintenance-incrementale.md),
> [I7](07-sauvegarde-des-triplets-deduits.md)), qui ne changent pas.

## I8.1 Objet

Depuis la première étape, les triplets déduits d'un graphe sont calculés une fois, gardés en mémoire, tenus à
jour à chaque écriture et, depuis la deuxième, sauvegardés. C'est le bon compromis quand on interroge
beaucoup et qu'on écrit peu à la fois. Il a un prix, que les mesures des étapes précédentes chiffrent :
72 octets de mémoire par triplet déduit, 24 sur disque ; un calcul complet à la première requête d'un magasin
neuf, ou après un retrait de schéma qui touche beaucoup d'instances ; et tout cela pour des triplets dont une
requête ne lit le plus souvent qu'une poignée.

Cette étape ajoute l'autre réponse, que la feuille de route annonçait « au choix de l'exploitant » : le
**moteur arrière**. Sous ce moteur il n'y a **pas de fermeture**. Quand une requête lit un motif, les
triplets déduits qui y répondent sont **prouvés à la demande**, à partir des triplets explicites et des
règles du régime — les mêmes règles, appliquées dans l'autre sens. Rien n'est gardé d'une requête à l'autre ;
rien n'est donc à calculer d'avance, à tenir à jour ni à sauvegarder.

Sur le jeu de type LUBM, à 2,6 millions de triplets ([I8.7](#i87-mesures)) : une commande `rusted query`
sous `rdfs` répond en 0,6 à 1,4 s, magasin ouvert compris — le moteur incrémental met 6 à 7 s à calculer ses
triplets déduits, ou 0,8 à 1,1 s à les relire s'il les a sauvegardés ; une écriture ne coûte rien à
l'inférence, et la requête sélective qui la suit prend ses 4 à 7 ms qu'on ait écrit trois triplets ou retiré
un domaine du schéma — là où la mise à jour d'une fermeture prend d'une milliseconde à 3,5 s ; un serveur
redémarre sans rien relire. En échange, chaque requête paie ses preuves — de 1,2 à 10,7 fois le temps de la
même requête servie par une fermeture acquise —, et une requête qui demande *tous* les triplets déduits les
fait calculer pour elle seule : cinq secondes et demie, à chaque fois.

Ce qui ne change pas :

- **les réponses** : ce sont celles de la version simple, triplet pour triplet, refus et messages compris —
  c'est le critère d'acceptation, et l'appareil de vérification de cette étape le contrôle
  ([I8.6](#i86-vérification)) ;
- **les autres moteurs** : le moteur incrémental reste le moteur par défaut, le moteur de référence reste
  disponible ; leur code n'est touché que là où la recherche de preuves le partage ([I8.4](#i84-architecture)) ;
- **le statut des triplets déduits** : ils ne font pas partie des données, et ce moteur-ci ne les écrit nulle
  part ;
- l'inférence reste désactivée par défaut.

Avancement de la version optimisée :

| Étape | Contenu | État |
|---|---|---|
| 1 | Tenue à jour des triplets déduits, en mémoire | [I6](06-maintenance-incrementale.md) |
| 2 | Sauvegarde des triplets déduits : plus de calcul au redémarrage | [I7](07-sauvegarde-des-triplets-deduits.md) |
| **3** | **Chaînage arrière : répondre sans fermeture** | ce document |
| 4 | Requêtes nommées, réécriture des requêtes d'après le schéma | à faire |

## I8.2 Exigences

| Id | Exigence |
|---|---|
| EF-INF-ARR-01 | Sous le moteur arrière (`--entailment-engine backward`), aucun triplet déduit d'un graphe n'est gardé d'une requête à l'autre, ni en mémoire ni sur disque. Ceux qui répondent à un motif sont établis à la demande, par recherche de preuves, sous les régimes `rdf`, `rdfs` et `rhodf`. |
| EF-INF-ARR-02 | Les réponses sont celles de la version simple : mêmes triplets, mêmes refus pour incohérence, mêmes messages. |
| EF-INF-ARR-03 | Le moteur est au choix de l'exploitant, par magasin. Le moteur incrémental reste le moteur par défaut ; le moteur de référence reste disponible. |
| EF-INF-ARR-04 | Une écriture ne coûte rien à l'inférence, un redémarrage non plus : rien n'est tenu à jour, aucun fichier n'est écrit ni lu. Ce que le moteur établit d'un graphe pour chaque état interrogé — son **relevé** — l'est sans calculer de triplet déduit et sans parcourir le graphe. |
| EF-INF-ARR-05 | Le coût d'un motif tient à ce qu'il demande, non à la taille du graphe ni à celle de sa fermeture : un fait à vérifier, les propriétés d'un sujet, les membres d'une classe ne font chercher que ce qui y mène. |
| EF-INF-ARR-06 | Quand un motif demande toute la fermeture, elle est calculée pour la requête — par le calcul semi-naïf de la première étape —, sert les motifs suivants de la même requête, et est abandonnée avec elle. |
| EF-INF-ARR-07 | La mémoire de travail d'une requête — tables de preuves, fermeture calculée pour elle — est imputée au plafond `--entailment-memory` ; au-delà, la requête échoue avec le même message que sous les autres moteurs. L'échéance de la requête vaut pour la recherche de preuves. |
| EF-INF-ARR-08 | La cohérence d'un graphe est jugée pour chaque état interrogé, avant toute réponse, sans fermeture. |
| EF-INF-ARR-09 | Tout ce qui lit un graphe sous inférence est servi de même : requêtes, clauses `WHERE` des mises à jour — y compris après les écritures de leur propre transaction —, fusions de graphes, états anciens. |
| EF-INF-ARR-10 | L'exploitant sait ce que le moteur a fait : relevés dressés, motifs prouvés, fermetures calculées pour une requête. |

Limites assumées de cette étape :

| Id | Limite |
|---|---|
| EF-INF-LIM-14 | Le régime `d` n'est pas concerné : il recopie le graphe et ferme sa copie à chaque requête, sous ce moteur comme sous les autres (EF-INF-LIM-05). |
| EF-INF-LIM-15 | **Chaque requête paie ses preuves.** Rien n'est partagé d'une requête à l'autre, pas même ce qui tient au seul schéma : les tables d'une requête disparaissent avec elle. Une requête servie en une milliseconde par une fermeture acquise en prend de une à quelques dizaines ([I8.7](#i87-mesures)). |
| EF-INF-LIM-16 | **Certains motifs demandent toute la fermeture**, qui est alors calculée pour la requête, à chaque fois : le motif sans position liée ; sous `rdf` et `rdfs`, ceux dont la réponse tient à tous les triplets — toutes les ressources, toutes les propriétés, tous les types de tous les sujets, toutes les paires de sous-classes ou de sous-propriétés. Pour un service qui pose souvent ces questions, le moteur incrémental est le bon choix. |
| EF-INF-LIM-17 | **Un sujet après l'autre.** Les questions dont le prédicat est libre — tout ce qu'on sait d'un sujet — et, sous `rdfs`, tous les types d'un sujet, sont prouvées sujet par sujet. Quand le travail ainsi dépensé par une requête approche ce que coûterait la fermeture, celle-ci est calculée : la requête a alors payé les deux. |
| EF-INF-LIM-18 | Le planificateur n'a plus de fermeture où compter les triplets déduits d'un motif : il en reçoit une estimation, qui compte des preuves et non des faits, et ne voit pas ce qui ne se déduit que de faits eux-mêmes déduits. L'ordre des jointures peut différer de celui des autres moteurs, et n'être pas le meilleur. |
| EF-INF-LIM-19 | Le premier relevé d'un processus, sous `rdf` ou `rdfs`, lit tout le dictionnaire du magasin, une fois ; les suivants, ce qui y est entré depuis. |
| EF-INF-LIM-20 | Un graphe dont le contrôle de cohérence demande toute la fermeture — un schéma qui range *toute* ressource, ou tout ce qui a un type, dans un type de données — la fait calculer à chaque état interrogé. |
| EF-INF-LIM-21 | **La mémoire résidente d'un serveur ne baisse pas d'elle-même.** Rien n'est gardé, mais une requête qui prouve beaucoup — ou qui fait calculer la fermeture — occupe de la mémoire pendant qu'elle le fait, et l'allocateur de la glibc retient, fil par fil, ce qu'elle a rendu : sans réglage, un serveur sous le moteur arrière finit aussi gros qu'un serveur qui garde la fermeture. Lancé avec `MALLOC_ARENA_MAX=2`, il revient à quelques mégaoctets de son niveau d'ouverture ([I8.7](#mémoire)). |

Critères d'acceptation :

| Id | Critère |
|---|---|
| CA-INF-24 | **Moteur.** Sur des graphes aléatoires, sous `rdf`, `rdfs` et `rhodf`, pour des buts de toutes formes : la recherche de preuves rend ce que contient la fermeture du moteur naïf — triplet pour triplet, témoins et triplets généralisés compris —, ou dit qu'il faut toute la fermeture. Quelle que soit la façon de généraliser les buts, et les tables servant d'un but au suivant. |
| CA-INF-25 | **Requêtes.** Au fil d'écritures tirées au sort dans plusieurs graphes, les réponses du moteur arrière sont celles du moteur de référence : mêmes lignes, mêmes refus, mêmes messages ; pour des motifs de toutes formes, un graphe, une fusion de graphes, un état ancien. |
| CA-INF-26 | Les 40 tests `sparql11/entailment` du W3C et les scénarios d'inférence des étapes précédentes passent sous le moteur arrière, dans les deux modes de stockage. |
| CA-INF-27 | **Rien n'est gardé.** Après une requête, la mémoire imputée est celle des relevés ; un magasin durable n'écrit aucun fichier de triplets déduits et n'en lit aucun ; aucune fermeture n'est comptée comme calculée, mise à jour, relue ou écrite. |
| CA-INF-28 | **Mutations** : chaque altération délibérée du chaînage arrière fait échouer au moins un test. |
| CA-INF-29 | Sans inférence, rien ne change : mêmes résultats de tests, pas de ralentissement au banc. |
| CA-INF-30 | Ce que le moteur apporte et ce qu'il coûte sont mesurés et publiés, avec les cas où il n'apporte rien. |

## I8.3 État de l'art : répondre à la demande

Les règles RDFS sont des règles Datalog positives ([I6.3](06-maintenance-incrementale.md#i63-état-de-lart--tenir-à-jour-une-matérialisation)) ;
répondre à une question sans tout déduire est, pour Datalog, un problème ancien.

| Technique | Principe | Pourquoi elle est ou non retenue |
|---|---|---|
| **Résolution SLD** (Prolog) | Remplacer le but par les prémisses d'une règle qui le conclut, récursivement. | Écartée : elle ne termine pas sur des règles récursives. `x rdfs:subClassOf z` se prouve par `x rdfs:subClassOf y` — le même but, indéfiniment. |
| **Ensembles magiques** (Bancilhon, Maier, Sagiv et Ullman, « Magic Sets and Other Strange Ways to Implement Logic Programs », PODS 1986) | Récrire le programme pour que le calcul *avant* ne déduise que ce qui sert à la question : des prédicats « magiques » y portent les liaisons de la question. | Écartée, pour sa forme : il faut une réécriture par forme de question, et le calcul avant du programme récrit. Le fond est le même que ci-dessous — ce que les tables font à l'exécution. |
| **Tables** — OLDT (Tamaki et Sato, « OLD Resolution with Tabulation », ICLP 1986), QSQ (Vieille, 1986), SLG (Chen et Warren, « Tabled Evaluation with Delaying for General Logic Programs », JACM 1996) | Résolution SLD, mais chaque but rencontré a une **table** de ses réponses : un but déjà posé n'est pas repris, sa table est lue, et complétée jusqu'à un point fixe. | **Retenue.** Elle termine sur tout programme Datalog, ne déduit que ce que la question atteint, et s'applique aux règles telles qu'elles sont — des données ([I4.2](04-architecture-et-specifications-techniques.md#i42-la-crate-rusted-inference)). |
| **Hybride** : schéma fermé d'avance, instances à la demande (c'est le fond de QueryPIE — Urbani, van Harmelen, Schlobach et Bal, ISWC 2011 — et du raisonneur de 4store — Salvadores et al., ESWC 2011) | Calculer une fois les hiérarchies, domaines et co-domaines ; n'en dériver les faits d'instance qu'à la question. | Écartée comme principe, retrouvée en pratique. Sous RDFS complet le « schéma » ne se sépare pas des données : `ex:p rdfs:subPropertyOf rdfs:subClassOf` fait d'un triplet d'instance un triplet de schéma, `rdf:type rdfs:subPropertyOf ex:q` l'inverse. Les tables n'ont pas à trancher : une question posée au schéma a sa table, établie à sa première occurrence et relue ensuite. |
| **Réécriture de la requête** d'après le schéma (c'est la voie des profils conçus pour elle, OWL 2 QL) | Remplacer un motif par l'union des motifs qui l'impliquent. | C'est l'étape 4. Elle demande un schéma fermé et stable ; ce moteur-ci lui en donnera le moyen. |

Ces références sont données de mémoire : l'environnement de ce chantier n'a pas accès aux bibliothèques en
ligne pour les relire.

Trois choses que cette littérature annonce, et que le chantier a retrouvées :

- **l'ordre des prémisses fait tout.** Une prémisse posée trop tôt, avec trop peu de positions liées, est un
  but large ; le même corps de règle, lu dans un autre ordre, ne pose que des buts étroits
  ([I8.5](#lordre-des-prémisses)) ;
- **fait par fait, ou la relation d'un coup ?** Prouver un fait coûte peu, en prouver dix mille de la même
  forme coûte plus que d'établir la relation entière ; aucun des deux choix n'est bon partout
  ([I8.5](#du-fait-à-la-relation)) ;
- **certaines questions sont la fermeture.** « Toutes les ressources » n'a pas de réponse moins chère que de
  tout déduire. Il vaut mieux le reconnaître, et le faire bien, que de l'établir par des tables
  ([I8.5](#quand-il-faut-toute-la-fermeture)).

## I8.4 Architecture

```text
 requête sous inférence, moteur arrière, état n
    │
    ▼
 Views::build ── relevé de l'état n au dépôt ? ── oui ─▶ sert
    │ non
    ▼
 Closure::survey (rusted-sparql)                       ◀── ni triplet déduit, ni parcours du graphe
   1. rdf:_n et chaînes mal formées du dictionnaire, cherchés dans le graphe
   2. axiomes que le graphe énonce lui-même
   3. verdict de cohérence, par recherche de preuves
    │
    ▼
 GraphView { relevé, Proving }                         ◀── Proving : les tables de l'évaluation
    │
    │  Evaluator::scan(graphe, s, p, o)
    ▼
 1. triplets explicites : les index du magasin, comme sans inférence
 2. triplets déduits : base du régime, amorce du graphe, puis
       Demand::scan(s, p, o) ──▶ Tables::answer (rusted-inference::backward)
                                    │ le motif demande toute la fermeture
                                    ▼
                                 Maintenance::build ── gardée dans Proving jusqu'à la fin de la requête
```

### Ce qui est partagé avec les autres moteurs

La recherche de preuves est le module `backward` de `rusted-inference`. Elle n'a pas ses propres règles ni
son propre appariement : les règles sont celles de la théorie du régime, et les prémisses d'une règle sont
satisfaites par le code qui les satisfait pour la tenue à jour — `Search`, dans `maintain`. Ce code a gagné
deux réglages, sans effet hors du chaînage arrière : quelles couches de faits une prémisse consulte, et dans
quel ordre les prémisses sont évaluées.

Tout le reste de la jonction est commun : la vue d'un graphe, les conditions de réponse (triplets bien
formés, témoins, IRI absentes — [I4.7](04-architecture-et-specifications-techniques.md#i47-jonction-avec-sparql)),
la base du régime, les identifiants privés, le contrôle de cohérence. La vue lit ses triplets déduits dans
des **couches** ; le moteur arrière en ajoute une, qui prouve au lieu de lire.

### Le relevé d'un graphe

Une fermeture ne donne pas que des triplets déduits. Son calcul établit trois choses dont les réponses
dépendent, et que ce moteur doit établir autrement :

| Ce que la fermeture établit | Comment la fermeture l'obtient | Comment le relevé l'obtient |
|---|---|---|
| Les `rdf:_n` que le graphe mentionne — leurs axiomes sont l'amorce propre au graphe | un parcours de tous les triplets | parmi les `rdf:_n` **du dictionnaire**, ceux que les index trouvent dans le graphe |
| Le premier littéral `xsd:string` mal formé (K1) | le même parcours | parmi les chaînes mal formées du dictionnaire, celle dont la première occurrence dans le graphe vient d'abord |
| Les axiomes que le graphe énonce lui-même (à ne pas rendre deux fois) | une recherche par axiome | la même |
| Le verdict de cohérence (K2, K3) | le contrôle, sur les triplets déduits | le même contrôle, sur des preuves ([I8.5](#le-verdict-de-cohérence)) |

**Le dictionnaire au lieu du graphe.** Un graphe de dix millions de triplets ne contient, le plus souvent,
ni `rdf:_n` ni chaîne mal formée, ou une poignée. Le dictionnaire du magasin le sait : il suffit de l'avoir
lu une fois. Il ne fait que croître, et dans l'ordre : chaque base de régime retient où sa lecture s'est
arrêtée et ce qu'elle a relevé, et ne lit ensuite que ce qui est entré depuis. Un candidat est cherché dans
le graphe par trois lectures d'index — sujet, prédicat, objet — et, si le graphe a des termes-triplets, par
un parcours de leurs objets, fait une fois pour tous les candidats.

Le stockage y gagne une méthode de lecture, `Dictionary::scan_strings` : parcourir les chaînes publiées
depuis une marque. En mode mémoire c'est une boucle ; en mode disque, où l'identifiant d'une chaîne est sa
position dans `strings.dat`, c'est un parcours du fichier, page après page, sans passer par le cache de
blocs — un parcours complet n'en chasse rien. C'est la troisième méthode d'accès que l'inférence ajoute à
`rusted-storage` (CD-C1) ; comme les deux autres, elle ne fait que lire.

**Un relevé vaut pour un état.** Il ne dépend que de l'état lu : rien n'est à reprendre d'un état
antérieur, et le journal du dépôt ([I6.4](06-maintenance-incrementale.md#le-journal-du-dépôt)) ne sert pas.
Le dépôt le garde comme il garderait une fermeture, pour que deux requêtes sur le même état n'en dressent
qu'un, et l'abandonne à la validation suivante. L'état de travail d'une transaction a le sien, qui n'est pas
déposé. Un relevé occupe quelques centaines d'octets ; il n'est jamais sauvegardé.

### Prouver pour une évaluation

La vue d'un graphe tient, sous ce moteur, un `Proving` : les tables de l'évaluation en cours. Chaque lecture
d'un motif par l'évaluateur est un but posé à `Tables::answer` ; la réponse — les triplets que les règles
concluent et qui ne sont ni explicites, ni dans la base, ni dans l'amorce — est rendue triée, et la vue lui
applique ses filtres habituels.

Les tables valent pour l'état que lit l'évaluation ; elles servent d'un motif au suivant — une jointure relit
le même motif pour chaque solution du précédent, et les questions posées au schéma reviennent sans cesse —
et disparaissent avec l'évaluation. Leur mémoire est imputée au plafond de l'inférence pendant ce temps.
Au-delà de deux mille tables, celles qui n'ont servi qu'au but pour lequel elles ont été ouvertes sont
abandonnées ; restent celles qui ont resservi et celles qui ont coûté.

Un motif dont le sujet lié est un littéral ou un terme-triplet, ou dont le prédicat lié n'est pas une IRI, ne
peut rendre aucun triplet bien formé : il n'est pas posé.

### Toute la fermeture, pour une requête

Quand la recherche répond qu'il lui faut toute la fermeture ([I8.5](#quand-il-faut-toute-la-fermeture)),
la vue la calcule par `Maintenance::build` — le calcul semi-naïf du moteur incrémental —, la range dans le
`Proving`, et abandonne les tables : tous les motifs suivants de la requête y lisent, comme sous le moteur
incrémental. Elle est imputée au plafond, soumise à l'échéance, et rendue à la fin de la requête. Elle n'est
ni déposée ni sauvegardée : la requête suivante qui en aurait besoin la recalcule (EF-INF-LIM-16).

### Estimations du planificateur

Le planificateur demande, pour chaque motif, combien de triplets déduits y répondent
([I4.7](04-architecture-et-specifications-techniques.md#la-vue-dun-graphe-actif)). Sans fermeture il n'y a
rien à compter, et établir les réponses pour les compter serait payer la requête avant de l'ordonner.

L'estimation suit donc chaque règle qui peut répondre au motif jusqu'à sa **dernière prémisse**, et la
compte au lieu de la parcourir (`Tables::estimate`). Pour `?x rdf:type ex:Personne` : rdfs9 demande les
sous-classes de `ex:Personne` — une question posée au schéma, établie pour de bon, dont la table servira à
l'évaluation — puis, pour chacune, *combien* de triplets `?x rdf:type` elle a, ce que les index du magasin
disent en temps logarithmique ; rdfs2 demande les propriétés dont `ex:Personne` est le domaine, puis combien
de triplets chacune a. Le coût est celui du schéma, non celui des données.

Le nombre obtenu compte des preuves, non des faits : un fait conclu par deux règles y figure deux fois ; un
fait qui ne se déduit que d'un fait lui-même déduit — une personne qui n'est étudiante que par le cours
qu'elle suit — n'y figure pas. C'est un ordre de grandeur, et il suffit à ordonner des jointures
(EF-INF-LIM-18). Si le motif pose au schéma une question qui demande la fermeture, il est tenu pour aussi
large que le graphe ; une estimation ne la fait jamais calculer. Si les questions posées au schéma dépassent
le travail accordé à une estimation — 4 096 triplets visités —, c'est ce nombre qui est annoncé.

Deux essais ont précédé celui-ci. Chercher les réponses sous un petit budget, et annoncer un forfait quand il
ne suffisait pas : à vingt universités, « les personnes » — 220 000 — et « les diplômés d'une université » —
1 848 — recevaient le même forfait, et la jointure commençait par le mauvais ; la requête prenait 1,4 s au
lieu de 23 ms. Faire croître le budget avec le graphe départageait ces deux-là, mais chaque motif large
coûtait alors son budget à la planification : une requête de quatre motifs servie en 5 ms en prenait 37.

### Façade, ligne de commande, serveur

```rust
pub enum EntailmentEngine { Incremental, Reference, Backward }   // défaut : Incremental

Store::entailment_proofs() -> EntailmentProofs { surveyed, proved, escalated }
EntailmentStats { …, proved: bool }                              // vrai : un relevé, non une fermeture
```

| Commande | Effet |
|---|---|
| `rusted … --entailment-engine backward` | moteur arrière, pour `query`, `update`, `serve`, `dump`, `entail --check` |
| `rusted query --entailment-stats` | sous ce moteur : le relevé de chaque graphe interrogé, le nombre de motifs prouvés, le nombre de fermetures calculées pour la requête |

`--entailment-save` est sans effet sous ce moteur. Les fichiers qu'un autre moteur a laissés dans le dossier
du magasin ne sont ni lus ni touchés : ils resserviront si l'on y revient.

## I8.5 L'algorithme, et pourquoi il est juste

### Notations

**F** : les faits acquis — triplets explicites, base du régime, amorce du graphe. **C** : la fermeture, le
plus petit ensemble contenant F et clos par les règles ; c'est ce que calcule la version simple. Un **but**
est un motif de triplet, positions libres comprises. La **réponse** d'un but est l'ensemble des faits de
C \ F qui lui correspondent.

### Buts et tables

Chaque but rencontré a une **table**, qui ne fait que grandir. *Évaluer* une table, c'est prendre chaque
règle dont une tête peut correspondre au but, lier ses variables par le but, et chercher toutes les façons
de satisfaire son corps, où une prémisse lit d'abord F, puis la table de son propre but — qu'elle ouvre s'il
est nouveau. Chaque conclusion qui n'est pas dans F entre dans la table.

Une table retient qui l'a lue : quelle table, et pour laquelle de ses règles. Quand elle gagne une réponse,
ces règles-là sont **à réévaluer**. La recherche examine les tables en profondeur — la dernière ouverte
d'abord — tant qu'il en reste une à réévaluer.

**Rien de trop.** Une réponse n'entre dans une table que conclue par une règle dont les prémisses sont dans
F ou déjà dans des tables : par récurrence sur l'ordre d'entrée, elle est dans C, et sa preuve est fondée —
deux classes déclarées sous-classes l'une de l'autre ne se soutiennent pas mutuellement.

**Rien ne manque.** Quand la recherche s'arrête, chaque règle de chaque table a été évaluée après le dernier
changement de ce qu'elle lit. Soit un fait *f* de C \ F qui correspond au but d'une table ; par récurrence
sur la hauteur de sa preuve. La dernière règle de cette preuve a une tête qui correspond au but ; sa
dernière évaluation a cherché toutes les façons de satisfaire son corps. Chaque prémisse de la preuve est
dans F, ou de hauteur moindre ; dans ce cas elle correspond au but que la prémisse pose — les liaisons sont
celles de la preuve —, et se trouve, par hypothèse de récurrence, dans la table de ce but, que l'évaluation
a lue dans son état final. L'évaluation a donc conclu *f* ; il était dans la table, ou y est entré.

**Cela finit.** Les règles ne créent pas de termes ([I3.6](03-contraintes-techniques.md#i36-robustesse)) :
les buts sont des motifs sur les termes de C, en nombre fini ; chaque table est bornée par C ; chaque
réévaluation suit un ajout.

Une recherche menée à son terme laisse des tables **complètes** : elles serviront telles quelles. Une
recherche interrompue — échéance, mémoire, budget — abandonne les siennes : rien d'incomplet ne reste.

### Les faits d'abord

Trois raccourcis, qui ne changent pas ce qui est établi :

- un but sans position libre qui est dans F n'a pas de table : sa réponse, dans C \ F, est vide ;
- une règle dont le but fixe toute la tête n'a qu'une conclusion possible : elle s'arrête à sa première
  preuve, et n'est pas évaluée si la conclusion est connue. À la première évaluation d'une table, ces
  règles-là sont d'abord essayées parmi les seuls faits de F — sans poser de but ;
- un but sans position libre qui est prouvé a sa table complète : les buts que son évaluation venait de
  poser, qu'elle seule connaît, sont abandonnés.

### L'ordre des prémisses

Lire une prémisse, c'est poser un but ; un but large coûte cher, et peut être la fermeture entière. Devant
plusieurs prémisses à établir, l'appariement choisit :

1. celle qui repose **le but en cours** : sa table est ouverte, elle ne coûte rien ;
2. sinon celle qui a le plus de positions liées ;
3. à égalité, celle dont le **prédicat** est lié — sans prédicat, toutes les règles répondent —, puis
   l'objet, puis le sujet.

Avec la règle rdfs7 (`a rdfs:subPropertyOf b`, `x a y` ⊢ `x b y`) et le but `ex:ada ex:connait ?y`, le
schéma est interrogé d'abord — quelles sont les sous-propriétés de `ex:connait` ? —, puis chacune pose le
but étroit `ex:ada ex:encadre ?y`. L'ordre de la tenue à jour, qui préfère le sujet lié, poserait d'abord
`ex:ada ?a ?y` : tout ce qu'on sait d'`ex:ada`, dont ses types, dont `rdfs:Resource`, dont — par les
surclasses de `rdfs:Resource` — à peu près tout. C'est ce que les premiers essais ont montré : sous cet
ordre, presque tout but demandait la fermeture.

Les règles sont essayées de la plus courte à la plus longue.

### Prémisses bornées aux faits acquis

Quatre règles de `rdfs` commencent par une prémisse `x a y` que tout fait satisfait — GrdfD1, rdfD2-t,
rdfs4b, Grdfs14 : celles « où … apparaît dans `y` ». Posée comme but, cette prémisse est le but sans
position liée : la fermeture entière, pour la moindre question sur un littéral ou une ressource.

**Lemme.** Un littéral ou un terme-triplet qui apparaît dans l'objet d'un fait de C apparaît dans l'objet
d'un fait de F. *Car* les règles ne créent pas de termes : tout terme de C est un terme de F, ou un composant
d'un terme-triplet de F. Or un littéral, un terme-triplet n'entre dans un graphe RDF que par l'objet d'un
triplet — ou dans un terme-triplet qui y est entré ainsi —, et les axiomes n'en contiennent pas.

Deux conséquences, que `Proofs::new` tire de la **forme** de chaque règle, quelle que soit la table — une
règle mutée, une règle d'un régime à venir sont examinées de même :

- si la règle ne retient de `x a y` qu'un terme qui apparaît dans `y` et qu'une autre prémisse oblige à être
  un littéral ou un terme-triplet (GrdfD1, rdfD2-t, Grdfs14), la prémisse est établie **parmi les faits de F
  seulement** : les faits déduits n'ont aucun terme de plus à lui montrer ;
- si le terme retenu est quelconque (rdfs4b : tout ce qui apparaît dans un objet est une ressource), seule
  la recherche parmi les objets *termes-triplets* se borne à F ; l'objet lui-même est cherché partout.

### Du fait à la relation

`ex:ada rdf:type ex:Personne` se prouve en quelques lectures d'index. Dix mille faits de cette forme, que
demande une jointure, coûtent plus que la table de `? rdf:type ex:Personne`, où chacun se lit ensuite par
dichotomie. Mais établir cette table pour un seul fait serait pire encore.

La recherche compte le travail dépensé sur les buts d'une même forme — le même but, sujet libre. Quand il
atteint un seuil, le but général est tenté, avec pour budget le double de ce travail ; s'il n'aboutit pas, ses
tables sont abandonnées et le seuil quadruple. C'est la règle du loueur de skis : on n'achète que lorsqu'on a
déjà dépensé le prix en locations. Le total ne dépasse jamais un petit multiple du moins cher des deux
chemins — quatre fois, à peu près — ; les tentatives manquées coûtent, à elles toutes, moins du tiers du
budget de la suivante.

Une table complète d'un but plus général — le même, sujet libre — répond aussi aux buts qu'une prémisse
pose : elle est lue par dichotomie.

### Quand il faut toute la fermeture

La recherche le constate au moment où une prémisse poserait le but sans position liée — ou demanderait tous
les faits déduits dont l'objet est un terme-triplet, quand le graphe en a. Elle s'arrête alors, abandonne ses
tables, et le dit à l'appelant. C'est le cas, sous `rdfs`, de `?x rdf:type rdfs:Resource` (rdfs4a : le sujet
de tout fait), de `?x rdf:type rdf:Property` (rdfD2 : le prédicat de tout fait), et de ce qui y mène :
`?x rdf:type ?c`, `?x rdfs:subPropertyOf ?y` (toute propriété est sous-propriété d'elle-même),
`?x rdfs:subClassOf ?y` (toute classe est sous-classe d'elle-même, et tout objet d'un `rdf:type` est une
classe).

S'y ajoutent les buts **qu'aucune table plus générale ne servira jamais**, sinon la fermeture : ceux dont le
prédicat est libre, et ceux dont la relation entière la demande — `ex:ada rdf:type ?c`, puisque
`?x rdf:type ?c` la demande. La règle du loueur de skis vaut pour eux aussi : quand le travail qu'une
évaluation y a dépensé atteint un seuil proportionnel au graphe — seize triplets visités par triplet
explicite, un peu moins que ce que la fermeture coûte sur le jeu mesuré ; 65 536 au moins, pour qu'un petit
graphe ne la demande pas à la première question —, la fermeture est demandée.

### Le verdict de cohérence

Le contrôle ([I4.3](04-architecture-et-specifications-techniques.md#cohérence)) lit deux choses dans une
fermeture : si tel triplet `d rdf:type d'` s'y trouve, pour les types reconnus (K3) — des buts sans position
libre ; et, pour chaque type reconnu `d`, les termes rangés dans `d` (K2). Sous le moteur arrière c'est le
même code, `consistency::check`, qui lit ; seule la source change.

**La même contradiction.** Le contrôle désigne la première contradiction qu'il rencontre, et le message la
nomme. Il parcourt les sources dans le même ordre ; la source des preuves rend les termes rangés dans `d`
triés par identifiant, comme les rend une fermeture. Le refus est donc le même, mot pour mot.

**Sans énumérer les littéraux.** La question « quels termes sont rangés dans `xsd:string` ? » a pour
réponse, d'abord, toutes les chaînes du graphe : la règle GrdfD1 les y range une à une. Le contrôle n'en
fait rien — une chaîne rangée parmi les chaînes n'est pas une contradiction —, mais les établir, à chaque
état, serait parcourir tous les littéraux. La source des preuves répond donc par `Tables::answer_bare` : la
table du but est évaluée **sans les règles qui lisent le type d'un littéral sur le littéral**, et une
prémisse qui repose ce même but lit cette table-là, non la table ordinaire, *quand la règle garde le sujet*.

*Ce qui est promis* : la table contient tout fait du but qu'aucune de ces règles ne conclut. *Preuve* : soit
un tel fait, et la dernière règle de sa preuve — ce n'en est pas une. Ses prémisses lisent des tables
ordinaires, complètes, sauf celle qui repose le but en gardant le sujet. Mais le but n'a que son sujet de
libre : un fait du but est fixé par son sujet, et cette prémisse est la conclusion elle-même, de hauteur
moindre — déjà dans la table, par récurrence. Les faits que la table peut omettre sont ceux que la valeur du
littéral range dans le type : ceux-là mêmes que le contrôle ignore.

Les règles sans effet sur ce raisonnement — rdfs9 par la réflexivité de `rdfs:subClassOf`, rdfs7 par celle de
`rdfs:subPropertyOf` — sont justement celles qui reposent le but : sans ce renvoi, elles rétabliraient une à
une toutes les chaînes.

**Quand le contrôle demande la fermeture.** `rdfs:Resource rdfs:subClassOf xsd:string` range toute ressource
parmi les chaînes : la question est alors « toutes les ressources ». La fermeture est calculée, le contrôle
la lit, elle est abandonnée (EF-INF-LIM-20).

### Le relevé vaut l'inspection

La fermeture établit les `rdf:_n` du graphe et son premier littéral mal formé par un parcours ; le relevé,
par le dictionnaire.

*Les `rdf:_n`.* Un terme du graphe est au dictionnaire, publié avant l'état qui l'emploie. Le relevé cherche
dans le graphe chaque `rdf:_n` du dictionnaire : il trouve exactement ceux du graphe, et les range dans le
même ordre.

*Le premier littéral mal formé.* Le parcours visite les graphes fusionnés l'un après l'autre, et dans chacun
les triplets dans l'ordre sujet, prédicat, objet ; il retient le premier littéral mal formé qu'il voit. Un
triplet n'en contient qu'un au plus : un littéral n'y entre que par l'objet, et un terme-triplet n'en porte
qu'un, au bout de sa chaîne d'objets. Le relevé calcule, pour chaque chaîne mal formée du dictionnaire, la
place de sa première occurrence — par l'index des objets, qui les rend dans l'ordre du sujet puis du
prédicat ; par les objets termes-triplets si elle y figure — et retient celle dont la place vient d'abord :
c'est le même littéral, donc le même message.

### Terminaison et coût

Une recherche termine ([Buts et tables](#buts-et-tables)). Son coût est borné par celui du calcul naïf de
C, que l'évaluation de la table du but sans position liée reproduirait — et que la recherche refuse de
reproduire. Pour un but sélectif, il est celui des questions posées au schéma — une table par classe,
propriété ou couple rencontré, établie une fois par évaluation — plus, par fait d'instance, quelques lectures
d'index.

Une table est réévaluée règle par règle, mais chaque règle l'est en entier : la recherche ne suit pas les
réponses nouvelles une à une, comme le ferait une évaluation semi-naïve ([I8.9](#i89-ce-qui-reste)).

## I8.6 Vérification

La version simple reste l'oracle ([CI-V9](03-contraintes-techniques.md#i37-vérification)) : tout ce que le
moteur arrière répond lui est comparé.

| Niveau | Essai | Ce qui est comparé |
|---|---|---|
| Recherche de preuves | `proved_answers_are_the_closure` (`rusted-inference/tests/properties.rs`) | Pour des graphes aléatoires des trois formes, sous les trois régimes, 40 buts de formes tirées au sort par graphe — dont un tiers choisis pour avoir des réponses —, posés l'un après l'autre aux mêmes tables : la réponse est celle que contient la fermeture du moteur naïf, **triplet pour triplet**, ou la recherche demande la fermeture. Sous les trois façons de généraliser — jamais, toujours, au seuil. L'essai affirme aussi qu'un but dont le sujet est lié la demande rarement. |
| Recherche de preuves | les dix essais de `backward::tests` | Buts sélectifs prouvés sans fermeture ; buts qui la demandent ; chaînes et cycles de sous-classes ; recherche interrompue qui ne laisse rien ; du fait à la relation, sous les trois réglages ; buts qui finissent par demander la fermeture ; types des littéraux lus ou laissés ; estimations, dont le coût ne dépend pas de la taille des données ; prémisses bornées aux faits, reconnues à la forme des règles ; **une table de règles étrangère à RDFS**, prouvée comme elle est saturée. |
| Requêtes | `proved_answers_are_recomputed_answers` (`rusted-sparql/tests/entailment.rs`) | Au fil de transactions tirées au sort dans trois graphes — validées, abandonnées, vidages —, 27 requêtes aux motifs de toutes formes, un graphe, une fusion, `GRAPH ?g`, un état ancien : **mêmes lignes, mêmes refus, mêmes messages** que la référence. Les graphes sont rendus incohérents de cinq façons à la fois — trois littéraux mal formés, dont un dans un terme-triplet ; une chaîne rangée parmi les chaînes étiquetées ; un type reconnu sous-classe d'un autre — : c'est la même contradiction qui doit être désignée. Une graine sur deux, le vocabulaire entre au dictionnaire au fil des écritures. Après chaque requête, la mémoire imputée est celle des relevés. |
| Magasin | les 44 scénarios d'inférence des étapes précédentes, rejoués sous `RUSTED_ENTAILMENT_ENGINE=backward`, dans les deux modes de stockage | Les réponses attendues par chaque scénario — exemples des normes, mises à jour, graphes incohérents, concurrence, magasins rouverts, fichiers abîmés. |
| Magasin | `the_backward_engine_keeps_no_entailed_triple`, `the_backward_engine_writes_and_reads_no_file` | Mêmes réponses que la référence au fil d'écritures de données et de schéma ; un relevé par régime et par état, sans triplet déduit ; la fermeture calculée pour la requête qui la demande, et rendue ; aucun fichier écrit, aucun lu — pas même ceux qu'un autre moteur a laissés —, à travers points de contrôle, compactages, arrêts et arrêts brutaux. |
| W3C | `w3c_test_suites`, `w3c_sparql_suites_on_disk` | Les 40 tests `sparql11/entailment`, joués sous chacun des trois moteurs, dans les deux modes. |
| Ligne de commande | `entailment`, `entailment_save` | Les trois moteurs rendent le même texte ; `--entailment-stats` dit ce que le moteur arrière a fait ; il ne lit ni ne touche les fichiers d'un autre. |
| Stockage | `published_strings_are_scanned_in_order_from_a_mark` | Le parcours du fichier des chaînes : tout ce qui est publié, dans l'ordre, blocs longs compris ; depuis une marque, ce qui est entré depuis. |

**Scénarios retouchés.** Trois scénarios des étapes précédentes, et le décompte que partagent ceux de la
sauvegarde, affirmaient de tout moteur ce qui ne vaut que pour ceux qui gardent une fermeture. Ils disent
désormais ce qui vaut pour chacun :

- `the_memory_of_entailed_triples_is_capped` et `the_deadline_covers_the_computation` affirmaient qu'après une
  requête la mémoire imputée *a grandi* ; sous le moteur arrière, ils affirment qu'elle ne l'a pas fait ;
- `concurrent_computations_of_the_same_closure_leave_one` et les scénarios de sauvegarde comptaient les
  fermetures calculées ; sous le moteur arrière, ce sont les relevés qui sont comptés à cette place, et il
  n'est plus exigé que deux requêtes se soient croisées pendant qu'elles en dressaient un — cela prend
  quelques dizaines de microsecondes.

Ce que ces scénarios vérifient sous les deux autres moteurs n'a pas changé. Un essai de la ligne de commande
attendait le message « incremental ou reference » : il attend la liste des trois moteurs.

**Mutations.** Quatorze altérations délibérées du chaînage arrière rejoignent le catalogue
([I5.5](05-planification.md#mutations)). La campagne attribue chaque mutation à la première batterie qui
échoue ; le tableau donne, pour ces quatorze, tout ce qui échoue parmi les tests unitaires de
`rusted-inference`, les deux comparaisons au sort — *preuves* comparées à la fermeture
(`proved_answers_are_the_closure`), *requêtes* comparées à la référence
(`proved_answers_are_recomputed_answers`), aux tailles de la campagne —, les tests du W3C et les scénarios du
mode mémoire.

| Mutation | Ce qu'elle altère | Ce qui la détecte |
|---|---|---|
| `backward:single-pass` | les tables ne sont pas réévaluées | 7 essais de `backward::tests` ; preuves et requêtes comparées ; tests du W3C ; 2 scénarios |
| `backward:facts-concluded` | les faits acquis entrent dans les réponses | 7 essais de `backward::tests` ; preuves et requêtes comparées ; tests du W3C ; 2 scénarios |
| `backward:interrupted-kept` | les tables d'une recherche interrompue passent pour complètes | 3 essais de `backward::tests` ; preuves et requêtes comparées |
| `backward:whole-ignored` | le but sans position liée est tenu pour vide | 4 essais de `backward::tests`, dont la table étrangère à RDFS ; 1 scénario |
| `backward:general-not-filtered` | la table d'une relation répond sans égard au sujet | 3 essais de `backward::tests` ; preuves et requêtes comparées |
| `backward:nothing-acquired` | aucune prémisse n'est bornée aux faits acquis | 6 essais de `backward::tests` ; preuves comparées, par le nombre de fermetures demandées |
| `backward:everything-acquired` | la prémisse de rdfs4b l'est tout entière | 2 essais de `backward::tests` : la table étrangère à RDFS, les prémisses reconnues à la forme des règles |
| `backward:forward-order` | les prémisses sont évaluées dans l'ordre de la tenue à jour | 5 essais de `backward::tests` ; preuves comparées, par le nombre de fermetures demandées ; 1 scénario |
| `backward:bare-reads-ordinary` | la table sans règles intrinsèques lit la table ordinaire | 1 essai de `backward::tests` : les types des littéraux lus ou laissés |
| `sparql:dictionary-read-once` | le dictionnaire n'est lu qu'une fois | requêtes comparées |
| `sparql:survey-without-membership` | le relevé ignore les `rdf:_n` du graphe | requêtes comparées ; 1 scénario |
| `sparql:survey-without-verdict` | le relevé ne juge pas la cohérence | requêtes comparées ; 1 scénario |
| `sparql:survey-any-ill-typed` | le littéral mal formé désigné n'est pas le premier | requêtes comparées |
| `sparql:whole-with-seed` | la fermeture d'une requête rend aussi l'amorce | requêtes comparées ; 1 scénario |

Bilan courant de la campagne : 281 mutations, toutes détectées ([`mesures/mutations.md`](mesures/mutations.md))
— 213 par les tests unitaires de `rusted-inference`, 39 par les essais de la jonction SPARQL, 3 par les
propriétés, 14 par les essais du dépôt, 12 par les scénarios ; elle dure huit minutes.

**Cinq de ces mutations ne faussent aucune réponse des comparaisons au sort** ; ce sont d'autres affirmations
qui les détectent.

- `backward:nothing-acquired` et `backward:forward-order` font demander la fermeture là où des preuves
  suffisent. Les réponses restent justes — la jonction calcule la fermeture —, mais les essais qui affirment
  *qu'on ne la demande pas* échouent ; la comparaison des preuves échoue elle aussi, sans un écart, parce
  qu'elle borne le nombre de fermetures demandées : 19 697 et 22 137 buts sur 54 000 la demandent sous ces
  mutations, 11 193 sans elles.
- `backward:bare-reads-ordinary` fait établir le type de chaque littéral pour juger la cohérence : un seul
  essai la détecte, celui qui affirme que la table sans règles intrinsèques ne les contient pas.
- `backward:whole-ignored` et `backward:everything-acquired` faussent les réponses sous une autre table de
  règles — l'essai de la table étrangère à RDFS les détecte —, mais **pas sous les tables de RDFS**. Sous la
  première, une exécution longue de la comparaison des preuves (6 000 cas) compare 944 887 buts à la
  fermeture, 3 398 624 réponses, sans un écart : les 90 327 buts qui, sans elle, demandent la fermeture y
  sont prouvés, et justes. Sous la seconde, 854 559 buts, sans écart non plus. L'explication la plus simple
  est que ces tables sont redondantes : le terme qu'une prémisse `x a y` ferait ranger parmi les ressources
  ou les propriétés le serait aussi par une autre voie, à partir des faits acquis. Rien, ici, ne le
  démontre, et le moteur n'en tire pas parti ([I8.9](#i89-ce-qui-reste)) ; ce qu'il affirme, lui, est
  démontré pour toute table de règles ([I8.5](#buts-et-tables)).

**Les essais de coût ne sont pas joués sous une table de règles altérée.** Trois essais de `backward::tests`
portent sur des graphes de quelques centaines de triplets : ils mesurent un travail — tant de buts servis
par une table, tant de triplets visités —, non une réponse. Or une table altérée peut donner à un petit
graphe une fermeture démesurée, et ces essais commencent par établir la fermeture de référence. Sous
`table:rdfs:head-reverse:rdfs11`, les 201 triplets de l'un d'eux en ont 186 537 déduits, au lieu de 595 ;
sous `table:rdfs:head-reverse:rdfs7`, leur fermeture n'est pas calculée en 25 s, et celle des 3 600 triplets
de l'essai des estimations ne l'était pas après cinq minutes et 2,5 Gio — c'est ainsi que la première
campagne de cette étape s'est arrêtée, sans rien conclure. Sous une mutation de table, ces trois essais
rendent donc la main sans rien affirmer (`mutation::alters_tables`) ; les 198 mutations de table restent
jugées par tous les autres, et la campagne dit pour chacune lequel l'a détectée.

Il reste un essai lent sous cette même mutation, que cette étape n'a pas touché : celui du contrôle
sémantique qui retire une règle (`semantics::tests::a_missing_rule_is_reported`). Les tests unitaires y
durent 100 s avec les sources d'avant l'étape et 106 s avec celles-ci, sur cette machine, pour un délai de
300 s par batterie. Sur une machine trois fois plus lente, la campagne s'arrêterait de nouveau à cet endroit,
en le disant (code de retour 2).

## I8.7 Mesures

Jeu de type LUBM ([I2.6](02-etat-de-l-art.md#i26-mesurer--lubm)), 2 cœurs virtuels, 3,8 Gio de mémoire ;
`bench/backward.py`, rapport complet dans [`mesures/chainage-arriere.md`](mesures/chainage-arriere.md) — une,
cinq et vingt universités en mode mémoire, cinq en mode disque. Sauf mention, les chiffres ci-dessous sont
ceux de **vingt universités** — 2 586 273 triplets explicites, 1 755 668 déduits sous `rdfs` —, médianes de
trois exécutions. Le moteur arrière est comparé au moteur incrémental, qui garde sa fermeture.

### Une commande

`rusted query` ouvre le magasin, répond, s'arrête. Durée du processus, sous `rdfs`, pour les douze requêtes
du jeu — la plus courte et la plus longue :

| | 1 université | 5 universités | 20 universités |
|---|---:|---:|---:|
| sans inférence | 25 à 34 ms | 114 à 153 ms | 515 à 703 ms |
| moteur incrémental, qui calcule (`--entailment-save off`) | 283 à 336 ms | 1,28 à 1,80 s | 6,13 à 7,45 s |
| moteur incrémental, qui relit son fichier | 38 à 69 ms | 160 à 276 ms | 770 à 1 146 ms |
| **moteur arrière** | 28 à 106 ms | 133 à 358 ms | 572 à 1 360 ms |

Le moteur arrière répond dans le temps que met le moteur incrémental à relire sa sauvegarde, sans
sauvegarde : aucun fichier à écrire — 40 Mio à vingt universités —, aucun premier calcul. Neuf requêtes sur
douze y sont plus rapides que la relecture ; les trois autres — L2, L6, L9, celles qui prouvent le plus —
sont plus lentes, de 2 à 20 %. Le relevé du graphe, que chaque commande dresse, y prend 0,07 s : c'est la
lecture du dictionnaire (EF-INF-LIM-19). En mode disque, à cinq universités, où ouvrir le magasin ne coûte
presque rien : 20 à 260 ms sous le moteur arrière, 49 à 140 ms à la relecture, 1,36 à 1,64 s au calcul.

### Un serveur

Durée de chaque requête une fois le serveur en régime, sous `rdfs` ; le moteur incrémental lit une fermeture
acquise.

| Requête | | Réponses | Incrémental | Arrière | Rapport |
|---|---|---:|---:|---:|---:|
| L1 | étudiants de cycle supérieur d'un cours | 1 | 0,48 ms | 0,60 ms | 1,2 |
| L2 | triangle étudiant, université, département | 1 076 | 219 ms | 425 ms | 1,9 |
| L3 | publications d'un auteur | 5 | 0,53 ms | 0,85 ms | 1,6 |
| L4 | professeurs d'un département | 28 | 0,70 ms | 1,54 ms | 2,2 |
| L5 | personnes membres d'un département | 442 | 0,94 ms | 4,54 ms | 4,8 |
| L6 | tous les étudiants | 207 989 | 38,7 ms | 416 ms | 10,7 |
| L7 | étudiants des cours d'un enseignant | 42 | 0,57 ms | 1,03 ms | 1,8 |
| L8 | étudiants d'une université et leur adresse | 10 129 | 21,4 ms | 116 ms | 5,4 |
| L9 | triangle étudiant, directeur, cours | 5 457 | 397 ms | 707 ms | 1,8 |
| L10 | étudiants d'un cours | 1 | 0,45 ms | 0,68 ms | 1,5 |
| L13 | diplômés d'une université | 1 848 | 9,27 ms | 23,2 ms | 2,5 |
| L14 | tous les étudiants de premier cycle | 156 990 | 29,7 ms | 73,6 ms | 2,5 |

De 1,2 à 10,7 fois le temps de la fermeture acquise ; sous `rhodf`, de 0,9 à 8,5 fois. Le rapport ne croît
pas avec la taille : à une université il va de 0,9 à 5,7, à cinq de 0,8 à 9,4. Les requêtes ponctuelles —
un cours, un auteur, un département — restent sous la milliseconde et demie ; le pire est L6, dont *toute*
la réponse est déduite : 208 000 étudiants à établir, à chaque fois.

La première requête d'un serveur — le nombre de personnes — prend 5,75 s sous le moteur incrémental, qui
calcule la fermeture, et 1,14 s sous le moteur arrière.

### Écrire, puis interroger

Le serveur reçoit une écriture, puis deux requêtes : L5, sélective, et le nombre de personnes, qui lit une
relation entière. Durée de la requête qui suit l'écriture :

| Écriture | L5, incrémental | L5, arrière | Personnes, incrémental | Personnes, arrière |
|---|---:|---:|---:|---:|
| ajout de 3 triplets | 1,66 ms | 6,76 ms | 13,0 ms | 1 096 ms |
| retrait de ces 3 triplets | 2,11 ms | 4,44 ms | 12,5 ms | 1 037 ms |
| ajout de 3 000 triplets | 16,3 ms | 6,58 ms | 11,1 ms | 1 114 ms |
| retrait de ces 3 000 triplets | 124 ms | 4,67 ms | 8,82 ms | 1 100 ms |
| ajout de 30 000 triplets | 125 ms | 86,3 ms | 12,0 ms | 1 209 ms |
| retrait de ces 30 000 triplets | 1 009 ms | 4,68 ms | 8,63 ms | 1 070 ms |
| retrait d'une sous-classe du schéma | 1 428 ms | 4,24 ms | 9,04 ms | 998 ms |
| ajout de cette sous-classe | 29,2 ms | 4,07 ms | 8,69 ms | 1 024 ms |
| retrait d'un domaine du schéma | 3 539 ms | 5,50 ms | 9,24 ms | 965 ms |
| ajout de ce domaine | 63,9 ms | 4,37 ms | 10,8 ms | 1 026 ms |

L'écriture elle-même dure le même temps sous les deux moteurs — la tenue à jour est paresseuse. C'est la
requête suivante qui paie : sous le moteur incrémental, la mise à jour de la fermeture, d'une milliseconde
pour trois triplets à 3,5 s pour un domaine retiré ; sous le moteur arrière, rien — la requête sélective
prend ses 4 à 7 ms quoi qu'on ait écrit. (Après l'ajout de 30 000 triplets, L5 rend 10 442 lignes au lieu
de 442 : les 86 ms sont le prix de sa réponse.)

### Là où il n'y a pas de gain

**Lire une relation entière, souvent.** La colonne de droite du tableau ci-dessus : le nombre de personnes —
220 000, toutes déduites — coûte une seconde au moteur arrière, à chaque fois, et dix millisecondes au
moteur incrémental une fois sa fermeture à jour. C'est le cas de L6 plus haut.

**Les questions qui demandent toute la fermeture** (EF-INF-LIM-16) la font calculer pour la requête :

| Question | Réponses | Incrémental | Arrière |
|---|---:|---:|---:|
| compter tous les triplets (`?s ?p ?o`) | 3 671 654 | 144 ms | 5,70 s |
| compter tous les types de tous les sujets (`?x a ?c`) | 1 431 229 | 67,5 ms | 5,41 s |
| toutes les paires de sous-classes | 118 | 0,42 ms | 5,55 s |
| toutes les propriétés | 35 | 0,37 ms | 5,43 s |

Les deux dernières sont les plus coûteuses à admettre : 118 lignes, cinq secondes et demie. « Toutes les
sous-classes » demande toutes les classes, donc l'objet de tout `rdf:type`, donc — telle que la recherche
est faite — tous les triplets de typage ([I8.9](#i89-ce-qui-reste)). Les sous-classes d'*une* classe se
prouvent, elles, en une fraction de milliseconde.

**Un sujet après l'autre** (EF-INF-LIM-17) :

| Question | Réponses | Incrémental | Arrière |
|---|---:|---:|---:|
| tout ce qu'on sait d'un professeur | 23 | 0,43 ms | 1,22 ms |
| tous les types d'un professeur | 6 | 0,39 ms | 0,96 ms |
| tout ce qu'on sait des professeurs d'un département | 709 | 0,76 ms | 7,90 ms |
| compter tous les types de chaque étudiant, cours par cours | 2 333 122 | 689 ms | 6,92 s |

Pour un sujet, ou quelques dizaines, la preuve reste courte. Pour les 208 000 étudiants, la recherche a
prouvé sujet par sujet jusqu'à son seuil, puis fait calculer la fermeture : 6,9 s, quand la fermeture seule
en coûte 5,5.

**L'ordre des jointures.** L2 et L9 joignent trois classes par trois propriétés ; sous les deux moteurs
l'essentiel du temps est celui de la jointure. Les estimations du moteur arrière ([I8.4](#estimations-du-planificateur))
y conduisent ici au même ordre ; elles n'ont été éprouvées que sur ces douze requêtes.

### Mémoire

Mémoire imputée au plafond de l'inférence, après une requête : celle des relevés, quelques centaines
d'octets par graphe, plus la base du régime — 13 Kio sous `rdfs` — ; sous le moteur incrémental, 121 Mio pour
la fermeture `rdfs` de vingt universités, et 40 Mio sur disque.

Mémoire résidente du serveur, en Mio :

| | Incrémental | Arrière | Arrière, `MALLOC_ARENA_MAX=2` |
|---|---:|---:|---:|
| à l'ouverture (mode mémoire : les données y sont) | 233 | 233 | 233 |
| après les requêtes du jeu, sous `rdfs` puis `rhodf` | 435 | 306 | 264 |
| après les questions qui demandent la fermeture | 436 | 285 | 267 |

Le moteur incrémental tient deux fermetures, 200 Mio. Le moteur arrière ne tient rien, et finit pourtant
52 à 73 Mio au-dessus de son niveau d'ouverture : c'est ce que les requêtes ont occupé le temps de prouver,
que l'allocateur de la glibc garde dans les arènes de ses fils au lieu de le rendre (EF-INF-LIM-21). Avec
deux arènes au lieu d'une par fil, le serveur revient à une trentaine de mégaoctets de son niveau
d'ouverture.

L'effet peut renverser la comparaison sur un petit magasin, ou après des questions qui font calculer la
fermeture dans plusieurs fils. À cinq universités en mode disque — 4 Mio à l'ouverture — : 94 Mio sous le
moteur incrémental ; 61 sous le moteur arrière après les requêtes du jeu, mais **241 après les quatre
questions qui demandent la fermeture**, chacune l'ayant calculée dans un fil différent ; 58 avec deux
arènes. Qui choisit ce moteur pour sa mémoire lance le serveur avec `MALLOC_ARENA_MAX=2`.

### Justesse à l'échelle

Sur chacun des quatre jeux mesurés, les deux moteurs rendent le même nombre de lignes pour chacune des
32 requêtes posées au serveur — les douze du jeu sous `rdfs` et sous `rhodf`, les huit questions ci-dessus —
comme pour chacune des douze commandes, et, après la suite de douze écritures, les mêmes triplets sous `rdfs`,
comparés par une empreinte indépendante de l'ordre : 180 953 à une université, 788 875 à cinq dans chaque
mode de stockage, 3 671 654 à vingt. Le script échoue au premier écart, et les campagnes de l'intégration
continue le rejouent à une université, dans les deux modes.

### Sans inférence

`bench/compare_bench.py`, l'exécutable de `main` avant cette étape contre celui de la branche, 30 paires par
mode de stockage ; rapports dans [`mesures/sans-inference-chainage-arriere.md`](mesures/sans-inference-chainage-arriere.md).

| Mode | Mesures porteuses d'un objectif | Dégradées de plus de 10 % | Non départagées | Écart d'ensemble |
|---|---:|---:|---:|---|
| mémoire | 8 | 0 | 0 | 0,986 (0,967 – 1,009) : dans le bruit |
| disque | 11 | 0 | 0 | 1,001 (0,983 – 1,021) : dans le bruit |

Aucune mesure n'est dégradée. Deux sont déclarées moins bonnes, en mode disque, sous le seuil : le chargement,
de 1,4 % (de +0,4 à +3,8 %), et la recherche du premier triplet d'un sujet, de 4,1 % (de +2,3 à +7,4 %). Rien
de cette étape n'est sur leur chemin ; des écarts de cet ordre ont été attribués, à la consolidation, au
placement du code ([I7.10](07-sauvegarde-des-triplets-deduits.md#i710-consolidation)), ce qui n'a pas été
vérifié pour ceux-ci. Une mesure du mode mémoire, une jointure, est déclarée meilleure de 2,3 %.

## I8.8 Bilan des critères d'acceptation

| Id | Critère | Résultat |
|---|---|---|
| CA-INF-24 | Moteur : la recherche de preuves rend ce que contient la fermeture du moteur naïf, ou demande la fermeture | ✅ `proved_answers_are_the_closure`, sous les trois régimes, les trois formes de graphes et les trois façons de généraliser, les tables servant d'un but au suivant : à chaque exécution des tests, 42 807 buts comparés triplet pour triplet — 31 412 réponses — et 11 193 qui demandent la fermeture ; dans une exécution longue (6 000 cas), 854 560 buts, 624 641 réponses, 225 440 demandes. Aucun écart |
| CA-INF-25 | Requêtes : mêmes lignes, mêmes refus, mêmes messages que le moteur de référence | ✅ `proved_answers_are_recomputed_answers` : à chaque exécution des tests, 21 600 comparaisons — 255 567 lignes, 3 591 refus, 408 états anciens, 7 813 relevés ; dans une exécution longue (3 000 cas), 540 000 comparaisons — 6 531 257 lignes, 82 960 refus, 10 668 états anciens, 197 746 relevés. Aucun écart |
| CA-INF-26 | Tests du W3C et scénarios des étapes précédentes, sous le moteur arrière, deux modes | ✅ les 40 tests `sparql11/entailment` sous chacun des trois moteurs, dans chaque mode ; 2800 réussis, 0 échec, 30 ignorés dans chaque mode ; les 44 scénarios des étapes précédentes sous `backward`, deux modes : 88 réussis — comme sous `incremental` et sous `reference`. **Trois scénarios et le décompte de ceux de la sauvegarde ont été retouchés** ([I8.6](#i86-vérification)) : ils affirmaient de tout moteur ce qui ne vaut que pour ceux qui gardent une fermeture |
| CA-INF-27 | Rien n'est gardé | ✅ `the_backward_engine_keeps_no_entailed_triple`, `the_backward_engine_writes_and_reads_no_file`, deux modes : un relevé par régime et par état, aucun triplet déduit ; aucun fichier écrit ni lu à travers points de contrôle, compactages, arrêts et arrêts brutaux ; aucune fermeture comptée. La comparaison des requêtes le vérifie après chacune : la mémoire imputée est celle des relevés |
| CA-INF-28 | Mutations | ✅ 281 mutations, toutes détectées, dont les 14 de cette étape. Cinq d'entre elles ne faussent aucune réponse des comparaisons au sort — trois ne changent que le travail, deux ne faussent rien sous les tables de RDFS — et sont détectées par d'autres affirmations ([I8.6](#i86-vérification)). Trois essais de coût ne sont pas joués sous une mutation de table |
| CA-INF-29 | Sans inférence, rien ne change | ✅ aucun des 566 tests d'avant n'a été retiré ; trois scénarios, le décompte de ceux de la sauvegarde et un essai de la ligne de commande ont été retouchés (CA-INF-26) ; tous passent, avec les 17 de cette étape : 583. Même décompte du W3C. Au banc, 30 paires par mode de stockage : aucune mesure porteuse d'un objectif dégradée, aucune non départagée, écart d'ensemble dans le bruit dans les deux modes ; deux mesures du mode disque sont déclarées moins bonnes sous le seuil, de 1,4 % et de 4,1 %, **sans que la cause en ait été cherchée** ([I8.7](#sans-inférence)) |
| CA-INF-30 | Apport et coût mesurés et publiés, avec les cas sans gain ; mêmes réponses à l'échelle | ✅ [I8.7](#i87-mesures), [`mesures/chainage-arriere.md`](mesures/chainage-arriere.md) : une, cinq et vingt universités ; les cas sans gain y ont leur section — relations entières lues souvent, questions qui demandent la fermeture, preuves sujet par sujet, mémoire résidente. Mêmes nombres de lignes pour 32 requêtes et 12 commandes, mêmes triplets après douze écritures — 3 671 654 à vingt universités |

## I8.9 Ce qui reste

- **Suivre les réponses nouvelles une à une.** Une table réévalue en entier chaque règle dont une lecture a
  changé ; une évaluation semi-naïve ne reprendrait que les réponses arrivées depuis. C'est le premier gain à
  attendre sur les relations entières — les membres d'une classe.
- **Partager les tables entre requêtes d'un même état.** Ce qui tient au schéma est rétabli par chaque
  requête : quelques dizaines de microsecondes, à chaque fois. Les garder dans le relevé demanderait qu'elles
  se lisent de plusieurs fils à la fois.
- **Ne pas recommencer une tentative.** Quand le but général dépasse son budget, ses tables sont abandonnées,
  et la tentative suivante repart de zéro. La suspendre et la reprendre ferait de « quelques fois le moins
  cher des deux chemins » à peu près deux fois.
- **Les positions dont on ne veut rien.** « Toutes les classes » ne demande la fermeture que parce que la
  recherche établit *toutes les paires* `x rdf:type c` pour en lire les `c`. Un but qui dirait « n'importe
  quel `x` » s'arrêterait au premier : la plupart des questions de la limite EF-INF-LIM-16 en sortiraient.
- **La redondance des tables de RDFS.** Deux mutations montrent que, sous ces tables, tenir pour vide le but
  sans position liée que pose une prémisse ne change aucune réponse, sur près d'un million de buts tirés au
  sort ([I8.6](#i86-vérification)). Si cela se démontre — comme le lemme des littéraux
  ([I8.5](#prémisses-bornées-aux-faits-acquis)) —, `?x rdf:type rdfs:Resource`, `?x rdf:type rdf:Property`
  et ce qui y mène se prouveraient sans calculer la fermeture, au prix de tables aussi larges que leurs
  réponses. Ce n'est, à ce jour, qu'une observation.
- **Des estimations plus fines.** Celle d'un motif ne suit les règles que sur un étage (EF-INF-LIM-18) ; et
  le planificateur ne sait toujours rien de ce que coûte un motif relu pour chaque solution d'un autre.
- **Les compteurs** de ce moteur (`Store::entailment_proofs`) ne sont, comme les autres, pas exposés par le
  serveur.
- L'étape 4 — requêtes nommées, réécriture d'après le schéma — peut s'appuyer sur ce moteur pour fermer le
  schéma à la demande.
