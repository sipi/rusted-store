# I4. Inférence RDFS — architecture et spécifications techniques

> Chantier « inférence », document 4/8. Comment la version simple est construite, et pourquoi elle est
> correcte et complète. Ce que la tenue à jour des triplets déduits y a changé — sections I4.7 « Mises à
> jour », I4.8 et I4.9 — est signalé sur place et décrit en [I6](06-maintenance-incrementale.md). Les exigences sont en [I1](01-specifications-fonctionnelles.md), les textes de
> référence en [I2](02-etat-de-l-art.md), les contraintes en [I3](03-contraintes-techniques.md).

## I4.1 Vue d'ensemble

```
                 rusted-cli / rusted-server            options --entailment…, commande entail
                           │
                      rusted-store                     régime par défaut, cache des fermetures
                           │
                      rusted-sparql                    vue du graphe actif : explicites + déduits,
                      │         │                      conditions de réponse, traduction des termes
              rusted-storage   rusted-inference        moteur de règles, tables RDF / RDFS / ρdf,
              (inchangé)        │                      types de données, cohérence, « S entraîne E »
                           rusted-model
```

Trois principes.

1. **Les règles sont des données.** Un régime est une table — axiomes, règles, témoins — recopiée de la
   norme, et un moteur unique l'applique. Ajouter Datalog, les règles `CONSTRUCT` ou OWL 2 RL, ce sera ajouter
   des tables, non du code d'inférence.
2. **Le moteur est naïf.** Il applique toutes les règles à tout l'ensemble et recommence tant qu'un triplet
   s'ajoute. C'est la définition du plus petit point fixe : il n'y a rien à prouver sur l'ordre, la
   terminaison se lit sur la table (aucune règle ne crée de terme).
3. **L'inférence est une vue.** Le moteur SPARQL ne lit le graphe actif qu'à un endroit
   (`Evaluator::scan`). Sous inférence, cet endroit rend les triplets explicites, lus dans le magasin comme
   avant, puis les triplets déduits, tenus en mémoire. Rien n'est écrit.

## I4.2 La *crate* `rusted-inference`

Elle dépend de `rusted-model` et de `rusted-io` (lecture des littéraux XML et JSON), pas du stockage ni de
SPARQL. Un terme y est un entier opaque de 64 bits ; ce que le moteur doit savoir d'un terme passe par un
trait.

