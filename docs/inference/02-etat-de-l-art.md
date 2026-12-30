# I2. Inférence RDFS — état de l'art

> Chantier « inférence », document 2/8. Les textes qui font foi, les résultats sur lesquels la version simple
> s'appuie, les techniques que la version optimisée emploiera, et ce que les chantiers annoncés (Datalog,
> OWL 2, SWRL, règles `CONSTRUCT`) imposent dès maintenant à l'architecture.

## I2.1 Les textes qui font foi

| Texte | Ce qu'il fixe | Statut de ce qu'on en tire |
|---|---|---|
| *RDF 1.1 Semantics* (W3C, 2014) | Interprétations simples, D, RDF, RDFS ; triplets axiomatiques ; conditions sémantiques. | **Normatif.** C'est la définition de « découle de ». |
| — annexe A | Règles d'inférence `rdfD1`, `rdfD2`, `rdfs1` à `rdfs13`, procédure de fermeture et résultat de complétude. | Informatif, d'après ter Horst. C'est l'algorithme. |
| *RDF 1.2 Semantics* (W3C, en cours) | Termes-triplets (application injective IT), `rdf:reifies`, `rdfs:Proposition`, `rdf:dirLangString`, `rdf:JSON` ; règles `rdfD1a`, `rdfs4` étendue, `rdfs14`, `rdfs14a`. | Normatif pour la sémantique ; la complétude des règles y est seulement **postulée**. |
| *SPARQL 1.1 Entailment Regimes* (W3C, 2013) | Comment une sémantique redéfinit l'appariement des motifs de base ; conditions de finitude ; graphes incohérents ; jeux de données ; chemins ; mises à jour. | Normatif pour les régimes ; informatif pour les sections 9 à 11. |
| Suites `rdf-tests` du W3C | 48 + 29 tests d'inférence entre graphes, 70 tests de requêtes sous régime. | La seule autorité **extérieure** à ce projet. |

Trois points de ces textes commandent l'architecture.

**La fermeture généralisée.** Les règles, appliquées à des graphes RDF ordinaires, ne sont pas complètes. Le
contre-exemple de la norme :

```turtle
ex:a rdfs:subPropertyOf _:b .
_:b  rdfs:domain        ex:c .
ex:d ex:a               ex:e .      # entraîne  ex:d rdf:type ex:c
```

La déduction passe par `ex:d _:b ex:e`, qui n'est pas un triplet RDF (prédicat anonyme). La norme lève
l'obstacle en appliquant les règles à des **triplets généralisés** — n'importe quel terme à n'importe quelle
place — et énonce alors : *si S est cohérent, S entraîne E exactement quand la fermeture généralisée de S
vers E entraîne simplement E*. La version simple calcule donc en triplets généralisés, et ne filtre les
triplets bien formés qu'à la sortie.

**Les fermetures sont infinies, les réponses non.** Tout graphe entraîne `rdf:_n rdf:type rdf:Property` pour
chaque entier n. *Entailment Regimes* borne les réponses par deux conditions : (C1) les nœuds anonymes rendus
sont ceux du graphe, traités comme des constantes ; (C2) une variable ne peut prendre qu'un terme du graphe
ou du vocabulaire du régime, privé des `rdf:_n`. Un motif sans variable échappe à C2 : `ASK { rdf:_7 a
rdf:Property }` est vrai. La fermeture doit donc être calculée « vers » la requête, comme la norme la calcule
« vers » E.

**Il faut des témoins.** La procédure de la norme ajoute les axiomes de `rdf:_1` quand aucun `rdf:_n` ne
figure dans les graphes, et un nœud anonyme typé par chaque type reconnu (`rdfD1a`). Ces ajouts paraissent
superflus ; ils ne le sont pas. Avec

```turtle
rdf:type rdfs:subPropertyOf ex:q .
ex:q     rdfs:range         ex:R .
```

le triplet `rdfs:ContainerMembershipProperty rdf:type ex:R` découle du graphe — parce que `rdf:_1` existe et
qu'il est une propriété d'appartenance — alors qu'il ne mentionne aucun `rdf:_n`. Sans témoin il serait
manqué. La version simple garde donc tous les témoins de la procédure et les cache aux réponses.

## I2.2 Complétude : ce qui est établi, ce qui ne l'est pas

| Cas | Résultat |
|---|---|
| RDF et RDFS, types reconnus `xsd:string` et `rdf:langString`, graphes RDF 1.1 | Complétude de la fermeture généralisée, énoncée par *RDF 1.1 Semantics* (annexe A) d'après ter Horst, *Completeness, decidability and complexity of entailment for RDF Schema and a semantic extension involving the OWL vocabulary*, Journal of Web Semantics, 2005. |
| Termes-triplets (RDF 1.2) | « It is believed that at most minor changes to the entailment rules here will be needed » ; « these rules are postulated to be complete ». Pas de théorème. |
| Autres types de données | « It is not possible to give a single syntactic criterion to detect all D-entailments. » La norme donne un exemple hors de portée de toute règle simple : un nœud typé `xsd:boolean` vaut vrai ou faux, d'où des conclusions par cas. |

