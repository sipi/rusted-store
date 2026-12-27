# I4. Inférence RDFS — architecture et spécifications techniques

> Chantier « inférence », document 4/5. Comment la version simple est construite, et pourquoi elle est
> correcte et complète. Les exigences sont en [I1](01-specifications-fonctionnelles.md), les textes de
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
| `rule` | Types de données des règles : `Rule { name, body, head }`, `Pattern`, `Atom`, `Builtin`. |
| `regime` | Les tables : `Regime::{Simple, Rdf, Rdfs, RhoDf}` et l'option « types reconnus » ; axiomes, règles, témoins. |
| `index` | `TripleSet` : ensemble de triplets en mémoire, trié selon trois ordres (SPO, POS, OSP). |
| `engine` | `saturate` : le point fixe naïf sur une superposition de sources. |
| `datatype` | Types de données reconnus : forme lexicale, valeur, espace de valeurs. |
| `consistency` | Détection des contradictions. |
| `graph` | Table de termes autonome (`rusted_model::Term` ↔ entier), pour l'usage hors magasin. |
| `entail` | « S entraîne E » : fermeture de S vers E, puis recherche d'une instance de E. |
| `semantics` | Contrôle par le modèle : les conditions sémantiques normatives, vérifiées sur une fermeture. |

### Termes

```rust
pub type Term = u64;

pub trait Terms {
    fn kind(&self, term: Term) -> Kind;                        // Iri, Blank, Literal, Triple
    fn triple(&self, term: Term) -> Option<[Term; 3]>;         // composants d'un terme-triplet
    fn datatype(&self, term: Term) -> Option<Term>;            // IRI du type d'un littéral, s'il est reconnu
}
```

### Règles

```rust
pub enum Atom { Var(u8), Const(Term) }
pub struct Pattern { pub s: Atom, pub p: Atom, pub o: Atom }
pub enum Premise {
    Triple(Pattern),                                // un triplet de l'ensemble
    TripleTerm { term: u8, s: u8, p: u8, o: u8 },   // « term » est le terme-triplet <<( s p o )>>
    Datatype { literal: u8, datatype: u8 },         // « literal » est un littéral du type reconnu « datatype »
    Iri(u8), Subject(u8),                           // gardes de ρdf : prédicat IRI, sujet admis
}
pub struct Rule { pub name: &'static str, pub body: Vec<Premise>, pub head: Vec<Pattern> }
```

Une règle est sûre : toute variable de la tête figure dans le corps. Les prémisses `TripleTerm` et `Datatype`
ne font qu'**inspecter** un terme déjà lié : elles ne créent rien. La fermeture ne contient donc que des
termes présents au départ ; elle est finie, et bornée par le cube du nombre de termes.

### Sources et point fixe

