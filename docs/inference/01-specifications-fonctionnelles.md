# I1. Inférence RDFS — spécifications fonctionnelles

> Chantier « inférence », document 1/8. Il dit **ce que** le magasin doit savoir déduire, pour qui, et à
> quelles conditions le chantier est accepté. L'état de l'art est en [I2](02-etat-de-l-art.md), les
> contraintes en [I3](03-contraintes-techniques.md), l'architecture en
> [I4](04-architecture-et-specifications-techniques.md), le plan et les mesures en [I5](05-planification.md).

## I1.1 Objet et périmètre

Jusqu'ici rusted-store répond aux requêtes par simple appariement : un triplet est trouvé s'il est écrit dans
le graphe. Ce chantier ajoute l'**inférence** : un triplet est aussi trouvé s'il *découle* du graphe selon une
sémantique normalisée. Avec

```turtle
ex:Article   rdfs:subClassOf ex:Publication .
ex:publishes rdfs:range      ex:Publication .
ex:book2     a               ex:Article .
ex:MITPress  ex:publishes    ex:book3 .
```

la requête `SELECT ?p WHERE { ?p a ex:Publication }` rend `ex:book2` et `ex:book3`, qu'aucun triplet ne
déclare publications.

Le chantier est livré en **deux temps**, à la demande du commanditaire :

1. une **version simple**, dont la justesse et la complétude ne font pas de doute — c'est l'objet de ces
   documents et de la première demande de fusion ;