| Module | Contenu |
|---|---|
| `vocab` | IRI des vocabulaires RDF et RDFS ; listes « vocabulaire RDF », « vocabulaire RDFS » de la norme. |
| `rule` | Types de données des règles : `Rule { name, body, head }`, `Pattern`, `Atom`, `Premise`. |
| `regime` | Les tables : `Theory` (axiomes, règles, témoins) pour un `Regime` — `Simple`, `Rdf`, `Rdfs`, `RhoDf` — et un ensemble de types reconnus. |
| `index` | `TripleSet` : ensemble de triplets en mémoire, trié selon trois ordres (SPO, POS, OSP). `LayeredSet` : le même, en un socle partagé et deux couches de modifications ([I6.4](06-maintenance-incrementale.md#i64-architecture)). |
| `engine` | `Saturation` : le point fixe naïf sur une superposition de sources. C'est le moteur de référence. |
| `maintain` | `Maintenance` : calcul semi-naïf d'une fermeture, et sa tenue à jour quand le graphe change ([I6.5](06-maintenance-incrementale.md#i65-lalgorithme-et-pourquoi-il-est-juste)). |
| `datatype` | Types de données reconnus : forme lexicale, valeur, espace de valeurs. |
| `consistency` | Détection des contradictions. |
| `graph` | Table de termes autonome (`rusted_model::Term` ↔ entier), pour l'usage hors magasin. |
| `entail` | « S entraîne E » : fermeture de S vers E, puis recherche d'une instance de E. |
| `view` | Ce qu'une requête voit d'une fermeture : conditions de réponse, IRI absentes du graphe. |
| `semantics` | Contrôle par le modèle : les conditions sémantiques normatives, vérifiées sur une fermeture. |
| `testing`, `mutation` | Outils des tests : graphes aléatoires ; mutations (compilées seulement pour les essais). |

### Termes

```rust
pub type Term = u64;                                            // 0 : « libre » dans une recherche

pub trait Terms {
    fn kind(&self, term: Term) -> Kind;                         // Iri, Blank, Literal, Triple
    fn triple(&self, term: Term) -> Option<[Term; 3]>;          // composants d'un terme-triplet
    fn datatypes(&self, literal: Term, visit: &mut dyn FnMut(Term));  // types reconnus qui contiennent sa valeur
}
```

### Règles

```rust
pub enum Atom { Var(u8), Const(Term) }
pub struct Pattern { pub s: Atom, pub p: Atom, pub o: Atom }
pub enum Premise {
    Triple(Pattern),                                // un triplet de l'ensemble
    TripleTerm { term: u8, s: u8, p: u8, o: u8 },   // « term » est le terme-triplet <<( s p o )>>
    Appears { within: u8, term: u8 },               // « term » apparaît dans « within », à toute profondeur
    Datatype { literal: u8, datatype: u8 },         // « literal » a sa valeur dans le type reconnu « datatype »
    Iri(u8),                                        // garde de ρdf : le terme est une IRI
}
pub struct Rule { pub name: &'static str, pub body: Vec<Premise>, pub head: Vec<Pattern> }
```

`Rule::validate` vérifie qu'une règle est sûre : toute variable de la tête figure dans le corps, et les
prémisses autres que `Triple` n'**inspectent** qu'un terme déjà lié. Aucune règle ne crée donc de terme : la
fermeture ne contient que des termes présents au départ ; elle est finie, et bornée par le cube du nombre de
termes.

### Sources et point fixe

Le moteur lit une **superposition** de sources, chacune interrogeable par motif (trait `Source` : `scan`,
`contains`) :

1. les triplets explicites — dans le magasin, les index existants, lus en place ; hors magasin, un `TripleSet` ;
2. la **base** du régime : la fermeture du graphe vide, calculée une fois et partagée par tous les graphes ;
3. les triplets déduits propres au graphe.

```
déduits ← amorce (axiomes des rdf:_n du graphe, …) privée de ce qui est déjà présent
répéter
    nouveaux ← ∅
    pour chaque règle, pour chaque façon d'apparier son corps dans la superposition :
        pour chaque triplet t de sa tête : si t est absent de la superposition, l'ajouter à nouveaux
    si nouveaux = ∅ : terminé
    trier, dédoublonner, fusionner nouveaux dans déduits ; contrôler le plafond de mémoire et l'échéance
```

Pendant un tour, l'ensemble lu ne change pas : un tour calcule exactement « une application de toutes les
règles ». L'appariement d'un corps est une boucle imbriquée, prémisse après prémisse, chaque prémisse étant
une recherche par motif. Aucun état n'est gardé d'un tour à l'autre : c'est ce qui rend le moteur naïf, et
lent — chaque tour refait le travail des précédents. Un mode « triplets ordinaires » écarte toute conclusion
qui n'est pas un triplet RDF ; il ne sert qu'à la vérification ([I4.10](#i410-vérification)).

## I4.3 Régimes `rdf` et `rdfs`

### Axiomes et règles

Les tables sont celles de *RDF 1.2 Semantics* (§ 8, § 9), qui reprennent celles de RDF 1.1 et ajoutent
`rdf:reifies`, `rdfs:Proposition` et `rdf:dirLangString`.

| Règle | Si l'ensemble contient | il contient aussi | Régime |
|---|---|---|---|
| GrdfD1 | `x a y`, où un littéral `l` d'un type reconnu `d` apparaît dans `y` | `l rdf:type d` | rdf, rdfs |
| rdfD2 | `x a y` | `a rdf:type rdf:Property` | rdf, rdfs |
| rdfD2-t | `x a y`, où `<<( u b v )>>` apparaît dans `y` | `b rdf:type rdf:Property` | rdf, rdfs |
| inclusion | `x rdf:type d`, l'espace de valeurs de `d` étant inclus dans celui de `d'` | `x rdf:type d'` | rdf, rdfs |
| rdfs1 | — (pour chaque type reconnu `d`) | `d rdf:type rdfs:Datatype` | rdfs |
| rdfs2 | `a rdfs:domain x`, `y a z` | `y rdf:type x` | rdfs |
| rdfs3 | `a rdfs:range x`, `y a z` | `z rdf:type x` | rdfs |
| rdfs4a | `x a y` | `x rdf:type rdfs:Resource` | rdfs |
| rdfs4b | `x a y`, où `u` apparaît dans `y` | `u rdf:type rdfs:Resource` | rdfs |
| rdfs5 | `x rdfs:subPropertyOf y`, `y rdfs:subPropertyOf z` | `x rdfs:subPropertyOf z` | rdfs |
| rdfs6 | `x rdf:type rdf:Property` | `x rdfs:subPropertyOf x` | rdfs |
| rdfs7 | `a rdfs:subPropertyOf b`, `x a y` | `x b y` | rdfs |
| rdfs8 | `x rdf:type rdfs:Class` | `x rdfs:subClassOf rdfs:Resource` | rdfs |
| rdfs9 | `x rdfs:subClassOf y`, `z rdf:type x` | `z rdf:type y` | rdfs |
| rdfs10 | `x rdf:type rdfs:Class` | `x rdfs:subClassOf x` | rdfs |
| rdfs11 | `x rdfs:subClassOf y`, `y rdfs:subClassOf z` | `x rdfs:subClassOf z` | rdfs |
| rdfs12 | `x rdf:type rdfs:ContainerMembershipProperty` | `x rdfs:subPropertyOf rdfs:member` | rdfs |
| rdfs13 | `x rdf:type rdfs:Datatype` | `x rdfs:subClassOf rdfs:Literal` | rdfs |
| Grdfs14 | `x a y`, où `t = <<( u b v )>>` apparaît dans `y` | `t rdf:type rdfs:Proposition` | rdfs |

« Apparaît dans » s'entend à toute profondeur : un terme apparaît dans lui-même et, si c'est un
terme-triplet, dans ce qui apparaît dans ses composants. Les règles s'appliquent à des **triplets
généralisés** : un littéral ou un terme-triplet peut être sujet, un nœud anonyme prédicat
([I2.1](02-etat-de-l-art.md#i21-les-textes-qui-font-foi)). Les règles « où … apparaît dans `y` » ne regardent
que l'objet : dans un graphe RDF, un littéral ou un terme-triplet n'entre que par là.

Trois écarts de forme avec la norme, sans effet sur le résultat :

- **rdfD2-t** rend explicite ce que la norme dit par « the triple *appears in* S » : le prédicat d'un
  terme-triplet qui dénote est une propriété, puisque IT est définie sur IR × IP × IR.
- **Grdfs14** est énoncée par la norme pour tout triplet `<<( x a y )>>` *constructible* (`a` propriété, `x`
  et `y` ressources), ce qui crée de l'ordre de |termes|³ termes nouveaux. Elle n'est appliquée ici qu'aux
  termes-triplets **présents** — pour lesquels les trois prémisses sont acquises par rdfD2-t et rdfs4b. Les
  autres sont représentés par un témoin (ci-dessous) : ils ont tous exactement les mêmes propriétés que lui.
- **inclusion** traduit la condition « l'extension d'un type reconnu est son espace de valeurs » quand
  plusieurs types reconnus s'emboîtent (`xsd:int` dans `xsd:integer`). Elle est sans objet pour les trois
  types de base, deux à deux disjoints : la table de `rdfs` n'en contient alors aucune.

### Témoins

Un témoin est un terme interne, jamais rendu, qui tient la place d'une infinité de ressources dont toute
interprétation affirme l'existence et que le graphe ne nomme pas.

| Témoin | Amorce | Tient lieu de | Fondement |
|---|---|---|---|
| un par type reconnu `d` | `w rdf:type d` | toutes les valeurs de `d` que le graphe ne nomme pas | rdfD1a |
| propriété d'appartenance | les axiomes d'un `rdf:_n` (`rdf:type rdf:Property` ; sous RDFS : `rdf:type rdfs:ContainerMembershipProperty`, `rdfs:domain rdfs:Resource`, `rdfs:range rdfs:Resource`) | tous les `rdf:_n` absents du graphe | axiomes ; étape 3 de la procédure |
| proposition | `w rdf:type rdfs:Proposition` | tous les triplets constructibles absents du graphe | rdfs14a |
| ressource | `w rdf:type rdfs:Resource` | toutes les IRI absentes du graphe | rdfs4 appliquée à E |

Chaque `rdf:_n` **présent** dans le graphe (à toute place, à toute profondeur) reçoit ses propres axiomes.
La norme prend `rdf:_1` pour témoin ; un terme interne distinct évite de confondre le témoin avec un
`rdf:_1` dont le graphe dirait autre chose.

### Pourquoi les témoins suffisent

Soit `c` un terme **absent** de l'ensemble de départ, introduit avec ses seuls axiomes de terme (comme le
fait la procédure de la norme pour les termes de E). Deux propriétés, qui se lisent sur la table :

- **(P1) Sujet seulement.** Tout triplet déduit où `c` apparaît a `c` pour sujet, et jamais pour prédicat.
  *Par récurrence sur la dérivation* : c'est vrai des axiomes de terme ; et pour chaque règle, si la
  conclusion contient `c`, les prémisses qui contiennent `c` l'ont pour sujet, ce qui place `c` en sujet de
  la conclusion. (Seule rdfs7 produit un prédicat variable, `b`, tiré d'un triplet `a rdfs:subPropertyOf b` :
  `b = c` y obligerait `a = c`, donc un triplet de prédicat `c` déjà présent.)
- **(P2) Conservation.** Ajouter `c` et ses axiomes n'ajoute aucun triplet sans `c`. *Car* il existe toujours
  un terme `u` déjà présent qui possède les axiomes de `c` (toute ressource pour une IRI, un `rdf:_n` ou le
  témoin pour un `rdf:_n`, etc.) ; remplacer `c` par `u` transforme toute dérivation en une dérivation dans
  l'ensemble de départ, les règles étant des clauses de Horn sans autre constante que le vocabulaire.

Conséquences :

- deux termes absents de même nature ont, au renommage près, les mêmes triplets : ceux du **témoin** ;
- un triplet contient au plus un terme absent (il serait deux fois sujet) ;
- un littéral ou un terme-triplet absent du graphe ne figure dans aucun triplet **bien formé** déduit : il
  n'y serait que sujet. Un motif de requête qui le mentionne n'a donc pas de solution, comme sous
  l'appariement simple.

### Cohérence

Avec les types reconnus de base (`xsd:string`, `rdf:langString`, `rdf:dirLangString`), dont les espaces de
valeurs sont infinis et deux à deux disjoints, un graphe est incohérent exactement dans trois cas :

- **(K1)** il contient un littéral `xsd:string` mal formé : une chaîne comportant U+0000, U+FFFE ou U+FFFF,
  seuls points de code hors de la production `Char` de XML 1.1 (*RDF 1.2 Semantics*, § 7.1) ;
- **(K2)** la fermeture range un même terme — témoins compris — dans deux types reconnus : `x rdf:type d` et
  `x rdf:type d'`, `d ≠ d'`. Un littéral d'un type reconnu est rangé dans son type par GrdfD1 ; le cas
  « littéral dont la valeur n'est pas dans le type » est donc couvert ;
- **(K3)** la fermeture range un **type reconnu** parmi les valeurs d'un type reconnu : `d rdf:type d'`.
  L'IRI d'un type reconnu désigne ce type de données lui-même, qui n'est ni une chaîne ni un couple (chaîne,
  langue). C'est ce qui rend incohérent, par exemple, `rdf:type rdfs:range xsd:string`.

Les témoins de types font détecter les contradictions de schéma : `xsd:string rdfs:subClassOf
rdf:langString` range le témoin des chaînes dans les deux types.

*Réciproquement*, sans K1, K2 ni K3 la fermeture décrit un modèle ([I4.10](#i410-vérification)) : le graphe
est cohérent.

### Procédure

Fermeture d'un graphe G sous `rdf` ou `rdfs` :

1. **Inspection** : un parcours de G relève, pour chaque terme distinct, à toute profondeur : les `rdf:_n`
   (leurs axiomes rejoignent l'amorce), les littéraux mal formés (K1).
2. **Amorce** : axiomes du régime (sans `rdf:_n`), axiomes des `rdf:_n` de G, amorces des témoins.
3. **Point fixe** avec les règles du régime.
4. **Contrôle** K2.

Elle correspond, étape pour étape, à la « fermeture généralisée de S vers E » de la norme
([I2.1](02-etat-de-l-art.md#i21-les-textes-qui-font-foi)), où les termes de E sont remplacés par les témoins
— ce qui permet de la calculer **une fois par graphe**, quelle que soit la requête.

## I4.4 Régime `rhodf`

La table 1 de l'article ([I2.3](02-etat-de-l-art.md#i23-ρdf)), règles 2 à 7, telle quelle : un triplet y a
une IRI pour prédicat (gardes `Iri`), un sujet quelconque ; la règle 6c fournit cinq triplets sans prémisse
(`p rdfs:subPropertyOf p` pour chacun des cinq mots) ; il n'y a ni autre axiome, ni témoin, ni type de
données, ni contradiction possible. Les termes-triplets y sont des termes opaques.

### Quand `rhodf` et `rdfs` répondent pareil

Soit G un graphe **cohérent**, **sans terme-triplet**, où les IRI réservées — espaces `rdf:` et `rdfs:`,
types reconnus — n'apparaissent que **comme prédicats**, et seulement les cinq mots de ρdf. Appelons *pur*
un triplet bien formé dont le sujet et l'objet sont des termes de G et dont le prédicat est une IRI de G ou
l'un des cinq mots. Alors :

> les triplets purs de la fermeture `rdfs` de G sont exactement les triplets purs de sa fermeture `rhodf`.

*Dans un sens* : chaque règle de la table 1 est une inférence RDFS valide (les règles 5 se dérivent en
triplets généralisés par rdfs7 puis rdfs2 ou rdfs3 ; les règles 6 et 7 par les domaines et co-domaines
axiomatiques puis rdfs6 et rdfs10).

*Dans l'autre* : sous l'hypothèse, aucun triplet de G n'a de sujet ni d'objet réservé. On vérifie alors,
règle par règle, qu'une conclusion pure ne peut venir que de prémisses pures ou de l'un des passages
suivants, que la table 1 couvre : rdfD2 puis rdfs6, ou les domaines et co-domaines axiomatiques de
`rdfs:subPropertyOf`, `rdfs:domain`, `rdfs:range` puis rdfs6 (règles 6) ; les co-domaines axiomatiques de
`rdf:type`, `rdfs:domain`, `rdfs:range`, `rdfs:subClassOf` puis rdfs10 (règles 7) ; un prédicat anonyme
intermédiaire (règles 5). Les autres passages par le vocabulaire réservé — `rdfs:Resource`, les axiomes des
conteneurs, les types de données, les témoins — n'ont de conclusion que réservée, parce qu'aucun triplet ne
relie un terme réservé à un terme de G autrement que par `rdf:type`, `rdfs:subClassOf rdfs:Resource` et
leurs symétriques réflexifs.

Cette justification n'est pas une preuve formelle ; c'est le test CA-INF-05 qui fait foi, sur des graphes
aléatoires respectant l'hypothèse. Hors de l'hypothèse les deux régimes diffèrent, et c'est voulu : les deux
contre-exemples de [I2.3](02-etat-de-l-art.md#i23-ρdf) sont des tests.

## I4.5 Types de données

Le module `datatype` connaît, pour chaque type qu'il sait reconnaître : la validité d'une forme lexicale, la
**valeur** qu'elle désigne (sous une forme canonique comparable), et l'appartenance d'une valeur à un espace
de valeurs.

| Famille | Types | Valeur | Forme canonique rendue (régime `d`) |
|---|---|---|---|
| chaînes | `xsd:string` | la chaîne | littéral simple |
| chaînes avec langue | `rdf:langString`, `rdf:dirLangString` | (chaîne, langue en minuscules[, direction]) | lui-même |
| décimaux | `xsd:decimal`, `xsd:integer`, `xsd:long`, `xsd:int`, `xsd:short`, `xsd:byte`, `xsd:nonNegativeInteger`, `xsd:positiveInteger`, `xsd:nonPositiveInteger`, `xsd:negativeInteger`, `xsd:unsignedLong`, `xsd:unsignedInt`, `xsd:unsignedShort`, `xsd:unsignedByte` | le nombre, exact, sans limite de taille | forme canonique XSD 1.1 ; type `xsd:integer` si la valeur est entière (`"10"`), `xsd:decimal` sinon (`"2.5"`) |
| flottants | `xsd:float` | la valeur IEEE simple précision ; +0 ≠ −0 ; NaN égal à lui-même | `xsd:float` (`"1.0E0"`) |
| doubles | `xsd:double` | la valeur IEEE double précision ; idem | `xsd:double` (`"1.0E0"`) |
| booléens | `xsd:boolean` | vrai, faux | `xsd:boolean` (`"true"`, `"false"`) |
| JSON | `rdf:JSON` | la valeur JSON : objets sans ordre, tableaux ordonnés, nombres comme doubles | — |
| XML | `rdf:XMLLiteral` | le contenu, s'il est bien formé, en forme canonique exclusive | — |

Le littéral canonique d'une valeur ne dépend que d'elle : c'est ce que *Entailment Regimes* (§ 5.1) appelle
une application canonique vers les types. Rendre les entiers en `xsd:integer` plutôt qu'en `xsd:decimal`,
type primitif que la norme cite en exemple, accorde les réponses avec l'écriture habituelle des entiers.

- Les espaces de valeurs des familles sont **disjoints** (XSD 1.1 distingue le 2 décimal du 2 flottant). Dans
  la famille des décimaux, l'espace d'un type est une partie de celui de `xsd:decimal`, définie par
  « entier » et un intervalle.
- Un type **non reconnu** n'a pas de sémantique : ses littéraux sont des noms opaques, deux littéraux sont le
  même terme s'ils ont même forme lexicale et même type.
- `rdf:JSON` et `rdf:XMLLiteral` ne sont reconnus que par le test « S entraîne E », quand l'appelant les
  nomme. Le **régime `d`** de SPARQL reconnaît les six premières familles : c'est sa table de types
  (*datatype map*), que la norme demande de publier.

Quand des types au-delà des trois de base sont reconnus :

- **(D1) identité** : deux littéraux de même valeur sont un seul terme — celui de la valeur ;
- **(D2) typage** : une valeur est rangée dans chaque type reconnu dont l'espace la contient (`"10"^^xsd:int`
  est de type `xsd:int`, `xsd:integer`, `xsd:decimal`… s'ils sont reconnus) ; et tout terme rangé dans un
  type l'est dans les types reconnus qui le contiennent (règle « inclusion ») ;
- **(D3) témoins** : un témoin par type reconnu ;
- **(D4) contradictions** : littéral mal formé ; valeur rangée dans un type dont l'espace ne la contient
  pas ; terme rangé dans deux types d'espaces disjoints ; type reconnu rangé parmi des valeurs.

D1 à D4 sont **corrects**. Ils ne sont **pas complets** : la norme le dit impossible en général. Ne sont pas
faits, notamment, les raisonnements par cas sur un espace fini (`xsd:boolean`), ni la détection d'une
inclusion de classes impossible entre deux types qui se recouvrent (`xsd:decimal rdfs:subClassOf
xsd:integer`).

## I4.6 « S entraîne E »

```rust
pub fn entails(premises: &[Triple], conclusion: &[Triple], regime: Regime, recognized: &Recognized) -> Verdict;
pub enum Verdict { Entailed, NotEntailed, Inconsistent(String) }
```

1. Les termes des deux graphes sont rangés dans une même table ; les littéraux des types reconnus y sont
   remplacés par leur valeur (D1). Un littéral mal formé de S rend S incohérent ; un littéral mal formé de E
   rend E impossible à satisfaire.
2. Fermeture de S **vers E**, selon la procédure de la norme : axiomes ; axiomes des `rdf:_n` de S **et de
   E** ; témoins ; `c rdf:type rdfs:Resource` pour chaque IRI `c` de E (sous RDFS) ; `l rdf:type d` pour
   chaque littéral bien formé de E ; point fixe ; puis Grdfs14 pour les termes-triplets de E. Sous le régime
   `simple`, la fermeture est S.
3. Contradictions (K1 à K3, D4) : si S est incohérent, il entraîne tout.
4. Recherche d'une **instance** de E dans la fermeture : une affectation des nœuds anonymes de E — y compris
   ceux qui figurent dans des termes-triplets — à des termes de la fermeture, telle que chaque triplet de E
   y figure. Recherche par retour arrière, le triplet le plus contraint d'abord.

Deux points où la procédure de la norme est suivie de plus près que sa lettre :

- La norme range d'office dans `rdfs:Resource` tout terme de E. Pour un **terme-triplet** que S ne
  mentionne pas, ce serait affirmer qu'il dénote ; or il ne dénote que si son prédicat est une propriété. Il
  n'est donc rangé parmi les propositions (et, de là, les ressources) que si la fermeture établit que son
  prédicat est une propriété et que son sujet et son objet sont des ressources — les prémisses de Grdfs14.
- Un **littéral d'un type non reconnu** que seule E mentionne n'est pas supposé dénoter : l'application IL
  est partielle. Aucun triplet qui le contient n'est entraîné.

Limite connue : pour un terme-triplet de E qui contient un nœud anonyme et qui n'a pas d'instance parmi les
termes-triplets de la fermeture, l'instance est cherchée en vain, alors que la norme la construirait
(EF-INF-LIM-01).

Ce chemin n'emploie pas le témoin des ressources ni celui des `rdf:_n` pour les termes de E : il suit la
procédure de la norme avec ces termes eux-mêmes. Il sert de **référence** au chemin de SPARQL (I4.7), qui
emploie les témoins : les deux doivent s'accorder sur tout triplet ([I4.10](#i410-vérification)).

## I4.7 Jonction avec SPARQL

### La vue d'un graphe actif

Le module `entailment` de `rusted-sparql` tient, pour chaque graphe actif rencontré par une requête — le
graphe par défaut, fusion éventuelle de plusieurs graphes, ou un graphe nommé —, une **vue** :

```
vue(graphe actif) = { fermeture : Arc<Closure>,          // partageable entre requêtes
                      liaison   : termes privés ↔ identifiants de la requête }
```

Une `Closure` contient les triplets déduits propres au graphe (`TripleSet`), une référence à la **base** du
régime, la liste des triplets de la base déjà explicites dans le graphe (pour ne pas les rendre deux fois) et
le verdict de cohérence. Les vues d'une requête (`Views`) sont créées avant sa planification : l'optimiseur y
lit le nombre de triplets déduits, sans quoi un motif dont toutes les réponses sont déduites passerait pour
vide et fausserait l'ordre des jointures. Une évaluation calcule chaque fermeture **au plus une fois** : un
calcul qui échoue — échéance, plafond de mémoire — n'est pas retenté, l'optimiseur compte alors zéro triplet
déduit et l'évaluation rend l'erreur ; la vue d'un graphe incohérent est gardée, et c'est à chaque accès que
la requête est refusée.

**Termes privés.** Le calcul a besoin de termes que le dictionnaire du magasin peut ne pas contenir : le
vocabulaire RDFS, les témoins. Les y écrire violerait CI-C3. Ils reçoivent donc des identifiants **privés à
la fermeture**, pris dans la plage que le stockage réserve aux identifiants locaux (aucun identifiant du
magasin ne s'y trouve). À sa première utilisation par une requête, la fermeture est **liée** : chaque IRI
de sa théorie est traduite dans le dictionnaire de la requête, dans les deux sens, là où les deux noms
diffèrent. À l'entrée d'une recherche, une IRI locale à la requête qui n'a pas de correspondant est, par
construction, absente de la fermeture.

**Le dictionnaire bouge pendant qu'on raisonne.** Il ne fait que croître, mais sans prévenir : une
transaction y publie les termes qu'elle nomme dès qu'elle consulte son état de travail — qu'elle soit
ensuite validée, refusée ou abandonnée —, et pendant que des requêtes s'exécutent. Une même IRI du
vocabulaire peut donc porter trois noms : l'identifiant privé d'une fermeture calculée avant son entrée au
dictionnaire ; son identifiant du magasin dans une fermeture calculée après ; l'identifiant local d'une
requête qui l'a nommée avant, et qui garde ce nom jusqu'à sa fin. Trois règles tiennent l'ensemble :

- une théorie nomme chaque IRI **une seule fois**, à sa première rencontre, et retient pour chacune si le
  dictionnaire la connaissait (identifiant du magasin) ou non (identifiant privé) ;
- la liaison tient compte du nom que la requête donne à **chaque** IRI de la théorie, privée ou non : une
  fermeture calculée avant l'entrée d'une IRI au dictionnaire sert ainsi une requête qui la connaît sous
  son identifiant du magasin, et une fermeture calculée après, une requête qui la connaît sous un
  identifiant local (pour ce second cas, seul le dictionnaire local de la requête est consulté :
  `TermDict::local_iri`) ;
- la base d'un régime n'est réemployée pour un nouveau calcul que si aucune de ses IRI privées n'est entrée
  depuis au dictionnaire : les triplets explicites pourraient l'employer sous son identifiant du magasin.

Les triplets explicites, eux, n'ont pas à être traduits : un état n'emploie que des termes entrés au
dictionnaire avant sa publication, et une requête ne donne de nom local qu'à un terme absent du
dictionnaire après qu'elle a pris son instantané ; l'état qu'elle lit ne contient donc aucun terme qu'elle
connaisse sous un nom local.

### Recherche d'un motif

`Evaluator::scan(graphe, s, p, o)`, sous inférence :

1. **triplets explicites** : le parcours d'index d'aujourd'hui, inchangé ;
2. **triplets déduits** de la vue (base, puis propres), filtrés :
   - **bien formés** : sujet IRI ou nœud anonyme, prédicat IRI ;
   - **sans témoin** à une position libre du motif ;
3. si le sujet est une IRI **écrite dans le motif** et absente du graphe — même connue du dictionnaire,
   parce qu'elle sert dans un autre graphe — : elle est remplacée par le témoin des ressources (ou des
   `rdf:_n` si c'en est un), le motif est recherché parmi les déduits, et le témoin est remplacé en retour
   par l'IRI. D'après (P1), seul un sujet absent peut donner des solutions. L'absence se lit dans la
   fermeture : sous RDFS, tout terme du graphe y est rangé dans `rdfs:Resource`.

Une variable déjà liée — par un autre motif, par `VALUES`, par `BIND` — n'est pas un terme écrit : si sa
valeur est absente du graphe, le motif n'a pas de solution (condition C2).

Les ensembles 1 et 2 sont disjoints par construction ; un triplet n'est donc rendu qu'une fois
(EF-INF-REP-06).

**Pourquoi ce sont les réponses de la norme.** La condition C1 demande des triplets entraînés par le graphe
dont les nœuds anonymes sont pris pour des constantes : c'est ainsi que la fermeture est calculée, les nœuds
anonymes du graphe n'y étant jamais renommés ni fusionnés. La condition C2 demande que toute variable soit
liée à un terme du graphe ou du vocabulaire du régime privé des `rdf:_n` : les termes d'une fermeture sont
ceux du graphe, ceux des axiomes — tous dans le vocabulaire —, les `rdf:_n` du graphe, et les témoins ;
écarter les témoins aux positions libres réalise donc exactement C2. Un nœud anonyme de la requête est une
variable du plan : il subit le même filtre, et la multiplicité d'une solution est le nombre de ses
affectations, comme le demande la norme.

### Ce qui lit le graphe, et comment

| Lecteur | Sous inférence |
|---|---|
| Motif de triplet d'un motif de base | vue |
| Chemin réduit à une propriété (`p`), inverse (`^p`), séquence (`p/q`) | vue : l'analyseur les traduit en motifs de triplets, comme le prescrit l'algèbre de SPARQL |
| Chemins `*`, `+`, `?`, alternative, ensemble nié — et tout ce qu'ils contiennent | triplets explicites |
| `GRAPH ?g { … }` | une vue par graphe nommé du jeu de données |
| `DESCRIBE` : clause `WHERE` | comme ci-dessus |
| `DESCRIBE` : triplets de la description | triplets explicites |
| Estimations du planificateur | triplets explicites, plus le nombre de triplets déduits de la vue — exact sous une fermeture, estimé sous le moteur arrière ([I8.4](08-chainage-arriere.md#estimations-du-planificateur)) |
| `COPY`, `MOVE`, `ADD`, `dump`, Graph Store | triplets explicites |

### Régime `d`

Sous `d`, deux littéraux de même valeur sont un même terme, et les réponses rendent la forme canonique.
Les triplets explicites ne peuvent donc pas être lus tels quels : la fermeture **recopie** le graphe en
mémoire, littéraux remplacés par leur forme canonique, et la vue ne lit que la mémoire. Les littéraux écrits
dans les motifs de la requête sont ramenés à leur forme canonique par le planificateur. Les formes
canoniques absentes du dictionnaire sont des termes locaux à la requête : cette fermeture n'est donc pas
partagée entre requêtes (EF-INF-LIM-05).

Ce qui lit les triplets explicites les lit tels qu'ils sont écrits : les chemins `*`, `+`, `?`, `|`, `!`, la
description rendue par `DESCRIBE`, et les gabarits des mises à jour. Sous `d`, un `DELETE` dont le gabarit
emploie un littéral lié par la clause `WHERE` vise donc sa forme canonique : il ne retire pas un triplet où ce
littéral est écrit autrement (`"01"^^xsd:integer`).

### Mises à jour

La clause `WHERE` d'un `INSERT`/`DELETE` s'évalue sur l'état de travail de la transaction, par le même
`Evaluator` : elle voit les triplets déduits (EF-INF-MAJ-03). Cet état change d'une opération à la suivante ;
sous le moteur de référence, ses fermetures sont donc calculées pour l'opération et abandonnées avec elle.
Sous le moteur incrémental, elles sont prises au dépôt et mises à jour, pour l'opération, par ce que la
transaction a écrit jusque-là, sans y être déposées ([I6.4](06-maintenance-incrementale.md#i64-architecture),
« Mises à jour »). Les gabarits `INSERT` et `DELETE` portent sur les triplets explicites.

## I4.8 Cache, mémoire, concurrence

- **Clé** : (liste triée des graphes fusionnés, régime). **Validité** : une fermeture vaut pour **un état**
  du magasin, que désigne son numéro (`Snapshot::version` : un de plus à chaque transaction validée) ; le
  dépôt (dans `rusted-store`) ne la sert qu'à une requête qui lit cet état-là. Aucune fermeture périmée ne
  peut donc être servie, quel que soit le chemin d'écriture. Sous le moteur de référence, le dépôt se vide à
  chaque validation. Sous le moteur incrémental, il garde ses fermetures et tient le journal de ce que les
  transactions changent, de quoi les mettre à jour : [I6.4](06-maintenance-incrementale.md#i64-architecture),
  qui décrit aussi ce que `rusted-storage` y a gagné — numéros d'état, observateur des validations. La
  version simple n'y avait ajouté que deux méthodes d'accès : `Snapshot::shared_state` et
  `TermDict::local_iri`, le nom local qu'une requête a donné à une IRI (I4.7).
- **Budget** : un compteur par magasin (`--entailment-memory`, 1 Gio par défaut) ; chaque fermeture y impute
  ses octets (72 par triplet déduit) pendant sa construction et les rend à sa destruction — deux fermetures
  successives d'un même graphe n'imputant qu'une fois ce qu'elles partagent (I6.4, « Ensembles en couches »). En cas de
  dépassement, le dépôt est vidé une fois ; si cela ne suffit pas, la requête échoue
  (`EvalError::EntailmentMemory`). La mémoire transitoire du calcul (tampon des nouveaux triplets d'un tour,
  ensemble des termes inspectés) est imputée au même compteur.
- **Échéance** : le calcul consulte l'échéance de la requête ; interrompu, il ne laisse rien dans le dépôt.
- **Concurrence** : calcul dans le fil de la requête, hors de tout verrou ; le dépôt n'est verrouillé que le
  temps d'y lire ou d'y déposer une référence. Deux requêtes peuvent calculer la même fermeture ; la
  première déposée est gardée. Un écrivain peut, pendant ce temps, faire entrer au dictionnaire du
  vocabulaire que la requête ou la fermeture ont déjà nommé autrement : les réponses n'en dépendent pas
  (I4.7, « Le dictionnaire bouge pendant qu'on raisonne »).
- **Mode disque** : une lecture en échec arme le verrou d'erreur du stockage, que la façade consulte en fin
  de requête comme aujourd'hui.

## I4.9 Façade, ligne de commande, serveur

```rust
pub enum Entailment { Simple, Rdf, Rdfs, RhoDf, D }            // rusted_store::Entailment
pub enum OnInconsistent { Refuse, Ignore }

StoreOptions  { entailment: Entailment,                         // défaut : Simple
                entailment_memory: u64,                         // défaut : 1 Gio
                entailment_inconsistent: OnInconsistent,        // défaut : Refuse
                entailment_engine: EntailmentEngine, … }        // Incremental (défaut ; I6.4), Reference, Backward (I8.4)
QueryOptions  { entailment: Option<Entailment>,                 // None : celui du magasin
                entailment_inconsistent: Option<OnInconsistent>, … }
UpdateOptions { entailment: Option<Entailment>, entailment_inconsistent: Option<OnInconsistent>, … }

Store::check_consistency(&graph, entailment) -> Result<Option<String>, Error>   // Some : la contradiction
Store::dump_entailed(out, format, graph, entailment) -> Result<(), Error>
Store::entailment_stats() -> Vec<EntailmentStats>               // triplets déduits, tours, durée, mémoire,
                                                                //   mises à jour, état courant ou non
Store::entailment_memory() -> (u64, u64)                        // octets imputés, plafond
Store::entailment_activity() -> EntailmentActivity              // calculs complets, mises à jour, replis
rusted_store::inference::entails(premises, conclusion, regime, &recognized) -> Verdict
```

| Commande | Effet |
|---|---|
| `rusted query --entailment rdfs …`, `rusted update --entailment rdfs …` | régime de la requête ; `--entailment-stats` affiche le coût de l'inférence |
| `rusted serve --entailment rdfs [--entailment-memory 2G] [--entailment-inconsistent ignore]` | régime par défaut du service |
| `rusted … --entailment-engine incremental\|reference\|backward` | moteur d'inférence : tenue à jour des triplets déduits (par défaut), recalcul après chaque écriture, ou aucun triplet déduit gardé — des preuves à la demande ([I8](08-chainage-arriere.md)) |
| `rusted dump --entailment rdfs …` | export des triplets explicites et déduits |
| `rusted entail [--regime rdfs] [--recognize IRI]… PRÉMISSES CONCLUSION` | « S entraîne E » entre deux fichiers |
| `rusted entail --location RÉP --entailment rdfs --check [--graph IRI]` | cohérence d'un graphe du magasin |
| `rusted help entailment` | présentation des régimes et des options |

Codes de retour de `rusted entail` : 0 — entraîné, ou cohérent ; 3 — non entraîné ; 4 — incohérent ; 1 et 2,
comme pour les autres commandes, échec et mauvais usage.

Protocole HTTP : paramètre `entailment=simple|rdf|rdfs|rhodf|d` (ou l'IRI du régime) sur les requêtes et les
mises à jour ; une requête refusée pour incohérence répond 500 avec le message (c'est la faute
`QueryRequestRefused` du protocole) ; le dépassement du plafond de mémoire répond 503. La description de
service annonce le régime par défaut (`sd:defaultEntailmentRegime`).

## I4.10 Vérification

Correspondance avec [I3.7](03-contraintes-techniques.md#i37-vérification) ; résultats en
[I5.5](05-planification.md#i55-mesures).

**Contrôle par le modèle (CI-V2).** Le module `semantics` prend une fermeture C et vérifie, sans connaître
les règles, les conditions normatives de *RDF 1.2 Semantics* sur la structure « univers = termes de C,
IEXT(p) = couples (s, o) tels que `s p o` ∈ C » :

| Condition normative | Vérification sur C |
|---|---|
| un triplet vrai a son prédicat dans IP ; IP = extension de `rdf:Property` | tout prédicat `p` de C, et de tout terme-triplet de C, a `p rdf:type rdf:Property` |
| ICEXT(`rdfs:Resource`) = IR | tout terme `x` de C, à toute profondeur, a `x rdf:type rdfs:Resource` |
| extension d'un type reconnu = son espace de valeurs | une valeur est rangée exactement dans les types qui la contiennent ; le témoin est dans son type ; aucun autre terme dans deux types disjoints ; aucun type reconnu parmi des valeurs ; `d rdf:type rdfs:Datatype` |
| domaine, co-domaine | `x rdfs:domain y`, `u x v` ⟹ `u rdf:type y` ; de même pour l'objet |
| `rdfs:subPropertyOf` transitive, réflexive sur IP, entre propriétés, inclusion des extensions | les quatre, à la lettre |
| toute classe est sous-classe de `rdfs:Resource` | `x rdf:type rdfs:Class` ⟹ `x rdfs:subClassOf rdfs:Resource` |
| `rdfs:subClassOf` transitive, réflexive sur IC, entre classes, inclusion des extensions | les quatre |
| propriétés d'appartenance, types de données | ⟹ `x rdfs:subPropertyOf rdfs:member` ; ⟹ `x rdfs:subClassOf rdfs:Literal` |
| toute dénotation de terme-triplet est une proposition | tout terme-triplet `t` de C, et le témoin, a `t rdf:type rdfs:Proposition` |
| triplets axiomatiques des `rdf:_n` | présents, pour les `rdf:_n` de C et le témoin |

Si toutes tiennent et que C est sans contradiction, C décrit une interprétation RDFS de G — on complète
l'univers par les valeurs, les `rdf:_n`, les IRI et les propositions non nommés, copies des témoins — qui ne
rend vrai aucun triplet hors de C. Tout ce que G entraîne est donc dans C : **la fermeture est complète**
pour ce graphe. Le contrôle est exécuté sur les graphes des tests du W3C et sur des graphes aléatoires ; et
retirer n'importe laquelle des dix-sept règles de la table `rdfs` le fait échouer.

**Triplets axiomatiques.** Les tables d'axiomes sont recopiées de la norme une seconde fois, dans les tests,
sous forme de texte Turtle : chaque triplet doit être entraîné par le graphe vide, et la table ne doit en
compter ni plus ni moins.

**Second calcul (CI-V3).** Les tables de règles sont traduites mécaniquement en mises à jour `INSERT { tête }
WHERE { corps }`, exécutées en boucle par le moteur SPARQL existant, sans inférence, sur un magasin où
l'amorce a été insérée, jusqu'à ce qu'un tour n'ajoute rien. Un magasin ne stocke que des triplets
ordinaires ; c'est donc dans le mode « triplets ordinaires » du moteur de règles que sa fermeture doit
**égaler** celle du magasin, sur tout graphe. Ce test confronte deux moteurs d'appariement indépendants sur
une même table ; il ne dit rien de la table elle-même, que jugent le contrôle par le modèle et les suites du
W3C.

**Moteur de requêtes contre procédure de la norme.** Sur des graphes aléatoires : `SELECT ?s ?p ?o` sous
chaque régime rend exactement la partie visible de la fermeture calculée hors du magasin, chaque triplet une
fois ; un graphe est refusé par l'un exactement quand l'autre le dit incohérent ; et `ASK { s p o }`, pour
des triplets tirés avec des IRI et des `rdf:_n` absents du graphe, répond comme `entails` — les témoins d'un
côté, les termes eux-mêmes de l'autre.

**Propriétés.** Idempotence, monotonie, indépendance à l'ordre des triplets et au nom des nœuds anonymes ;
`rdf` ⊆ `rdfs` ; `rhodf` face à `rdfs` (I4.4).

**Vie du dictionnaire.** Les contrôles qui précèdent comparent des fermetures et des réponses sur des
magasins dont le dictionnaire ne bouge pas entre le calcul et la requête. Trois essais le font bouger. Dans
`crates/rusted-sparql/tests/entailment.rs`, un dépôt de fermetures instrumenté fait intervenir un écrivain à
un instant choisi du calcul — transaction validée, transaction abandonnée, transaction abandonnée puis autre
requête sur le même état —, sous les trois régimes dont les fermetures passent par le dépôt, et les
réponses doivent être celles de la requête laissée seule. Un scénario
fait écrire le vocabulaire RDFS, terme après terme, par un fil pendant que trois autres interrogent, sous
les quatre régimes et dans les deux modes de stockage. Un autre fait écrire ce vocabulaire par une mise à
jour qui raisonne ensuite avec lui : en une requête, opération par opération, puis refusée à sa dernière
opération, avec chaque fois le même résultat qu'un magasin où ces triplets auraient été chargés d'emblée.

**Mutations.** `crates/rusted-inference/src/mutation.rs` tient un catalogue d'altérations : des tables
(règle retirée, prémisse retirée, tête tronquée ou inversée, constante remplacée par sa voisine, amorce
retirée — pour chaque règle et chaque triplet d'amorce de chaque régime) et du code (filtres de la vue,
contrôles de cohérence, fermeture vers la conclusion, traduction des termes privés, dépôt…). Elles ne sont
compilées que sous la fonctionnalité `mutation`, réservée aux essais ; `scripts/inference-mutations.sh`
rejoue les tests sous chacune et signale celles qu'aucun test ne fait échouer.

## I4.11 Évolutions prévues

| Évolution | Point d'appui dans cette version |
|---|---|
| **Matérialisation incrémentale** | Le moteur lit une superposition de sources : la fermeture peut devenir un index persistant ; la maintenance remplace le recalcul. **Réalisé pour la mémoire** ([I6](06-maintenance-incrementale.md)) : semi-naïve à l'ajout ; au retrait, l'algorithme arrière/avant — ni DRed ni comptage, pour les raisons données en I6.3. La version simple reste la référence des tests. L'index persistant reste à faire. |
| **Chaînage arrière** | La vue est interrogée motif par motif : elle peut répondre par recherche de preuves au lieu de lire une fermeture. **Réalisé** ([I8](08-chainage-arriere.md)) : un troisième moteur, au choix de l'exploitant ; la vue y gagne une couche qui prouve à la demande, sur les mêmes règles ; il ne reste d'un graphe qu'un relevé — ses `rdf:_n`, son verdict de cohérence —, dressé sans fermeture. |
| **Réécriture de requêtes préparées et de requêtes nommées** | La jonction est au niveau du motif de base : une réécriture remplace un `Step::Triple` par une union de motifs d'après le schéma fermé. Une requête préparée (`prepare_query`) la reçoit à la préparation ; les requêtes nommées, enregistrées dans le magasin, sont une fonction nouvelle. Invalidation quand le schéma change. |
| **Datalog, règles `CONSTRUCT`** | `Rule` est déjà un type de données ; un analyseur produit des `Rule`. Les règles `CONSTRUCT` dont le corps est un motif de base se ramènent à des `Rule` ; les autres seront évaluées par le moteur SPARQL dans la boucle de point fixe. La stratification (négation) est à prévoir. |
| **OWL 2 RL** | Table de règles ; prémisses sur listes (`Premise` à étendre) ; conclusions « faux » (le module `consistency` devient une famille de règles). |
| **OWL 2 QL, EL** | QL : réécriture, existentiels — le point d'appui est celui de la réécriture. EL : saturation de classes propre, derrière la même vue. |
| **SWRL** | Atomes prédéfinis dans `Premise`. |
| **Partage de schéma entre graphes** | La clé de fermeture est déjà une liste de graphes. |