Le moteur lit une **superposition** de sources, chacune interrogeable par motif (`scan(s?, p?, o?)`,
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
lent — chaque tour refait le travail des précédents.

## I4.3 Régimes `rdf` et `rdfs`

### Axiomes et règles

Les tables sont celles de *RDF 1.2 Semantics* (§ 8, § 9), qui reprennent celles de RDF 1.1 et ajoutent
`rdf:reifies`, `rdfs:Proposition` et `rdf:dirLangString`.

| Règle | Si l'ensemble contient | il contient aussi | Régime |
|---|---|---|---|
| GrdfD1 | un triplet où apparaît un littéral `l` d'un type reconnu `d` | `l rdf:type d` | rdf, rdfs |
| rdfD2 | `x a y` | `a rdf:type rdf:Property` | rdf, rdfs |
| rdfD2-t | un triplet où apparaît `<<( x a y )>>` | `a rdf:type rdf:Property` | rdf, rdfs |
| rdfs1 | — (pour chaque type reconnu `d`) | `d rdf:type rdfs:Datatype` | rdfs |
| rdfs2 | `a rdfs:domain x`, `y a z` | `y rdf:type x` | rdfs |
| rdfs3 | `a rdfs:range x`, `y a z` | `z rdf:type x` | rdfs |
| rdfs4 | un triplet où apparaît `x` | `x rdf:type rdfs:Resource` | rdfs |
| rdfs5 | `x rdfs:subPropertyOf y`, `y rdfs:subPropertyOf z` | `x rdfs:subPropertyOf z` | rdfs |
| rdfs6 | `x rdf:type rdf:Property` | `x rdfs:subPropertyOf x` | rdfs |
| rdfs7 | `a rdfs:subPropertyOf b`, `x a y` | `x b y` | rdfs |
| rdfs8 | `x rdf:type rdfs:Class` | `x rdfs:subClassOf rdfs:Resource` | rdfs |
| rdfs9 | `x rdfs:subClassOf y`, `z rdf:type x` | `z rdf:type y` | rdfs |
| rdfs10 | `x rdf:type rdfs:Class` | `x rdfs:subClassOf x` | rdfs |
| rdfs11 | `x rdfs:subClassOf y`, `y rdfs:subClassOf z` | `x rdfs:subClassOf z` | rdfs |
| rdfs12 | `x rdf:type rdfs:ContainerMembershipProperty` | `x rdfs:subPropertyOf rdfs:member` | rdfs |
| rdfs13 | `x rdf:type rdfs:Datatype` | `x rdfs:subClassOf rdfs:Literal` | rdfs |
| Grdfs14 | un triplet où apparaît `t = <<( x a y )>>` | `t rdf:type rdfs:Proposition` | rdfs |

« Apparaît » s'entend à toute profondeur : un composant d'un terme-triplet apparaît dans le triplet qui
contient ce terme. Les règles s'appliquent à des **triplets généralisés** : un littéral ou un terme-triplet
peut être sujet, un nœud anonyme prédicat ([I2.1](02-etat-de-l-art.md#i21-les-textes-qui-font-foi)).

Deux écarts de forme avec la norme, sans effet sur le résultat :

- **rdfD2-t** rend explicite ce que la norme dit par « the triple *appears in* S » : le prédicat d'un
  terme-triplet qui dénote est une propriété, puisque IT est définie sur IR × IP × IR.
- **Grdfs14** est énoncée par la norme pour tout triplet `<<( x a y )>>` *constructible* (`a` propriété, `x`
  et `y` ressources), ce qui crée de l'ordre de |termes|³ termes nouveaux. Elle n'est appliquée ici qu'aux
  termes-triplets **présents** — pour lesquels les trois prémisses sont acquises par rdfD2-t et rdfs4. Les
  autres sont représentés par un témoin (ci-dessous) : ils ont tous exactement les mêmes propriétés que lui.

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
valeurs sont infinis et deux à deux disjoints, un graphe est incohérent exactement dans deux cas :

- **(K1)** il contient un littéral `xsd:string` mal formé : une chaîne comportant U+0000, U+FFFE ou U+FFFF,
  seuls points de code hors de la production `Char` de XML 1.1 (*RDF 1.2 Semantics*, § 7.1) ;
- **(K2)** la fermeture range un même terme — témoins compris — dans deux types reconnus : `x rdf:type d` et
  `x rdf:type d'`, `d ≠ d'`. Un littéral d'un type reconnu est rangé dans son type par GrdfD1 ; le cas
  « littéral dont la valeur n'est pas dans le type » est donc couvert.

Les témoins de types font détecter les contradictions de schéma : `xsd:string rdfs:subClassOf
rdf:langString` range le témoin des chaînes dans les deux types.

*Réciproquement*, sans K1 ni K2 la fermeture décrit un modèle ([I4.10](#i410-vérification)) : le graphe est
cohérent.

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
| décimaux | `xsd:decimal`, `xsd:integer`, `xsd:long`, `xsd:int`, `xsd:short`, `xsd:byte`, `xsd:nonNegativeInteger`, `xsd:positiveInteger`, `xsd:nonPositiveInteger`, `xsd:negativeInteger`, `xsd:unsignedLong`, `xsd:unsignedInt`, `xsd:unsignedShort`, `xsd:unsignedByte` | le nombre, exact, sans limite de taille | `xsd:decimal`, forme canonique XSD 1.1 (`"10"`, `"2.5"`) |
| flottants | `xsd:float` | la valeur IEEE simple précision ; +0 ≠ −0 ; NaN égal à lui-même | `xsd:float` |
| doubles | `xsd:double` | la valeur IEEE double précision ; idem | `xsd:double` |
| booléens | `xsd:boolean` | vrai, faux | `xsd:boolean` |
| JSON | `rdf:JSON` | la valeur JSON : objets sans ordre, tableaux ordonnés, nombres comme doubles | — |
| XML | `rdf:XMLLiteral` | le texte, s'il est un contenu XML bien formé | — |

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
  est de type `xsd:int`, `xsd:integer`, `xsd:decimal`… s'ils sont reconnus) ;
- **(D3) témoins** : un témoin par type reconnu, rangé aussi dans les types reconnus qui contiennent tout son
  espace ;
- **(D4) contradictions** : littéral mal formé ; valeur rangée dans un type dont l'espace ne la contient
  pas ; terme rangé dans deux types d'espaces disjoints.

D1 à D4 sont **corrects**. Ils ne sont **pas complets** : la norme le dit impossible en général. Ne sont pas
faits, notamment, les raisonnements par cas sur un espace fini (`xsd:boolean`), ni la détection d'une
inclusion de classes impossible entre deux types qui se recouvrent (`xsd:decimal rdfs:subClassOf
xsd:integer`).

## I4.6 « S entraîne E »

```rust
pub fn entails(premises: &Graph, conclusion: &Graph, regime: Regime, recognized: &[&str]) -> Verdict;
pub enum Verdict { Entailed, NotEntailed, Inconsistent(Contradiction) }
```

1. Les termes des deux graphes sont rangés dans une même table ; les littéraux des types reconnus y sont
   remplacés par leur valeur (D1). Un littéral mal formé de S rend S incohérent ; un littéral mal formé de E
   rend E impossible à satisfaire.
2. Fermeture de S **vers E**, à la lettre de la norme : axiomes ; axiomes des `rdf:_n` de S **et de E** ;
   témoins ; `c rdf:type rdfs:Resource` pour chaque IRI `c` de E (sous RDFS) ; `l rdf:type d` pour chaque
   littéral bien formé de E ; point fixe. Sous le régime `simple`, la fermeture est S.
3. Contradictions (K2, D4) : si S est incohérent, il entraîne tout.
4. Recherche d'une **instance** de E dans la fermeture : une affectation des nœuds anonymes de E — y compris
   ceux qui figurent dans des termes-triplets — à des termes de la fermeture, telle que chaque triplet de E
   y figure. Recherche par retour arrière, le triplet le plus contraint d'abord.

Ce chemin n'emploie pas le témoin des ressources ni celui des `rdf:_n` : il suit la procédure de la norme
avec les termes de E eux-mêmes. Il sert de **référence** au chemin de SPARQL (I4.7), qui emploie les témoins :
les deux doivent s'accorder sur tout triplet ([I4.10](#i410-vérification)).

## I4.7 Jonction avec SPARQL

### La vue d'un graphe actif

`rusted-sparql` gagne un module `entailment`. Pour chaque graphe actif rencontré par une requête — le
graphe par défaut, fusion éventuelle de plusieurs graphes, ou un graphe nommé —, il tient une **vue** :

```
vue(graphe actif) = { fermeture : Arc<Closure>,          // partageable entre requêtes
                      liaison   : termes privés ↔ identifiants de la requête }
```

Une `Closure` contient les triplets déduits propres au graphe (`TripleSet`), une référence à la base du
régime, la liste des triplets de la base déjà explicites dans le graphe (pour ne pas les rendre deux fois),
la table de ses **termes privés** et le verdict de cohérence.

**Termes privés.** Le calcul a besoin de termes que le dictionnaire du magasin peut ne pas contenir : le
vocabulaire RDFS, les témoins. Les y écrire violerait CI-C3. Ils reçoivent donc des identifiants **privés à
la fermeture**, pris dans la plage que le stockage réserve aux identifiants locaux (aucun identifiant du
magasin ne s'y trouve). À sa première utilisation par une requête, la fermeture est **liée** : chaque terme
privé non témoin est traduit dans le dictionnaire de la requête, dans les deux sens. À l'entrée d'une
recherche, un identifiant local de la requête qui n'a pas de correspondant est, par construction, un terme
absent de la fermeture.

### Recherche d'un motif

`Evaluator::scan(graphe, s, p, o)`, sous inférence :

1. **triplets explicites** : le parcours d'index d'aujourd'hui, inchangé ;
2. **triplets déduits** de la vue (base, puis propres), filtrés :
   - **bien formés** : sujet IRI ou nœud anonyme, prédicat IRI ;
   - **sans témoin** à une position libre du motif ;
3. si une constante du motif est une IRI **absente** de la fermeture : elle est remplacée par le témoin des
   ressources (ou des `rdf:_n` si c'en est un), le motif est recherché parmi les déduits, et le témoin est
   remplacé en retour par la constante. D'après (P1), seul un sujet absent peut donner des solutions.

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
| Chemin réduit à une propriété (`p`), inverse (`^p`), séquence (`p/q`) | vue (ce sont des motifs de triplets) |
| Chemins `*`, `+`, `?`, alternative, ensemble nié — et tout ce qu'ils contiennent | triplets explicites |
| `GRAPH ?g { … }` | une vue par graphe nommé du jeu de données |
| `DESCRIBE` : clause `WHERE` | comme ci-dessus |
| `DESCRIBE` : triplets de la description | triplets explicites |
| Estimations du planificateur | triplets explicites (elles n'influent que sur l'ordre des jointures) |
| `COPY`, `MOVE`, `ADD`, `dump`, Graph Store | triplets explicites |

### Régime `d`

Sous `d`, deux littéraux de même valeur sont un même terme, et les réponses rendent la forme canonique.
Les triplets explicites ne peuvent donc pas être lus tels quels : la fermeture **recopie** le graphe en
mémoire, littéraux remplacés par leur valeur, et la vue ne lit que la mémoire. Les littéraux constants du
motif sont ramenés à leur valeur à l'entrée. Cette fermeture n'est pas partagée entre requêtes
(EF-INF-LIM-05).

### Mises à jour

La clause `WHERE` d'un `INSERT`/`DELETE` s'évalue sur l'état de travail de la transaction, par le même
`Evaluator` : elle voit les triplets déduits (EF-INF-MAJ-03). Cet état change d'une opération à la suivante ;
ses fermetures sont donc calculées pour l'opération et abandonnées avec elle. Les gabarits `INSERT` et
`DELETE` portent sur les triplets explicites.

## I4.8 Cache, mémoire, concurrence

- **Clé** : (liste triée des graphes fusionnés, régime). **Validité** : une fermeture vaut pour **un état**
  du magasin. Chaque validation de transaction publie un nouvel `Arc<State>` ; le cache garde une référence
  faible vers l'état pour lequel il a été rempli et se vide dès que l'état interrogé n'est plus celui-là.
  Aucune fermeture périmée ne peut donc être servie, quel que soit le chemin d'écriture. Seul ajout à
  `rusted-storage` : l'accès à l'`Arc<State>` d'un instantané.
- **Budget** : un compteur par magasin (`--entailment-memory`, 1 Gio par défaut) ; chaque fermeture y impute
  ses octets (72 par triplet déduit, plus ses tables) pendant sa construction et les rend à sa destruction.
  En cas de dépassement, le cache est vidé une fois ; si cela ne suffit pas, la requête échoue
  (`EvalError::EntailmentMemory`). La mémoire transitoire du calcul (tampon des nouveaux triplets d'un tour,
  ensemble des termes inspectés) est imputée au même compteur.
- **Échéance** : le calcul consulte l'échéance de la requête ; interrompu, il ne laisse rien dans le cache.
- **Concurrence** : calcul dans le fil de la requête, hors de tout verrou ; le cache n'est verrouillé que le
  temps d'y lire ou d'y déposer une référence. Deux requêtes peuvent calculer la même fermeture ; la
  première déposée est gardée.
- **Mode disque** : une lecture en échec arme le verrou d'erreur du stockage, que la façade consulte en fin
  de requête comme aujourd'hui ; une fermeture calculée alors que le verrou est armé n'est pas déposée.

## I4.9 Façade, ligne de commande, serveur

```rust
pub enum Entailment { Simple, Rdf, Rdfs, RhoDf, D }            // rusted_store::Entailment

StoreOptions  { entailment: Entailment,                         // défaut : Simple
                entailment_memory: u64,                         // défaut : 1 Gio
                entailment_inconsistent: OnInconsistent, … }    // Refuse (défaut) | Ignore
QueryOptions  { entailment: Option<Entailment>, … }             // None : celui du magasin
UpdateOptions { entailment: Option<Entailment>, … }

Store::check_consistency(graph, entailment) -> Result<(), Contradiction>
rusted_inference::entails(premises, conclusion, regime, recognized) -> Verdict
```

| Commande | Effet |
|---|---|
| `rusted query --entailment rdfs …`, `rusted update --entailment rdfs …` | régime de la requête |
| `rusted serve --entailment rdfs [--entailment-memory 2G] [--entailment-inconsistent ignore]` | régime par défaut du service |
| `rusted dump --entailment rdfs …` | export des triplets explicites et déduits |
| `rusted entail --regime rdfs [--recognize IRI]… PRÉMISSES CONCLUSION` | « S entraîne E » entre deux fichiers ; code de sortie 0 (entraîné), 1 (non), 3 (prémisses incohérentes) |
| `rusted entail --location RÉP --entailment rdfs --check [--graph IRI]` | cohérence d'un graphe du magasin |

Protocole HTTP : paramètre `entailment=simple|rdf|rdfs|rhodf|d` sur les requêtes et les mises à jour ; une
requête refusée pour incohérence répond 500 avec le message (c'est la faute `QueryRequestRefused` du
protocole). La description de service annonce le régime par défaut (`sd:defaultEntailmentRegime`).

## I4.10 Vérification

Correspondance avec [I3.7](03-contraintes-techniques.md#i37-vérification).

**Contrôle par le modèle (CI-V2).** Le module `semantics` prend une fermeture C et vérifie, sans connaître
les règles, les conditions normatives de *RDF 1.2 Semantics* sur la structure « univers = termes de C,
IEXT(p) = couples (s, o) tels que `s p o` ∈ C » :

| Condition normative | Vérification sur C |
|---|---|
| un triplet vrai a son prédicat dans IP ; IP = extension de `rdf:Property` | tout prédicat `p` de C a `p rdf:type rdf:Property` |
| ICEXT(`rdfs:Resource`) = IR | tout terme `x` de C, à toute profondeur, a `x rdf:type rdfs:Resource` |
| extension d'un type reconnu = son espace de valeurs | `x rdf:type d` pour chaque littéral `x` de type `d` et pour le témoin ; aucun terme dans deux types ; `d rdf:type rdfs:Datatype` |
| domaine, co-domaine | `x rdfs:domain y`, `u x v` ⟹ `u rdf:type y` ; de même pour l'objet |
| `rdfs:subPropertyOf` transitive, réflexive sur IP, entre propriétés, inclusion des extensions | les quatre, à la lettre |
| toute classe est sous-classe de `rdfs:Resource` | `x rdf:type rdfs:Class` ⟹ `x rdfs:subClassOf rdfs:Resource` |
| `rdfs:subClassOf` transitive, réflexive sur IC, entre classes, inclusion des extensions | les quatre |
| propriétés d'appartenance, types de données | ⟹ `x rdfs:subPropertyOf rdfs:member` ; ⟹ `x rdfs:subClassOf rdfs:Literal` |
| toute dénotation de terme-triplet est une proposition | tout terme-triplet `t` de C a `t rdf:type rdfs:Proposition` |
| triplets axiomatiques | présents, pour les `rdf:_n` de C et le témoin |

Si toutes tiennent et que C est sans contradiction, C décrit une interprétation RDFS de G — on complète
l'univers par les valeurs, les `rdf:_n`, les IRI et les propositions non nommés, copies des témoins — qui ne
rend vrai aucun triplet hors de C. Tout ce que G entraîne est donc dans C : **la fermeture est complète**
pour ce graphe. Le contrôle est exécuté sur chaque graphe des tests W3C et sur des graphes aléatoires.

**Second calcul (CI-V3).** Les tables de règles sont traduites mécaniquement en mises à jour `INSERT { tête }
WHERE { corps }`, exécutées en boucle par le moteur SPARQL existant, sans inférence, sur un magasin où
l'amorce a été insérée, jusqu'à ce qu'un tour n'ajoute rien. Un magasin ne stocke que des triplets
ordinaires ; le moteur de règles a donc un mode « triplets ordinaires », où toute conclusion mal formée est
écartée, et c'est dans ce mode que sa fermeture doit **égaler** celle du magasin, sur tout graphe. Ce test
confronte deux moteurs d'appariement indépendants sur une même table ; il ne dit rien de la table elle-même,
que jugent le contrôle par le modèle et les suites du W3C.

**Témoins face à la norme.** Pour des graphes aléatoires et des triplets tirés avec des constantes absentes
du graphe, la réponse de la vue SPARQL (témoins) doit être celle de `entails` (procédure de la norme).

**Propriétés.** Idempotence, monotonie, indépendance à l'ordre d'insertion, au renommage des nœuds anonymes,
au mode de stockage ; `rdf` ⊆ `rdfs` ; `rhodf` face à `rdfs` (I4.4).

**Mutations.** Une liste de mutations des tables (règle retirée, prémisse retirée, constante changée, axiome
retiré, témoin retiré) et de la vue (filtre retiré) est tenue dans [I5](05-planification.md) ; chacune doit
faire échouer un test.

## I4.11 Évolutions prévues

| Évolution | Point d'appui dans cette version |
|---|---|
| **Matérialisation incrémentale** | Le moteur lit une superposition de sources : la fermeture peut devenir un index persistant ; la maintenance (semi-naïve à l'ajout ; DRed ou comptage au retrait) remplace le recalcul. La version simple reste la référence des tests. |
| **Chaînage arrière** | La vue est interrogée motif par motif : elle peut répondre par recherche de preuves au lieu de lire une fermeture. |
| **Réécriture de requêtes préparées et de requêtes nommées** | La jonction est au niveau du motif de base : une réécriture remplace un `Step::Triple` par une union de motifs d'après le schéma fermé. Une requête préparée (`prepare_query`) la reçoit à la préparation ; les requêtes nommées, enregistrées dans le magasin, sont une fonction nouvelle. Invalidation quand le schéma change. |
| **Datalog, règles `CONSTRUCT`** | `Rule` est déjà un type de données ; un analyseur produit des `Rule`. Les règles `CONSTRUCT` dont le corps est un motif de base se ramènent à des `Rule` ; les autres seront évaluées par le moteur SPARQL dans la boucle de point fixe. La stratification (négation) est à prévoir. |
| **OWL 2 RL** | Table de règles ; prémisses sur listes (`Premise` à étendre) ; conclusions « faux » (le module `consistency` devient une famille de règles). |
| **OWL 2 QL, EL** | QL : réécriture, existentiels — le point d'appui est celui de la réécriture. EL : saturation de classes propre, derrière la même vue. |
| **SWRL** | Atomes prédéfinis dans `Premise`. |
| **Partage de schéma entre graphes** | La clé de fermeture est déjà une liste de graphes. |