La preuve de complétude est constructive, et la version simple en fait un **test** : la fermeture, lue comme
une interprétation (les termes pour univers, les triplets pour extensions), doit satisfaire toutes les
conditions sémantiques de RDFS. Si c'est le cas, elle est un modèle du graphe qui ne rend vrai que ce qu'elle
contient : rien de ce qui manque n'était entraîné. Ce contrôle est écrit d'après le tableau **normatif** des
conditions, non d'après les règles ; une règle oubliée ou mal écrite le fait échouer.

## I2.3 ρdf

Muñoz, Pérez et Gutierrez, *Simple and Efficient Minimal RDFS*, Journal of Web Semantics, 2009, isolent le
vocabulaire `{sp, sc, type, dom, range}` et donnent un système déductif sans axiomes (leur table 1) :

| Groupe | Règles |
|---|---|
| 2. Sous-propriété | (a) `A sp B, B sp C ⊢ A sp C` · (b) `A sp B, X A Y ⊢ X B Y` |
| 3. Sous-classe | (a) `A sc B, B sc C ⊢ A sc C` · (b) `A sc B, X type A ⊢ X type B` |
| 4. Typage | (a) `A dom B, X A Y ⊢ X type B` · (b) `A range B, X A Y ⊢ Y type B` |
| 5. Typage implicite | (a) `A dom B, C sp A, X C Y ⊢ X type B` · (b) de même pour `range` |
| 6. Réflexivité de `sp` | (a) `X A Y ⊢ A sp A` · (b) `A sp B ⊢ A sp A, B sp B` · (c) `p sp p` pour `p` ∈ ρdf · (d) `A dom X` ou `A range X ⊢ A sp A` |
| 7. Réflexivité de `sc` | (a) `A sc B ⊢ A sc A, B sc B` · (b) `X dom A`, `X range A` ou `X type A ⊢ A sc A` |

Dans l'article un triplet a son sujet et son objet dans IRI ∪ nœuds anonymes ∪ littéraux et son prédicat
dans les IRI ; les règles 5 compensent l'absence de prédicats anonymes. Le régime `rhodf` applique cette
table telle quelle.

**Dans quels cas ρdf et RDFS concluent-ils la même chose ?** L'article l'énonce (théorème 5, corollaire 9)
pour tous les « graphes ρdf », ceux dont le seul vocabulaire RDFS est celui de ρdf. Sauf erreur de notre
part, l'énoncé est trop large quand un mot de ρdf figure en sujet ou en objet. Le graphe d'un seul triplet

```turtle
rdf:type rdfs:domain ex:X .
```