2. une **version optimisée** (matérialisation incrémentale, chaînage arrière, réécriture de requêtes), qui
   sera vérifiée contre la première. Elle est esquissée en [I4.11](04-architecture-et-specifications-techniques.md#i411-évolutions-prévues)
   et planifiée en [I5.6](05-planification.md#i56-feuille-de-route).

Deux **profils** sont demandés :

- **RDFS complet**, la référence : la sémantique du W3C (RDF 1.1 Semantics, avec les ajouts de RDF 1.2 que
  fixe la suite de tests), exposée aux requêtes comme le prescrit SPARQL 1.1 Entailment Regimes ;
- **ρdf**, le profil léger : le fragment minimal de Muñoz, Pérez et Gutierrez (sous-classe, sous-propriété,
  domaine, co-domaine, type), sans triplets axiomatiques ni raisonnement sur les types de données.

### Acteurs

| Acteur | Ce qu'il attend |
|---|---|
| Auteur de requêtes | Des réponses qui tiennent compte du schéma, sans changer ses requêtes. |
| Exploitant | Choisir le régime d'un magasin ou d'un serveur, connaître son coût et ses limites. |
| Intégrateur (API Rust) | Choisir le régime par magasin et par requête ; tester si un graphe en entraîne un autre. |
| Mainteneur | Une version de référence simple, contre laquelle vérifier les versions optimisées. |

### Glossaire

| Terme | Sens dans ces documents |
|---|---|
| Régime d'inférence | La sémantique appliquée à l'appariement des motifs : `simple` (aucune inférence), `rdf`, `rdfs`, `rhodf`, `d`. |
| Types reconnus (**D**) | Les types de données dont le régime connaît les valeurs. `rdf` et `rdfs` reconnaissent `xsd:string`, `rdf:langString` et `rdf:dirLangString` ; `d` y ajoute les types de [I4.5](04-architecture-et-specifications-techniques.md#i45-types-de-données). |
| Triplet explicite | Triplet écrit dans le graphe. |
| Triplet déduit | Triplet qui découle du graphe sans y être écrit. |
| Fermeture | L'ensemble des triplets explicites et déduits d'un graphe, pour un régime. |
| Triplet généralisé | Triplet dont le sujet peut être un littéral ou un terme-triplet, et le prédicat un nœud anonyme ou un littéral. Il n'existe qu'à l'intérieur du calcul. |
| Graphe incohérent | Graphe qu'aucune interprétation ne satisfait (par exemple un littéral mal formé d'un type reconnu). Il entraîne tout. |
| Vocabulaire du régime | Les IRI des vocabulaires RDF et RDFS, moins les `rdf:_n`, plus les IRI des types reconnus. |

## I1.2 Exigences fonctionnelles

Chaque exigence porte un identifiant, repris par les tests et par [I5.7](05-planification.md#i57-état-des-exigences).

### I1.2.1 Régimes (EF-INF-REG)

| Id | Exigence |
|---|---|
| EF-INF-REG-01 | Le régime `rdfs` réalise l'inférence RDFS de *RDF 1.1 Semantics* (§ 9), types reconnus : `xsd:string`, `rdf:langString`, `rdf:dirLangString`. |
| EF-INF-REG-02 | Le régime `rdf` réalise l'inférence RDF (§ 8), mêmes types reconnus. |
| EF-INF-REG-03 | Les ajouts de *RDF 1.2 Semantics* sont pris en compte : `rdf:reifies`, `rdfs:Proposition`, `rdf:dirLangString`, termes-triplets (leurs composants sont des ressources, leur prédicat une propriété, eux-mêmes des propositions). |
| EF-INF-REG-04 | Le régime `rhodf` réalise le système déductif ρdf (table 1 de l'article, règles 2 à 7). |
| EF-INF-REG-05 | Le régime `d` est le régime `rdfs` avec, en plus, les types de données reconnus de [I4.5](04-architecture-et-specifications-techniques.md#i45-types-de-données) : deux littéraux de même valeur sont une même ressource, un littéral mal formé rend le graphe incohérent. |
| EF-INF-REG-06 | Pour `rdf`, `rdfs` et `rhodf`, le résultat est **correct** (rien n'est déduit qui ne découle du graphe) et **complet** (tout ce qui en découle est déduit), dans les limites énoncées en I1.2.9. |

### I1.2.2 Portée : graphe par graphe (EF-INF-PORTEE)

| Id | Exigence |
|---|---|
| EF-INF-PORTEE-01 | L'inférence s'applique au **graphe actif** et à lui seul : le graphe par défaut et chaque graphe nommé sont complétés séparément. Un schéma écrit dans un graphe ne s'applique pas aux données d'un autre. |
| EF-INF-PORTEE-02 | Quand la requête compose son graphe par défaut avec plusieurs clauses `FROM` (ou `USING`, ou `default-graph-uri`), l'inférence s'applique à leur **fusion**. |
| EF-INF-PORTEE-03 | Tout graphe du jeu de données, même vide, entraîne les triplets axiomatiques du régime. Un graphe absent du jeu de données n'entraîne rien. |

### I1.2.3 Réponses aux requêtes (EF-INF-REP)

L'inférence ne redéfinit qu'une chose : la recherche des motifs de triplets d'un motif de base. Le reste de
l'algèbre (jointures, `OPTIONAL`, filtres, agrégats…) opère sur ses solutions, sans changement.

| Id | Exigence |
|---|---|
| EF-INF-REP-01 | Une solution lie chaque variable à un terme **présent dans le graphe actif** ou appartenant au **vocabulaire du régime**. Les réponses sont donc finies, bien que le graphe entraîne une infinité de triplets (`rdf:_1`, `rdf:_2`… sont tous des propriétés). |
| EF-INF-REP-02 | Un motif **sans variable** à une position donnée n'est pas soumis à cette restriction : `ASK { rdf:_7 a rdf:Property }` et `ASK { ex:jamaisVu a rdfs:Resource }` répondent vrai. |
| EF-INF-REP-03 | Aucune solution ne place un littéral ou un terme-triplet en sujet, ni autre chose qu'une IRI en prédicat : seuls des triplets RDF bien formés sont rendus. |
| EF-INF-REP-04 | Aucune solution ne rend un nœud anonyme créé par le calcul : les nœuds anonymes rendus sont ceux du graphe. |
| EF-INF-REP-05 | Un nœud anonyme écrit dans la requête se comporte comme une variable non projetée, soumise à EF-INF-REP-01. |
| EF-INF-REP-06 | Un triplet à la fois explicite et déductible ne compte qu'une fois. |
| EF-INF-REP-07 | Chemins de propriétés : les formes que SPARQL traduit en motifs de triplets (`p`, `^p`, `p/q`) voient les triplets déduits ; les autres (`*`, `+`, `?`, `\|`, ensembles niés) sont évaluées sur les triplets explicites, comme le décrit la norme (§ 10). |
| EF-INF-REP-08 | `DESCRIBE` : la clause `WHERE` est évaluée sous le régime ; la description rendue est faite des triplets explicites. |
| EF-INF-REP-09 | Sous le régime `d`, un littéral d'un type reconnu est rendu sous sa forme canonique. |

### I1.2.4 Activation (EF-INF-ACT)

| Id | Exigence |
|---|---|
| EF-INF-ACT-01 | L'inférence est **désactivée par défaut**. Sans elle, le comportement et les performances du magasin sont ceux d'avant le chantier. |
| EF-INF-ACT-02 | Le régime par défaut d'un magasin se fixe à l'ouverture (API : `StoreOptions::entailment` ; ligne de commande et serveur : `--entailment`). |
| EF-INF-ACT-03 | Chaque requête et chaque mise à jour peut choisir son régime (API : `QueryOptions::entailment`, `UpdateOptions::entailment` ; protocole HTTP : paramètre `entailment`). |
| EF-INF-ACT-04 | Le choix du régime ne modifie pas les données : on peut interroger le même magasin sous plusieurs régimes. |

### I1.2.5 Mises à jour (EF-INF-MAJ)

La norme laisse ce comportement au système, à charge pour lui de le documenter.

| Id | Exigence |
|---|---|
| EF-INF-MAJ-01 | Les triplets déduits **ne sont jamais stockés** parmi les données. Les mises à jour (SPARQL Update, Graph Store, chargements) ne modifient que les triplets explicites. (Depuis la deuxième étape de la version optimisée, un magasin durable en garde une copie à côté de ses données, pour ne pas les recalculer au redémarrage — [I7](07-sauvegarde-des-triplets-deduits.md) ; cette copie se supprime sans rien perdre.) |
| EF-INF-MAJ-02 | Après toute modification — données ou schéma, ajout ou retrait —, les réponses sont exactement celles du nouveau contenu. |
| EF-INF-MAJ-03 | La clause `WHERE` d'une mise à jour est évaluée sous le régime en vigueur : elle voit les triplets déduits. `INSERT` peut donc écrire, comme triplets explicites, des conséquences du graphe. |
| EF-INF-MAJ-04 | Supprimer un triplet seulement déduit est sans effet. Supprimer un triplet explicite qui reste déductible le laisse visible aux requêtes sous inférence. |
| EF-INF-MAJ-05 | L'export (`dump`), le Graph Store (`GET`) et les sauvegardes rendent les triplets explicites. |

### I1.2.6 Graphes incohérents (EF-INF-COH)

| Id | Exigence |
|---|---|
| EF-INF-COH-01 | L'incohérence d'un graphe est détectée : littéral mal formé d'un type reconnu, ressource rangée dans un type de données qui ne contient pas sa valeur, ressource rangée dans deux types de données disjoints. |
| EF-INF-COH-02 | Par défaut, une requête dont un graphe actif est incohérent est **refusée**, avec un message qui désigne la contradiction. Une réponse refusée n'est jamais une réponse fausse. |
| EF-INF-COH-03 | Sur option (`--entailment-inconsistent ignore`), la requête est évaluée quand même ; les réponses sont alors celles des règles, finies, sans autre garantie. |
| EF-INF-COH-04 | La cohérence d'un graphe peut être vérifiée sans requête (API et commande `rusted entail --check`). |

### I1.2.7 Inférence entre deux graphes (EF-INF-ENT)

| Id | Exigence |
|---|---|
| EF-INF-ENT-01 | Le système décide si un graphe S **entraîne** un graphe E sous un régime et un ensemble de types reconnus (API et commande `rusted entail`). Les nœuds anonymes de E sont existentiels. |
| EF-INF-ENT-02 | Un graphe incohérent entraîne tout ; la réponse le signale. |

### I1.2.8 Export des triplets déduits (EF-INF-EXP)

| Id | Exigence |
|---|---|
| EF-INF-EXP-01 | Sur demande, l'export d'un graphe rend ses triplets explicites **et** déduits bien formés (`rusted dump --entailment <régime>`). C'est le moyen de matérialiser une fermeture ou de la comparer à celle d'un autre outil. |

### I1.2.9 Limites de la version simple (EF-INF-LIM)

| Id | Limite assumée |
|---|---|
| EF-INF-LIM-01 | **Complétude garantie** pour `rdf`, `rdfs` et `rhodf` sur des graphes sans terme-triplet. Pour les termes-triplets, *RDF 1.2 Semantics* ne fait que « postuler » la complétude de ses règles : le système les applique, les tests du W3C passent, mais aucun théorème ne couvre ce cas. Une lacune est connue, hors des requêtes : le test « S entraîne E » ne conclut pas quand E contient un nœud anonyme *dans* un terme-triplet que S ne mentionne pas. |
| EF-INF-LIM-02 | **Régime `d`** : correct, et complet pour les cas énumérés en [I4.5](04-architecture-et-specifications-techniques.md#i45-types-de-données). Il n'existe pas de procédure générale ; en particulier les raisonnements par cas sur un type fini (« une ressource booléenne vaut vrai ou faux ») ne sont pas faits. |
| EF-INF-LIM-03 | Version simple : les triplets déduits sont **recalculés** après chaque modification, puis gardés jusqu'à la suivante ; le premier appel qui suit une modification paie le calcul. **Révisée par la première étape de la version optimisée** ([I6](06-maintenance-incrementale.md)) : ils sont désormais **tenus à jour** à partir de ce que chaque modification change, tant que le processus vit ; la version simple reste disponible comme moteur de référence (`--entailment-engine reference`). **Révisée de nouveau par la deuxième étape** ([I7](07-sauvegarde-des-triplets-deduits.md)) : dans un magasin durable, ils sont en outre **sauvegardés**, et relus après un redémarrage au lieu d'être recalculés. |
| EF-INF-LIM-04 | Les triplets déduits tiennent **en mémoire**, sous un plafond réglable (`--entailment-memory`). Au-delà, la requête échoue avec un message explicite — y compris en mode disque, dont la mémoire reste ainsi bornée. Leur sauvegarde ([I7](07-sauvegarde-des-triplets-deduits.md)) n'y change rien : un fichier est relu en entier, en mémoire. **Depuis la troisième étape** ([I8](08-chainage-arriere.md)), l'exploitant peut choisir de n'en garder aucun : sous le moteur arrière (`--entailment-engine backward`), ceux qui répondent à un motif sont prouvés à la demande, et seule la mémoire de travail d'une requête est imputée au plafond. |
| EF-INF-LIM-05 | Le régime `d` ne garde rien d'une requête à l'autre : il recalcule à chaque fois. Ses réponses portent des littéraux canoniques, alors que les chemins `*`, `+`, `?`, `\|`, `!`, `DESCRIBE` et les gabarits `DELETE` portent sur les littéraux tels qu'ils sont écrits. |

## I1.3 Hors périmètre de cette livraison

- Matérialisation persistante, maintenance incrémentale, chaînage arrière, réécriture de requêtes : version
  optimisée. Sa première étape, la tenue à jour des triplets déduits, est livrée : exigences EF-INF-TAJ-01 à
  -10 et critères CA-INF-10 à -16, en [I6.2](06-maintenance-incrementale.md#i62-exigences). La deuxième, leur
  sauvegarde, aussi : EF-INF-SAU-01 à -12, CA-INF-17 à -23, en
  [I7.2](07-sauvegarde-des-triplets-deduits.md#i72-exigences). La troisième, le chaînage arrière, aussi :
  EF-INF-ARR-01 à -10, CA-INF-24 à -30, en [I8.2](08-chainage-arriere.md#i82-exigences). Reste la réécriture
  des requêtes.
- Règles de l'utilisateur (Datalog, règles SPARQL `CONSTRUCT`), profils OWL 2 (RL, EL, QL), SWRL : chantiers
  suivants, que l'architecture prépare ([I4.11](04-architecture-et-specifications-techniques.md#i411-évolutions-prévues)).
- Régimes OWL et RIF de SPARQL 1.1 Entailment Regimes : leurs 30 tests du W3C restent ignorés.
- Partage d'un schéma entre graphes : le commanditaire a retenu la portée de la norme, graphe par graphe.

## I1.4 Critères d'acceptation

| Id | Critère |
|---|---|
| CA-INF-01 | Tests W3C de sémantique RDF 1.1 (`rdf-mt`, 48 tests) et RDF 1.2 (`rdf-semantics`, 29 tests) : tous exécutés et réussis. |
| CA-INF-02 | Tests W3C `sparql11/entailment` déclarés valides sous RDF, RDFS ou D (40 tests) : tous exécutés et réussis, dans les deux modes de stockage. Les 30 tests OWL et RIF restent ignorés, motif à l'appui. |
| CA-INF-03 | **Contrôle par le modèle** : sur les graphes des tests W3C et sur des graphes aléatoires, la fermeture calculée, lue comme une interprétation, satisfait chaque condition sémantique normative de RDFS. |
| CA-INF-04 | **Second calcul** : les règles récrites en `INSERT … WHERE` et rejouées jusqu'au point fixe par le moteur SPARQL existant donnent la même fermeture. |
| CA-INF-05 | **ρdf face à RDFS** : mêmes conclusions sur les graphes aléatoires qui respectent la condition de [I2.3](02-etat-de-l-art.md#i23-ρdf). |
| CA-INF-06 | **Mutations** : retirer ou altérer une règle, un axiome ou une condition de réponse fait échouer au moins un test. |
| CA-INF-07 | Sans inférence : les 334 tests et les 2683 tests W3C d'avant le chantier donnent les mêmes résultats ; le banc ne montre pas de ralentissement. |
| CA-INF-08 | Les scénarios d'inférence passent à l'identique en mode mémoire et en mode disque. |
| CA-INF-09 | Le coût de la version simple est mesuré et publié sur un jeu de type LUBM ([I5.5](05-planification.md#i55-mesures)). |

## I1.5 État de réalisation

Voir [I5.7](05-planification.md#i57-état-des-exigences) et [I5.8](05-planification.md#i58-critères-dacceptation).