est un graphe ρdf. RDFS en tire `rdf:type rdf:type ex:X` : le triplet axiomatique `rdf:type rdf:type
rdf:Property` a `rdf:type` pour prédicat, son sujet est donc dans le domaine déclaré. Les règles de la table
ne le dérivent pas (aucun triplet de prédicat `type` n'existe), et un modèle ρdf où l'extension de `type` est
vide le réfute. De même `rdf:type rdfs:subPropertyOf ex:q . ex:q rdfs:domain ex:X` range toute ressource
dans `ex:X` sous RDFS, puisque toute ressource est de type `rdfs:Resource`.

La condition que ce projet retient, justifie en [I4.4](04-architecture-et-specifications-techniques.md#i44-régime-rhodf)
et vérifie par des tests (CA-INF-05) est celle du « RDFS minimal » de la section 4 de l'article :

> Si G est cohérent, sans terme-triplet, et que les IRI des espaces `rdf:` et `rdfs:` et des types reconnus
> n'y apparaissent que comme **prédicats**, et seulement les cinq de ρdf, alors les fermetures ρdf et RDFS
> de G contiennent les mêmes triplets bien formés parmi ceux dont le sujet et l'objet sont des termes de G.

Les deux contre-exemples ci-dessus sont des tests du projet : ils doivent séparer les deux régimes.

## I2.4 Techniques

| Technique | Principe | Forces | Faiblesses |
|---|---|---|---|
| **Saturation naïve** | Appliquer toutes les règles à tout l'ensemble, recommencer tant qu'un triplet s'ajoute. | Évidente ; c'est la définition du plus petit point fixe. | Refait à chaque tour le travail des tours précédents. |
| Saturation semi-naïve | À chaque tour, n'apparier que les prémisses dont l'une au moins est nouvelle. | Travail proportionnel aux déductions. | Plus délicate (variantes « delta » de chaque règle). |
| Matérialisation | Stocker la fermeture avec les données. | Requêtes au coût habituel. | Place ; maintenance à chaque écriture, surtout au retrait (DRed, comptage, algorithme arrière/avant). |
| Chaînage arrière | Chercher à la demande les preuves d'un motif. | Rien à stocker ni à maintenir. | Coût à chaque requête ; terminaison à soigner. |
| Réécriture de requête | Remplacer un motif par l'union des motifs qui l'impliquent, d'après le schéma. | Le moteur de requêtes fait tout ; le schéma seul est en mémoire. | Unions volumineuses ; à refaire quand le schéma change. |
| Hybride | Fermer le schéma (hiérarchies, domaines), récrire ou chaîner sur les instances. | Bon compromis pour RDFS, où le schéma est petit. | Deux mécanismes à garder cohérents. |

La version simple est la première ligne. Les suivantes sont la matière de la version optimisée ; chacune
est comparée, triplet pour triplet et réponse pour réponse, à la version simple. La saturation semi-naïve et
la maintenance d'une matérialisation en mémoire sont réalisées : leur état de l'art — comptage, DRed,
algorithme arrière/avant — est en [I6.3](06-maintenance-incrementale.md#i63-état-de-lart--tenir-à-jour-une-matérialisation).
Le chaînage arrière l'est aussi, au choix de l'exploitant : son état de l'art — résolution SLD, ensembles
magiques, tables — est en [I8.3](08-chainage-arriere.md#i83-état-de-lart--répondre-à-la-demande).

Parmi les magasins connus : Apache Jena offre des raisonneurs RDFS à base de règles, avant, arrière ou
hybrides ; Eclipse RDF4J un inférenceur RDFS par matérialisation ; GraphDB matérialise selon des jeux de
règles ; RDFox matérialise des règles Datalog et les maintient de façon incrémentale ; Stardog raisonne à la
requête, par réécriture ; Corese exprime ses règles en SPARQL (`CONSTRUCT … WHERE`). Oxigraph, la référence
du banc comparatif de ce projet, n'a pas d'inférence. Le commanditaire a écarté l'emploi d'un raisonneur
externe comme référence : les suites du W3C et les contrôles internes en tiennent lieu.

## I2.5 Ce que préparent les chantiers annoncés

| Chantier annoncé | Nature | Ce qu'il demande à l'architecture |
|---|---|---|
| Datalog simple | Règles de l'utilisateur, positives, sur triplets. | Des règles qui soient des **données**, non du code ; des constantes et des variables à toute place. |
| Règles SPARQL `CONSTRUCT` | Règle = requête `CONSTRUCT` appliquée jusqu'au point fixe. Aujourd'hui seules les requêtes `CONSTRUCT` ponctuelles existent. | Une prémisse qui soit un motif de base se ramène à une règle sur triplets ; les autres seront évaluées par le moteur SPARQL dans la même boucle de point fixe. |
| OWL 2 RL | Table de règles sur triplets (*OWL 2 Profiles*, § 4.3), plus listes et égalité. | Le même moteur ; des gardes sur les termes ; la détection d'incohérence comme règle à conclusion « faux ». |
| OWL 2 QL | Profil conçu pour la **réécriture** de requêtes ; existentiels en tête d'axiome. | Un point d'accroche au niveau du motif de base, avant l'évaluation. |
| OWL 2 EL | Saturation des axiomes de classes ; existentiels. | Un régime qui ne soit pas tenu de matérialiser des triplets. |
| SWRL | Règles à atomes de classe et de propriété, prédicats prédéfinis. | Des atomes prédéfinis (comparaisons, calculs) dans les prémisses. |

D'où trois choix structurants de [I4](04-architecture-et-specifications-techniques.md) : les règles sont des
données ; un régime est un objet (axiomes, règles, crochets sur les termes, conditions de réponse) et non une
branche de code ; la jonction avec SPARQL se fait par une **vue** du graphe actif, interrogée motif par motif,
derrière laquelle peuvent se tenir une fermeture en mémoire (la version simple), des index matérialisés, ou
un chaînage arrière — c'est fait depuis la troisième étape de la version optimisée ([I8](08-chainage-arriere.md)).

## I2.6 Mesurer : LUBM

Le *Lehigh University Benchmark* (Guo, Pan, Heflin, 2005) est le banc habituel des raisonneurs : des
universités synthétiques, une ontologie de 43 classes et 32 propriétés, 14 requêtes dont la plupart
demandent de l'inférence. Son générateur officiel est en Java, absent de l'environnement de ce projet, et son
ontologie emploie des constructions OWL hors de RDFS. Le commanditaire a retenu un jeu **de type LUBM**
produit par le projet : même forme de données, schéma ramené à RDFS. Ses chiffres servent à suivre ce projet
d'une version à l'autre ; ils ne sont pas comparables aux résultats publiés de LUBM.
