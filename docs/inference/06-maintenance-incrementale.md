# I6. Inférence — tenue à jour des triplets déduits

> Chantier « inférence », document 6/8 : première étape de la **version optimisée**. Les documents I1 à I5
> décrivent la version simple, qui reste dans le code et sert de référence à celle-ci.

## I6.1 Objet

Dans la version simple, toute écriture périme les triplets déduits : la première requête sous inférence qui
suit les recalcule tous, par un point fixe naïf — 15 secondes pour 2,6 millions de triplets lors des mesures
de la version simple ([I5.5](05-planification.md#i55-mesures)), 18 lors de celles de ce document. C'était le
premier coût à supprimer.

Cette étape le supprime : après une écriture, les triplets déduits d'un graphe sont **mis à jour** à partir de
ce que l'écriture y a changé. Sur le même jeu de données, la requête qui suit l'ajout ou le retrait de
quelques triplets répond en quelques millisecondes ([I6.7](#i67-mesures)).

Rien d'autre ne change. Les réponses sont celles de la version simple — c'est le critère d'acceptation, et
tout l'appareil de vérification de cette étape le contrôle ([I6.6](#i66-vérification)). Les triplets déduits
restent en mémoire, jamais écrits dans le magasin ; l'inférence reste désactivée par défaut. (L'étape 2 en
sauvegarde depuis une copie à côté du magasin, relue au redémarrage :
[I7](07-sauvegarde-des-triplets-deduits.md).)

La version optimisée se fera en quatre étapes, chacune livrée et relue séparément :

| Étape | Contenu | État |
|---|---|---|
| **1** | **Tenue à jour des triplets déduits, en mémoire** | ce document |
| 2 | Sauvegarde des triplets déduits : plus de calcul au redémarrage | [I7](07-sauvegarde-des-triplets-deduits.md) |
| 3 | Chaînage arrière : répondre sans fermeture | [I8](08-chainage-arriere.md) |
| 4 | Requêtes nommées, réécriture des requêtes d'après le schéma | à faire |

## I6.2 Exigences

| Id | Exigence |
|---|---|
| EF-INF-TAJ-01 | Après une écriture, les triplets déduits d'un graphe interrogé sont mis à jour à partir de ce que l'écriture a ajouté et retiré dans ce graphe, sans être recalculés — données comme schéma, ajouts comme retraits. |
| EF-INF-TAJ-02 | Les réponses sont celles de la version simple : mêmes triplets, mêmes refus pour incohérence, mêmes messages. |
| EF-INF-TAJ-03 | Cela vaut pour tous les chemins d'écriture : mises à jour SPARQL, chargements, protocole de graphes, interface de programmation, accès direct au moteur de stockage. |
| EF-INF-TAJ-04 | Les clauses `WHERE` des mises à jour en profitent aussi, y compris après les écritures de leur propre transaction. |
| EF-INF-TAJ-05 | Quand la mise à jour n'est pas possible ou ne vaut pas mieux qu'un calcul complet ([I6.4](#i64-architecture), « Replis »), les triplets déduits sont recalculés : jamais une réponse fausse, jamais beaucoup plus lent que la version simple. |
| EF-INF-TAJ-06 | La version simple reste disponible, au choix de l'exploitant : c'est le **moteur de référence** (`--entailment-engine reference`). Le moteur par défaut est le moteur **incrémental**. |
| EF-INF-TAJ-07 | Le plafond de mémoire des triplets déduits (`--entailment-memory`) reste respecté ; deux états successifs des triplets déduits d'un graphe partagent leur mémoire ; ce que le magasin retient des écritures est borné. |
| EF-INF-TAJ-08 | Une requête lit les triplets déduits de l'état qu'elle lit, même si le magasin a changé depuis ; elle n'est ni bloquée ni troublée par une mise à jour en cours. |
| EF-INF-TAJ-09 | L'exploitant peut savoir ce que l'inférence a coûté : fermetures calculées de zéro, mises à jour, replis. |
| EF-INF-TAJ-10 | Un magasin qui n'emploie pas l'inférence ne paie rien : ni mémoire, ni temps à l'écriture. |

Limites assumées de cette étape :

| Id | Limite |
|---|---|
| EF-INF-LIM-03 (révisée) | Les triplets déduits sont tenus à jour **tant que le processus vit**. Ils ne sont pas écrits sur disque : après un redémarrage, la première requête sous inférence les recalcule. **Levée par l'étape 2** ([I7](07-sauvegarde-des-triplets-deduits.md)) : dans un magasin durable, ils sont sauvegardés, et relus au redémarrage. |
| EF-INF-LIM-06 | Le régime `d`, dont les fermetures ne sont pas gardées d'une requête à l'autre (EF-INF-LIM-05), n'est pas concerné : il recalcule à chaque requête, par le calcul semi-naïf (I6.4, « Premier calcul »). |
| EF-INF-LIM-07 | Un graphe **incohérent** est recalculé à chaque écriture tant qu'il le reste : la contradiction, et le message qui la désigne, sont établis par le calcul complet. |
| EF-INF-LIM-08 | Un retrait qui emporte une grande part du graphe, ou dont les conséquences sont très nombreuses, fait recalculer. Le coût est alors celui d'un calcul complet, précédé au pire d'une tentative de mise à jour qui en coûte à peu près autant. |

Critères d'acceptation :

| Id | Critère |
|---|---|
| CA-INF-10 | **Moteur.** Sur des graphes aléatoires, sous `rdf`, `rdfs` et `rhodf`, au fil d'ajouts et de retraits tirés au sort : la fermeture mise à jour est, après chaque changement, celle que le moteur naïf recalcule — triplet pour triplet, témoins et triplets généralisés compris. |
| CA-INF-11 | **Requêtes.** Au fil d'écritures tirées au sort dans plusieurs graphes — transactions validées ou abandonnées, vidages, ajouts annulés —, les réponses du moteur incrémental sont celles du moteur de référence : mêmes lignes, mêmes refus, mêmes messages ; pour un graphe, pour une fusion de graphes, pour un état ancien. |
| CA-INF-12 | **Magasin.** Après chaque écriture, par chacun des chemins d'écriture, les deux moteurs rendent les mêmes triplets, dans les deux modes de stockage ; et de même à l'échelle, sur le jeu de type LUBM. |
| CA-INF-13 | Les 40 tests `sparql11/entailment` du W3C passent sous chacun des deux moteurs, dans les deux modes de stockage ; les scénarios d'inférence aussi. |
| CA-INF-14 | **Mutations** : chaque altération délibérée de la tenue à jour fait échouer au moins un test. |
| CA-INF-15 | Sans inférence, rien ne change : mêmes résultats de tests, pas de ralentissement au banc. |
| CA-INF-16 | Le gain est mesuré et publié, avec les cas où il n'y en a pas. |

## I6.3 État de l'art : tenir à jour une matérialisation

Le problème est classique : étant donné des faits explicites E, des règles, et la matérialisation I de tout ce
qui s'en déduit, calculer la matérialisation de E modifié sans repartir de zéro. Les règles RDFS sont des
règles Datalog positives ; la littérature Datalog s'applique telle quelle.

**Ajouts.** Les règles sont monotones : ajouter des faits n'en retire aucun. Il suffit de « continuer » la
saturation à partir des faits nouveaux, par l'évaluation **semi-naïve** : à chaque tour, ne chercher que les
instances de règles dont une prémisse au moins est un fait nouveau (Abiteboul, Hull et Vianu, *Foundations of
Databases*, Addison-Wesley, 1995).

**Retraits.** C'est la partie difficile : un fait déduit peut avoir plusieurs preuves, et ne doit partir que
si toutes sont perdues. Motik, Nenov, Piro et Horrocks en dressent le tableau dans « Incremental Update of
Datalog Materialisation: the Backward/Forward Algorithm » (AAAI 2015, p. 1560-1568,
[doi:10.1609/aaai.v29i1.9409](https://doi.org/10.1609/aaai.v29i1.9409)), dont cette section reprend le
classement :

| Technique | Principe | Pourquoi elle est ou non retenue |
|---|---|---|
| **Comptage** (Gupta, Katiyar et Mumick, « Counting solutions to the View Maintenance Problem », 1992) | Compter les dérivations de chaque fait ; le retirer quand son compteur tombe à zéro. | Écartée. D'après Motik et al., qui renvoient à Nicolas et Yazdanian (1983), elle peut être incorrecte avec des règles récursives. On le voit sur un cycle : deux faits qui se dérivent l'un de l'autre gardent chacun un compteur non nul quand ce qui les fondait disparaît. Or RDFS est récursif (transitivité des sous-classes et des sous-propriétés). Elle demanderait aussi un compteur par triplet déduit. |
| **Maintien des justifications** (*truth maintenance*, Doyle 1979, de Kleer 1986) | Garder, pour chaque fait, ce dont il dépend. | Écartée : le surcoût en mémoire et en temps est, selon les mêmes auteurs, souvent prohibitif sur de grands jeux de données. |
| **DRed**, *Delete/Rederive* (Gupta, Mumick et Subrahmanian, « Maintaining Views Incrementally », SIGMOD 1993 ; Staudt et Jarke, VLDB 1996) | Retirer d'abord tout ce qui pourrait dépendre des faits supprimés, puis redériver ce qui tient encore. Aucune information gardée. | Écartée : la sur-suppression coûte cher quand les faits ont plusieurs preuves. Sous RDFS c'est la règle, non l'exception : `x rdf:type rdfs:Resource` a autant de preuves que `x` a de triplets. |
| **Arrière/avant**, *Backward/Forward* (Motik et al., 2015) | Avant de retirer un fait, lui chercher une preuve parmi les faits qui restent, en remontant les règles ; ne propager le retrait que s'il n'en a pas. Aucune information gardée. | **Retenue.** Elle explore ce qui *soutient* un fait au lieu de ce qui en *découle* : efficace quand les preuves sont courtes et nombreuses, ce qui est le cas de RDFS. |

Les auteurs mesurent que leur algorithme surpasse DRed jusqu'au point où recalculer devient aussi rapide que
mettre à jour, et notent deux choses que ce chantier a retrouvées : l'ordre dans lequel les preuves
candidates sont examinées compte beaucoup ; et il existe toujours une taille de retrait au-delà de laquelle
il vaut mieux tout recalculer.

Parmi les magasins connus ([I2.4](02-etat-de-l-art.md#i24-techniques)), RDFox maintient ses
matérialisations de façon incrémentale ; c'est dans ce système que les auteurs ont réalisé et mesuré DRed et
l'algorithme arrière/avant.

## I6.4 Architecture

```text
 écriture                                   requête sous inférence, état n
    │                                              │
    ▼                                              ▼
 Transaction ──modifications──▶ CommitObserver    Views::build ─── fermeture de l'état n au dépôt ? ── oui ─▶ sert
 (rusted-storage)                   │              │ non
    │ publie l'état n               ▼              ▼
    ▼                          journal du dépôt ─▶ fermeture d'un état k < n, et le journal de k à n
 Snapshot { version: n }       (rusted-store)      │
                                                   ▼
                                    Closure::update (rusted-sparql)
                                      1. bilan des modifications pour les graphes de la fermeture
                                      2. replis : base périmée, vidage, incohérence, retrait trop vaste…
                                      3. Maintenance::apply (rusted-inference) : retraits, puis ajouts
                                      4. cohérence des faits nouveaux
                                      5. fermeture de l'état n, déposée
                                                   │ impossible
                                                   ▼
                                           Closure::build : calcul complet
```

### Ce que rapporte le stockage

Trois ajouts à `rusted-storage`, sans rapport avec l'inférence elle-même :

- **Versions.** Chaque état publié porte un numéro (`Snapshot::version`) : 0 à l'ouverture, un de plus à
  chaque transaction validée. Il remplace l'identité de l'`Arc<State>` comme clé de validité des fermetures.
- **Observateur des validations** (`CommitObserver`). Installé par le magasin, il est prévenu de chaque
  transaction validée, juste avant la publication de son état, avec la suite de ses modifications
  normalisées (`Change`) — celles-là mêmes que reçoit le journal de reprise. L'observateur dit, à l'ouverture
  de chaque transaction, combien de quads modifiés il veut se voir rapporter : zéro tant qu'il n'a rien à
  tenir à jour, auquel cas la transaction ne garde rien (EF-INF-TAJ-10). Au-delà de sa limite, la
  transaction est rapportée sans son contenu.
- **Parcours des objets par intervalle** (`State::scan_objects`) : les identifiants d'un même genre de terme
  sont contigus, ce qui permet de trouver sans tout lire les triplets dont l'objet est un terme-triplet — la
  recherche de preuve en a besoin pour les règles qui regardent *dans* les termes-triplets.

Une transaction peut aussi garder ses modifications à la demande (`Transaction::observe`) et les montrer
avant sa validation (`Transaction::observed_changes`) : les clauses `WHERE` des mises à jour s'en servent.

### Le journal du dépôt

Le dépôt des fermetures (`rusted-store`, `Inference`) est l'observateur. Il garde :

- les fermetures, chacune avec le **numéro de l'état** pour lequel elle vaut ;
- le **journal** : ce que chaque transaction validée a changé, depuis l'état de la plus ancienne fermeture
  qu'il peut encore mettre à jour. Quand toutes les fermetures sont à jour, il ne retient que la dernière
  transaction.

Une requête qui lit l'état n demande la fermeture de n. Si le dépôt tient celle d'un état antérieur k et que
le journal couvre de k à n, il rend l'une et l'autre ; la requête met la fermeture à jour et dépose le
résultat. Sinon elle la calcule.

Le journal est **borné** : 2²⁰ quads modifiés (une trentaine d'octets chacun) et 2¹⁶ transactions. Au-delà,
il oublie ses transactions les plus anciennes, et le dépôt abandonne les fermetures qui en auraient eu
besoin : elles seront recalculées si on les redemande. Une transaction plus volumineuse que le journal, ou
dont le contenu n'a pas été gardé, fait abandonner tout ce que le dépôt tient. Aucune fermeture périmée
n'est jamais servie : une fermeture n'est rendue telle quelle que pour l'état dont elle porte le numéro, et
le journal ne rend que des suites complètes.

La mise à jour est **paresseuse** : elle a lieu à la première requête qui demande la fermeture, non à
l'écriture. Une écriture ne coûte donc que la copie de ses modifications dans le journal, et plusieurs
écritures entre deux requêtes sont traitées d'un coup — un triplet ajouté puis retiré ne coûte rien.
(Une exception depuis l'étape 2 : dans un magasin durable, l'écriture qui tronque le journal du magasin met à
jour, avant de rendre la main, les fermetures dont le fichier serait sinon périmé —
[I7.4](07-sauvegarde-des-triplets-deduits.md#i74-architecture).)

### Du journal au bilan d'un graphe

Une fermeture vaut pour un graphe, ou pour la fusion de plusieurs. `net_changes` tire du journal ce que ce
graphe a gagné et perdu entre les deux états :

- les modifications d'une transaction sont normalisées — un ajout porte sur un quad absent, un retrait sur
  un quad présent. La **première** modification d'un quad dit donc s'il était là au départ ; l'état d'arrivée,
  lu dans le magasin, dit s'il y est encore. Un quad ajouté puis retiré, ou l'inverse, n'a pas changé ;
- dans une **fusion**, un triplet est présent dès qu'un des graphes le contient : il n'est « retiré » que
  s'il a quitté le dernier graphe qui le contenait, « ajouté » que s'il n'était dans aucun ;
- les modifications des autres graphes sont ignorées. Si rien n'a changé dans les graphes de la fermeture,
  elle est reportée telle quelle au nouvel état, sans copie ni calcul.

### La mise à jour d'une fermeture

`Closure::update` construit la fermeture du nouvel état sans toucher à l'ancienne, que d'autres requêtes
lisent peut-être encore :

1. **Amorce.** Les axiomes des `rdf:_n` que le graphe mentionne font partie de sa fermeture
   ([I4.3](04-architecture-et-specifications-techniques.md#i43-régimes-rdf-et-rdfs)). La fermeture garde la
   liste de ces termes ; ceux que les triplets ajoutés font entrer y entrent, ceux que les triplets retirés
   mentionnaient en sortent s'ils n'apparaissent plus nulle part dans le graphe — sujet, prédicat, objet, ou
   intérieur d'un terme-triplet.
2. **Maintenance** des triplets déduits par le moteur de `rusted-inference` ([I6.5](#i65-lalgorithme-et-pourquoi-il-est-juste)).
3. **Triplets de la base énoncés par le graphe** : la liste de ceux qu'il ne faut rendre qu'une fois
   ([I4.7](04-architecture-et-specifications-techniques.md#i47-jonction-avec-sparql)) suit les ajouts et les
   retraits.
4. **Cohérence.** La fermeture de départ était cohérente. Une contradiction tient à un ou deux triplets
   `x rdf:type d` ; si la fermeture d'arrivée en a une, l'un d'eux au moins est nouveau. Seuls les faits
   nouveaux sont donc examinés (`consistency::involves_contradiction`), au lieu de tous les triplets de
   typage. De même pour les littéraux mal formés : seuls les triplets ajoutés sont inspectés.

### Replis

La mise à jour renonce, et laisse faire le calcul complet, dans les cas suivants. Tous sont sûrs : le calcul
complet est celui de la première requête (« Premier calcul », plus bas), dont le résultat est celui de la
version simple.

| Cas | Pourquoi |
|---|---|
| Une IRI du vocabulaire du régime est entrée au dictionnaire depuis le calcul de la fermeture. | La fermeture la désignait par un identifiant privé ([I4.7](04-architecture-et-specifications-techniques.md#i47-jonction-avec-sparql)) ; les triplets explicites la désignent désormais par un identifiant du magasin. Cela arrive au plus une fois par mot du vocabulaire. |
| Un graphe a été vidé d'un bloc (`CLEAR DEFAULT`, `CLEAR ALL`, `Store::clear`). | Le stockage ne rapporte pas les triplets qu'il contenait. Vider un graphe nommé seul les énumère : c'est alors un retrait comme un autre, soumis à la règle qui suit. |
| Plus de 4096 triplets retirés, et plus d'un vingt-quatrième du graphe. | Chercher une preuve à chaque conséquence de chaque triplet retiré coûte, par triplet, de onze à dix-huit fois ce que coûte le calcul complet : entre un onzième et un dix-huitième du graphe, selon le régime, les deux se valent ([I6.7](#i67-mesures)). Le seuil est pris en deçà, pour qu'une mise à jour entreprise aboutisse. |
| Les retraits ont déjà coûté la moitié du travail du calcul complet de cette fermeture. | Borne de sûreté : un seul triplet de schéma peut avoir des conséquences innombrables. Le travail se compte en triplets visités, mesure déterministe ; la fermeture retient celui de son dernier calcul complet. Un triplet visité coûte à peu près deux fois plus dans les retraits, où chaque recherche est isolée : la moitié du travail vaut donc à peu près le temps d'un calcul complet. Le pire cas est une mise à jour abandonnée suivie d'un calcul complet. Sur un petit graphe — moins de 2¹⁸ triplets visités — la borne ne joue pas. |
| La fermeture était incohérente, ou le devient ; un littéral mal formé est ajouté. | C'est le calcul complet qui désigne la contradiction : son message est celui de la version simple. |
| Le plafond de mémoire serait dépassé. | Le calcul complet commence par vider le dépôt ; s'il échoue aussi, la requête est refusée comme dans la version simple. |
| Le journal ne couvre pas l'intervalle. | Voir « Le journal du dépôt ». |

### Ensembles en couches, mémoire

Les triplets déduits d'une fermeture sont un `LayeredSet` : un **socle** immuable et partagé — les trois
tableaux triés de la version simple —, plus deux petites **couches**, les triplets ajoutés depuis et les
triplets du socle retirés depuis. Mettre à jour ne touche que les couches ; copier ne copie qu'elles. Deux
états successifs d'une fermeture partagent donc leur socle, et la fermeture de l'ancien état reste lisible
pendant que celle du nouveau se construit (EF-INF-TAJ-07, -08). Un `LayeredSet` se lit exactement comme
l'ensemble simple de même contenu : mêmes triplets, même ordre.

Quand les couches dépassent 4096 triplets et un seizième du socle, elles sont fondues dans un socle neuf. Le
coût de ces fusions, rapporté aux triplets modifiés, est borné.

Le budget suit le partage : l'imputation du socle appartient à toutes les fermetures qui le partagent et
n'est rendue qu'avec la dernière ; chaque fermeture impute en propre ses couches. Les tables de travail de
la maintenance (faits examinés, prouvés, réfutés) sont imputées le temps du calcul.

### Mises à jour

Dans la version simple, la clause `WHERE` d'une mise à jour sous inférence calculait la fermeture de l'état
de travail de la transaction, à chaque opération. Elle prend désormais sa fermeture au dépôt :

- tant que la transaction n'a rien écrit, son état de travail est l'état publié : la fermeture du dépôt
  vaut pour lui (et, s'il faut la calculer ou la mettre à jour, elle y est déposée) ;
- ensuite, la fermeture du dépôt est mise à jour, pour cette opération, par ce que la transaction a écrit
  jusque-là. Le résultat n'est **pas** déposé : la transaction peut encore être abandonnée.

### Concurrence

Comme dans la version simple, le calcul a lieu dans le fil de la requête, hors de tout verrou ; le dépôt n'est
verrouillé que le temps d'y lire ou d'y déposer. Deux requêtes peuvent mettre à jour la même fermeture ; la
première déposée est gardée. Une requête qui lit un état plus ancien que celui du dépôt calcule sa propre
fermeture, sans prendre la place de la plus récente. Si le dépôt n'en tenait aucune pour ce graphe, elle y
dépose la sienne, qui ne vaut que pour son état : quand le journal a déjà quitté cet état, elle n'est pas
mise à jour — une requête plus récente recalcule — et la validation suivante l'écarte. L'observateur est
prévenu avant la publication d'un état : aucun lecteur ne voit un état dont le journal ignore l'existence.

### Premier calcul

Le moteur de maintenance sait aussi calculer une fermeture entière : tous les triplets explicites sont alors
des faits nouveaux (`Maintenance::build`). C'est ce que fait le moteur incrémental à la première requête, et
dans les replis. Chaque fait n'est confronté aux règles qu'une fois, au lieu d'une fois par tour.

Confronter un fait aux règles, c'est presque toujours poser les mêmes questions au schéma — le domaine de
cette propriété, les classes au-dessus de cette classe. Un **mémo** retient les réponses des recherches
dont le prédicat est un mot écrit dans la règle et dont les réponses sont peu nombreuses ; il est vidé
chaque fois que les faits changent.

Le moteur de référence, lui, n'a pas changé : point fixe naïf, recalculé après chaque écriture.

### Façade

```rust
pub enum EntailmentEngine { Incremental, Reference }           // rusted_store::EntailmentEngine

StoreOptions      { entailment_engine: EntailmentEngine, … }    // défaut : Incremental
EntailmentStats   { updates: usize, current: bool, … }          // mises à jour depuis le calcul complet ;
                                                                //   vaut pour l'état courant ?
Store::entailment_activity() -> EntailmentActivity { computed, updated, abandoned }
```

`rusted … --entailment-engine incremental|reference` choisit le moteur, pour toutes les commandes qui
acceptent `--entailment`. Le moteur est un réglage du magasin, non d'une requête.

## I6.5 L'algorithme, et pourquoi il est juste

Le code est dans `crates/rusted-inference/src/maintain.rs`. Cette section dit ce qu'il fait et le prouve ;
c'est l'algorithme de Motik et al., aux écarts près qui sont énumérés plus bas.

### Notations

- R : les règles du régime. Un **fait** est un triplet (généralisé).
- B : la base du régime, fermeture du graphe vide. Elle est close par R et ne dépend pas du graphe.
- E : les triplets explicites du graphe ; A : les axiomes propres au graphe (ceux de ses `rdf:_n`).
- Un fait est **acquis** s'il est dans E ∪ A ∪ B. La fermeture est I = R(E ∪ A ∪ B), le plus petit ensemble
  clos par R qui contienne les faits acquis. Le magasin garde D = I ∖ (E ∪ B).
- Une **preuve** d'un fait f, dans un ensemble de faits L, est un arbre fini : sa racine est f ; ses
  feuilles sont des faits acquis ; chaque autre nœud est la tête d'une instance de règle dont les prémisses
  sont ses enfants ; tous ses nœuds sont dans L. Un arbre est fini : une preuve ne tourne jamais en rond.
  I est l'ensemble des faits qui ont une preuve.

Une écriture retire E⁻ et ajoute E⁺ ; les axiomes deviennent A′. On note E′ et A′ les valeurs nouvelles,
I′ = R(E′ ∪ A′ ∪ B) la fermeture à obtenir, et D′ = I′ ∖ (E′ ∪ B).

### Ajouts

*Propagation.* Soit W un ensemble de faits clos par R, et N des faits nouveaux. Chaque fait de N est
confronté à chaque prémisse de chaque règle ; les autres prémisses sont cherchées dans W ∪ N ; les têtes qui
ne sont pas déjà des faits forment le lot suivant, ajouté aux faits puis traité de même, jusqu'à ce qu'un lot
soit vide.

*Justesse.* À la fin, l'ensemble obtenu est R(W ∪ N). Il y est inclus : chaque fait ajouté est la tête d'une
instance dont les prémisses sont des faits. Il est clos : soit une instance dont toutes les prémisses sont
des faits ; si toutes sont dans W, sa tête y est aussi, W étant clos ; sinon, soit p l'une de celles qui ont
été ajoutées le plus tard — quand p a été confronté aux règles, les autres prémisses étaient déjà des faits,
l'instance a été trouvée, et sa tête est un fait ou appartient au lot suivant.

### Retraits

Les faits consultés pendant les retraits sont L = I ∪ E⁺ : la fermeture ancienne, plus les triplets
ajoutés, qui sont déjà dans le magasin. Les faits acquis sont ceux de l'état **nouveau**, E′ ∪ A′ ∪ B.

```text
retraits :
    file ← les triplets de E⁻ et les axiomes de A ∖ A′ qui ne sont plus acquis
    tant que la file n'est pas vide :
        f ← un fait de la file
        examiner(f)
        tout fait examiné par cette recherche et non prouvé est réfuté, et mis dans la file
        si f n'est pas prouvé :
            pour chaque instance de règle dont f est une prémisse, les autres prises dans L :
                si la tête est un fait déduit qui n'est pas acquis : la mettre dans la file
    retirer de D les faits réfutés ; y mettre les triplets de E⁻ prouvés

examiner(f) :                                       — remonte des conclusions aux prémisses
    si f est déjà examiné : fin
    f est examiné
    si f est acquis, ou différé : prouver(f) ; fin
    pour chaque instance de règle de tête f, prémisses dans L sans les faits réfutés, f exclu :
        prouver celles de ses prémisses qui sont acquises ou différées ; examiner les autres
        si f est prouvé : fin

prouver(f) :                                        — redescend des prémisses aux conclusions
    f est prouvé
    pour chaque instance de règle dont f est une prémisse, les autres étant prouvées :
        si la tête est examinée : prouver(tête)     sinon : la tête est différée
```

Quatre ensembles, ceux de l'article : les faits **examinés** (C), **prouvés** (P), **différés** (Y) — établis
par des faits prouvés, mais que personne n'a encore demandés — et **réfutés** (S).

*Lemme 1 — ce qui est prouvé a une preuve.* Un fait n'est prouvé que s'il est acquis, ou s'il est la tête
d'une instance dont toutes les prémisses sont prouvées (directement, ou après avoir été différé). Par
récurrence, tout fait prouvé a une preuve à partir des faits acquis nouveaux : il est dans I′.

*Lemme 2 — les faits prouvés sont saturés.* Pour toute instance de règle dont toutes les prémisses sont
prouvées, la tête est prouvée si elle est examinée, différée sinon. En effet, quand la dernière de ses
prémisses a été prouvée, `prouver` a trouvé l'instance ; et un fait différé est prouvé dès qu'il est examiné.

*Lemme 3 — invariant de l'examen.* Quand une recherche lancée par la boucle se termine, tout fait examiné f
est prouvé, ou bien toutes les instances de règles de tête f dont les prémisses sont dans L sans les faits
réfutés ont toutes leurs prémisses examinées. C'est l'invariant (♦) de l'article. La recherche ne quitte un
fait que prouvé, ou après avoir relevé toutes ces instances et examiné toutes leurs prémisses ; un fait
rencontré alors qu'il est en cours d'examen plus haut n'est pas repris — c'est ce qui écarte les preuves
circulaires —, mais son propre examen se termine avant celui de la recherche. Les instances dont f est sa
propre prémisse sont écartées : une preuve qui en use contient une preuve plus courte du même fait.

*Lemme 4 — ce qui n'est pas prouvé n'a pas de preuve.* À la fin d'une recherche, un fait examiné et non
prouvé n'a aucune preuve dans L sans les faits réfutés. Sinon, prenons-en une où aucun fait ne figure
au-dessus de lui-même, et montrons par récurrence sur la hauteur que tout nœud examiné y est prouvé. Une
feuille est acquise : elle a été prouvée à son examen. Pour un nœud interne examiné et non prouvé, le lemme 3
dit que l'instance qui le dérive dans la preuve a été relevée et ses prémisses examinées ; elles sont donc
prouvées, par récurrence ; le lemme 2 conclut que le nœud l'est aussi. Contradiction.

Il s'ensuit, par récurrence sur l'ordre des réfutations, qu'**aucun fait réfuté n'a de preuve dans L** : le
premier n'en a pas ; les suivants n'en ont pas qui évite les précédents, lesquels n'en ont aucune.

*Lemme 5 — tout ce qui doit partir est réfuté.* Soit f un fait de I sans preuve dans L. Il a une preuve
ancienne ; raisonnons sur sa hauteur. Si f était acquis dans l'état ancien, il ne l'est plus : il est dans
E⁻ ou dans A ∖ A′, donc dans la file dès le départ. Sinon f est la tête d'une instance dont les prémisses
sont dans I ; l'une d'elles au moins n'a pas de preuve dans L — sinon f en aurait une —, elle est donc
réfutée par récurrence, et ses conséquences, cherchées dans tout L, ont mis f dans la file. Un fait de la
file est examiné ; sans preuve, il n'est pas prouvé (lemme 1) : il est réfuté.

*Résultat des retraits.* Soit P\* l'ensemble des faits qui ont une preuve dans L. Les lemmes donnent : les
faits réfutés sont exactement les faits examinés hors de P\*, et ils comprennent tout I ∖ P\*. Après les
retraits, les faits du magasin sont donc W = (I ∩ P\*) ∪ E⁺, et **I ∩ P\* est clos par R** : une instance
dont les prémisses y sont a sa tête dans I, qui est clos, et cette tête a une preuve dans L.

### Retraits, puis ajouts

Les ajouts partent de W. Leurs faits nouveaux sont les triplets de E⁺ qui n'étaient pas déjà des faits, et
les axiomes de A′ ∖ A dans le même cas. La propagation donne R(W ∪ A′), par la justesse des ajouts.

Cet ensemble est I′. Il y est inclus : P\* ⊆ I′ par le lemme 1, E⁺ ⊆ E′, A′ est acquis. Il le contient : il
est clos, et contient E′, B et A′ — un triplet explicite ou un axiome qui demeure est acquis, donc dans P\*.

Reste la partition entre triplets explicites et triplets déduits : un triplet de E⁻ qui se déduit encore
entre dans D′ ; un triplet de E⁺ qui était déduit en sort ; un triplet de E⁻ qui reste un axiome du graphe y
entre d'emblée. C'est ce que font les trois lignes correspondantes de `Maintenance::apply`.

### Écarts avec l'article

| Écart | Raison, et pourquoi le résultat est le même |
|---|---|
| Les faits explicites sont rangés à part des faits déduits ; la base et les axiomes du graphe sont des faits acquis de plus. | Organisation du magasin ([I4.7](04-architecture-et-specifications-techniques.md#i47-jonction-avec-sparql)). Les preuves ci-dessus sont écrites pour elle. |
| Ajouts et retraits d'une même écriture sont traités en une passe : la recherche de preuve tient déjà les triplets ajoutés pour acquis. L'article retire, puis ajoute. | Un fait que seul un triplet ajouté soutient encore n'est ni retiré ni redérivé. La preuve de « Retraits, puis ajouts » couvre ce cas. |
| Pas de requêtes annotées (« semi-naïf inverse ») : une instance de règle dont deux prémisses sont réfutées peut être énumérée deux fois. | Simplicité. Le résultat est un ensemble : il n'en dépend pas. L'article garantit, lui, que chaque instance n'est considérée qu'une fois. |
| La recherche de preuve est itérative, avec une pile explicite. | La profondeur des preuves n'est pas bornée (chaînes de sous-classes). |
| Les instances de tête f sont relevées par paquets — 4, puis 32, puis 256… — et, dans un paquet, les prémisses acquises sont prouvées avant qu'aucune autre soit examinée. | Un fait courant a des milliers de preuves candidates ; la première qui ne repose que sur des faits acquis suffit. L'article note que cet ordre est une heuristique décisive. |
| Le travail des retraits est borné ; au-delà, la mise à jour est abandonnée. | Voir « Replis ». |

### Terminaison et coût

Chaque fait est examiné au plus une fois, prouvé au plus une fois, mis en file au plus une fois : le travail
des retraits est borné par celui d'une saturation de I. En pratique il est proportionnel à ce qui *soutient*
les faits retirés et leurs conséquences. Les ajouts coûtent ce que coûte le calcul des seuls faits nouveaux.

## I6.6 Vérification

Le principe est celui de la version simple ([I3.7](03-contraintes-techniques.md#i37-vérification)) :
plusieurs chemins indépendants, dont aucun ne suffit seul. S'y ajoute un oracle : **le moteur de référence**.
Tout ce que fait le moteur incrémental peut être refait par lui, et comparé.

| Niveau | Essai | Ce qu'il compare |
|---|---|---|
| Moteur | Essais unitaires de `maintain.rs` : chaînes, cycles, preuves multiples, soutiens mutuels, échanges entre explicite et déduit, axiomes du graphe, prémisses d'inspection, borne de travail. | Fermeture maintenue et fermeture du moteur naïf, sur des règles abstraites. |
| Moteur | `maintained_closures_are_recomputed_closures` (`tests/properties.rs`) — CA-INF-10. | Sous les trois régimes, sur trois formes de graphes aléatoires, neuf changements par graphe : fermeture maintenue, fermeture recalculée par le moteur naïf, fermeture construite d'un coup — triplet pour triplet ; puis, vue de l'extérieur, la fermeture du chemin habituel, qui a sa propre table de termes. |
| Ensembles | Essais de `index.rs`. | `LayeredSet` et `TripleSet` de même contenu : mêmes parcours, pour tout motif ; fusion des couches. |
| Cohérence | `new_facts_alone_tell_whether_a_closure_became_inconsistent`. | Examen des seuls faits nouveaux et examen de tout, sur 4000 tirages. |
| Stockage | Essais de `storage.rs`. | Ce que l'observateur reçoit : ordre, contenu, limites, transactions abandonnées. |
| Jonction | `crates/rusted-sparql/tests/entailment.rs` : neuf essais ciblés (mise à jour sans recalcul, modifications qui s'annulent, graphes fusionnés, vidages, triplets de la base énoncés, `rdf:_n`, incohérence, vocabulaire qui entre au dictionnaire, état ancien) et `maintained_answers_are_recomputed_answers` — CA-INF-11. | Réponses du moteur incrémental, servi par un dépôt à journal, et réponses du moteur de référence, sans dépôt : mêmes lignes, mêmes refus, mêmes messages. Les essais ciblés vérifient aussi **quel chemin** a été pris : mise à jour, ou repli. |
| Jonction | Essais unitaires de `entailment.rs`. | Partage du socle et du budget ; fusion des couches ; abandon sous budget ; abandon d'un retrait trop coûteux. |
| Dépôt | Essais unitaires de `rusted-store`. | Bornes du journal ; ce qu'il retient ; fermetures d'états différents ; fermeture plus ancienne que le journal ; validation manquée. |
| Magasin | Scénarios, joués dans les deux modes de stockage : `maintained_stores_answer_like_recomputing_stores` — CA-INF-12 —, 26 écritures par tous les chemins d'écriture ; écritures courantes sans recalcul ; replis ; mémoire ; lecteurs pendant les écritures. | Deux magasins, un par moteur, recevant les mêmes écritures : mêmes exports sous chaque régime après chaque écriture ; et un magasin neuf chargé des mêmes triplets. |
| W3C | Les 40 tests `sparql11/entailment`. | Chaque test est joué sous chacun des deux moteurs et ne passe que si les deux rendent le résultat attendu — CA-INF-13. |
| Échelle | `bench/maintenance.py`. | Après une suite d'écritures sur le jeu de type LUBM, tout ce que rendent les deux serveurs, par une empreinte indépendante de l'ordre — CA-INF-12. |

**Mutations** (CA-INF-14). Le catalogue de `mutation.rs` gagne 26 altérations : dix du moteur (retrait non
propagé, triplet retiré non redérivé, triplet devenu explicite gardé parmi les déduits, recherche de preuve
supprimée, preuves circulaires admises, propagation arrêtée au premier tour, mémo jamais vidé, axiomes du
graphe non ajoutés, non retirés, perdus), douze de la jonction (bilan des modifications faussé de quatre
façons, quatre replis ignorés, deux listes non tenues, écritures de la transaction ignorées, fermeture d'un
état de travail déposée) et quatre du dépôt (journal troué, transaction de contenu inconnu, journal qui
oublie ce dont une fermeture a encore besoin, fermeture mise à jour par un journal qui ne remonte pas
jusqu'à elle) ; l'ancienne mutation du dépôt (« fermeture périmée servie ») a été adaptée au nouveau dépôt.

Une première campagne a laissé **une survivante** : dans le bilan des modifications d'une fusion de graphes,
ne pas consulter, pour l'état de départ, les graphes où un triplet n'a pas changé. Elle n'a aucun effet
observable : elle fait seulement compter comme ajouté un triplet que la fusion contenait déjà par un autre
graphe, ce que la maintenance tolère — elle le confronte aux règles et ne trouve rien de neuf. La mutation a
été redéfinie pour porter aussi sur l'état d'arrivée — un triplet qui quitte un graphe alors qu'un autre le
garde est alors compté comme retiré — et l'essai des graphes fusionnés la détecte.

Bilan à la livraison de cette étape : 254 mutations, toutes détectées — 198 par les tests unitaires de
`rusted-inference`, 28 par les essais de la jonction SPARQL, 14 par les propriétés, 5 par les essais du
dépôt, 9 par les scénarios ; la campagne durait six minutes. Le catalogue a grandi depuis :
[`mesures/mutations.md`](mesures/mutations.md) donne le bilan courant.

**Intégration continue.** Les tests jouent les scénarios sous le moteur par défaut ; une étape les rejoue
sous le moteur de référence. Le travail `tenue` des campagnes joue `bench/maintenance.py` et échoue au
premier écart entre les deux moteurs.

## I6.7 Mesures

Rapport complet : [`mesures/maintenance.md`](mesures/maintenance.md), produit par `bench/maintenance.py` sur
le jeu de type LUBM de la version simple ([I5.5](05-planification.md#i55-mesures)). Machine : 2 cœurs,
3,8 Gio. Les durées sont des médianes sur trois exécutions de la suite d'écritures — une seule à vingt
universités ; elles dépendent de la machine. Elles ont été relevées sur le commit `867693e` ; le commit de
code qui a suivi ne change que ce que le journal retient, et la suite a été rejouée une fois sur le code
final, à 1 et 20 universités : mêmes triplets, durées du même ordre (détail en tête du rapport).

### Requête qui suit une écriture

Vingt universités, 2 586 273 triplets explicites, mode mémoire. La requête compte les `ub:Person`, presque
tous déduits ; sans écriture, triplets déduits à jour, elle prend 9 ms. « Référence » : la version simple.

| Écriture | `rdfs` : référence | `rdfs` : incrémental | `rhodf` : référence | `rhodf` : incrémental |
|---|---:|---:|---:|---:|
| ajout de 3 triplets | 19,3 s | 9,8 ms | 6,9 s | 8,8 ms |
| retrait de ces 3 triplets | 18,4 s | 10,7 ms | 6,6 s | 8,6 ms |
| ajout de 3 000 triplets | 21,1 s | 19,0 ms | 7,3 s | 12,6 ms |
| retrait de ces 3 000 triplets | 18,5 s | 121 ms | 6,5 s | 56 ms |
| ajout de 30 000 triplets | 21,1 s | 107 ms | 7,3 s | 49 ms |
| retrait de ces 30 000 triplets | 18,0 s | 1,32 s | 6,5 s | 575 ms |
| retrait d'une sous-classe du schéma | 19,2 s | 1,69 s | 6,7 s | 772 ms |
| ajout de cette sous-classe | 18,5 s | 35 ms | 6,6 s | 34 ms |
| retrait d'un domaine du schéma | 18,1 s | 4,04 s | 6,2 s | 2,18 s |
| ajout de ce domaine | 17,7 s | 87 ms | 6,4 s | 126 ms |
| `INSERT … WHERE` sur des triplets déduits : l'écriture, puis la requête | 18,0 s, puis 19,8 s | 4,6 ms, puis 15,9 ms | 6,7 s, puis 7,3 s | 3,6 ms, puis 9,3 ms |
| `DELETE … WHERE` sur des triplets déduits : l'écriture, puis la requête | 19,9 s, puis 18,1 s | 3,3 ms, puis 28,2 ms | 7,3 s, puis 6,5 s | 2,4 ms, puis 10,1 ms |

Ce que ces chiffres disent :

- **Écrire quelques triplets ne coûte plus rien de mesurable** à la requête qui suit : la mise à jour se perd
  dans les 9 ms de la requête, là où la version simple recalculait pendant 18 secondes. Le gain est de trois
  ordres de grandeur.
- **Ajouter** coûte, en mode mémoire, 3 à 5 µs par triplet sous `rdfs`, 1,4 µs sous `rhodf` : la requête qui
  suit l'ajout de 30 000 triplets répond en un dixième de seconde.
- **Retirer coûte dix fois plus qu'ajouter** : 28 à 37 µs par triplet retiré sous `rdfs`, 15 à 17 µs sous
  `rhodf`. Il faut chercher une preuve à chaque conséquence de chaque triplet retiré.
- **Un retrait dans le schéma** se paie au nombre d'instances qu'il touche : 1,7 s pour une sous-classe,
  4 s pour le domaine d'une propriété que portent 220 000 personnes — chacune reste une `ub:Person` par
  ailleurs, et il faut l'établir pour chacune. C'est le cas le moins favorable de la suite ; il reste plus de
  quatre fois plus rapide que la version simple. L'ajout correspondant coûte un dixième de seconde.
- **Les mises à jour qui raisonnent** (`INSERT … WHERE`, `DELETE … WHERE` sous inférence) ne recalculent
  plus rien : quelques millisecondes au lieu de 18 secondes — deux fois 18 secondes, en comptant la requête
  qui suivait.

### Premier calcul

À la première requête sous inférence, le moteur incrémental calcule tout, par le calcul semi-naïf.

| Universités, mode | Triplets explicites | `rdfs` : référence | `rdfs` : incrémental | `rhodf` : référence | `rhodf` : incrémental |
|---|---:|---:|---:|---:|---:|
| 1, mémoire | 127 092 | 758 ms | 233 ms | 226 ms | 175 ms |
| 5, mémoire | 555 124 | 3,52 s | 1,08 s | 1,18 s | 693 ms |
| 20, mémoire | 2 586 273 | 18,2 s | 5,66 s | 6,43 s | 3,70 s |
| 1, disque | 127 092 | 1,20 s | 369 ms | 500 ms | 193 ms |

Trois fois plus rapide sous `rdfs` — 2 µs par triplet explicite au lieu de 6 à 7 —, une fois et demie sous
`rhodf` — 1,3 à 1,4 µs au lieu de 2 à 2,5 —, dont le point fixe naïf est déjà peu coûteux : seize règles,
trois tours.

### Là où il n'y a pas de gain

- **Retirer une grande part du graphe.** Par triplet, retirer coûte de 11 fois (`rhodf`) à 18 fois (`rdfs`)
  ce que coûte le calcul complet : entre un onzième et un dix-huitième du graphe, les deux se valent. Le
  repli est pris en deçà, à un vingt-quatrième. À 5 universités, le retrait de 30 000 triplets — 5 % du
  graphe — fait donc recalculer : 1,07 s sous `rdfs`, le prix du premier calcul (1,08 s) ; 0,71 s sous
  `rhodf`. Une première série de mesures avait le seuil à un seizième : la mise à jour était alors tentée.
  Sous `rhodf` elle aboutissait, en 0,45 s. Sous `rdfs` elle épuisait le travail permis juste avant
  d'aboutir, et finissait par un calcul complet : 1,97 s, près du double. C'est ce qui a fait abaisser le
  seuil : mieux vaut renoncer d'emblée, au prix du premier calcul, que tenter au bord de l'équilibre. À
  20 universités, les mêmes 30 000 triplets ne sont que 1 % du graphe : ils sont retirés par mise à jour
  (1,32 s contre 5,7 s).
- **Un mot du vocabulaire RDFS employé pour la première fois, un graphe vidé d'un bloc, un graphe
  incohérent** : calcul complet, au prix du tableau « Premier calcul ».
- **Au redémarrage** : à cette étape, rien n'est gardé sur disque. C'est ce que l'étape 2 a changé
  ([I7.7](07-sauvegarde-des-triplets-deduits.md#i77-mesures)).

### Mémoire

Mémoire résidente des serveurs à la fin de la suite d'écritures :

| Universités | `rdfs` : référence | `rdfs` : incrémental | `rhodf` : référence | `rhodf` : incrémental |
|---|---:|---:|---:|---:|
| 1 | 204 Mio | 117 Mio | 125 Mio | 98 Mio |
| 5 | 478 Mio | 249 Mio | 383 Mio | 194 Mio |
| 20 | 558 Mio | 631 Mio | 547 Mio | 458 Mio |

Le moteur incrémental garde davantage que l'autre — le journal, les couches — et n'occupe pourtant plus de
mémoire que dans un cas sur six, de 13 %. L'explication la plus probable, non vérifiée : il alloue beaucoup
moins, ne reconstruisant pas tous les triplets déduits à chaque écriture, et la mémoire qu'un processus a
prise lui reste en général acquise.

### Mode disque

À une université, sous le moteur incrémental, les durées du mode disque vont de 1,1 à 1,7 fois celles du
mode mémoire : les triplets déduits sont en mémoire dans les deux modes, seule la lecture des triplets
explicites change. Le rapport complet les donne ; aucune mesure n'a sollicité un vrai disque.

### Justesse à l'échelle

À la fin de chaque suite d'écritures, le script compare tout ce que rendent les deux serveurs — triplets
explicites et déduits — par une empreinte indépendante de l'ordre : les deux moteurs rendent les mêmes
180 953 triplets sous `rdfs` et 159 270 sous `rhodf` à une université (dans les deux modes de stockage),
788 875 et 694 956 à cinq, 3 671 654 et 3 237 689 à vingt.

### Sans inférence

`bench/compare_bench.py`, l'exécutable de `main` avant cette étape contre celui de la branche, neuf
exécutions de chacun, sans inférence : aucune mesure porteuse d'un objectif ne se dégrade de plus de 3 %
(seuil : 10 %), et les écarts sont dans le bruit — étendues recouvrantes. La transaction d'un triplet, que
l'observateur des validations aurait pu ralentir, est mesurée à 6,2 µs contre 6,3. Rapport :
[`mesures/sans-inference-tenue-a-jour.md`](mesures/sans-inference-tenue-a-jour.md). Les 439 tests d'avant
cette étape passent toujours, parmi les 483 d'aujourd'hui, et les suites du W3C donnent le même décompte
(2800 réussis, 30 ignorés, dans les deux modes).

## I6.8 Bilan des critères d'acceptation

| Id | Critère | Résultat |
|---|---|---|
| CA-INF-10 | Moteur : fermeture maintenue = fermeture recalculée | ✅ 8 100 changements comparés à chaque exécution des tests (100 graines) ; 108 054 sur 1 334 graines, rejouées sur le code final : aucun écart |
| CA-INF-11 | Requêtes : mêmes réponses, mêmes refus, mêmes messages | ✅ 9 130 comparaisons à chaque exécution des tests (120 graines), dont 610 refus ; 226 969 sur 3 000 graines, rejouées sur le code final, dont 19 998 refus : aucun écart — 101 236 fermetures mises à jour, 87 433 calculées de zéro |
| CA-INF-12 | Magasin : mêmes triplets après chaque écriture, par tous les chemins ; à l'échelle | ✅ 26 écritures, quatre régimes, deux modes de stockage : mêmes exports après chacune ; toutes les quatre écritures, mêmes aussi que ceux d'un magasin neuf chargé des mêmes triplets. À l'échelle : mêmes 3 671 654 triplets sous `rdfs`, 3 237 689 sous `rhodf`, à vingt universités ([I6.7](#i67-mesures)) |
| CA-INF-13 | Tests du W3C et scénarios sous les deux moteurs | ✅ 2800 réussis, 0 échec, 30 ignorés dans chaque mode de stockage, les 40 tests `sparql11/entailment` joués sous chacun des deux moteurs ; 25 scénarios, deux modes, deux moteurs : 100 réussis |
| CA-INF-14 | Mutations | ✅ 254 mutations, toutes détectées, dont les 26 de cette étape |
| CA-INF-15 | Sans inférence, rien ne change | ✅ aucun des 439 tests d'avant n'a été retiré ni retouché, tous passent ; même décompte du W3C ; au banc, aucune mesure porteuse d'un objectif au-delà de 3 % (seuil : 10 %) |
| CA-INF-16 | Gain mesuré et publié, avec les cas sans gain | ✅ [I6.7](#i67-mesures), [`mesures/maintenance.md`](mesures/maintenance.md) |

## I6.9 Ce qui reste

- **Au redémarrage, tout est à recalculer** : les triplets déduits ne sont pas sur disque. C'était l'objet de
  l'étape 2, livrée depuis : [I7](07-sauvegarde-des-triplets-deduits.md).
- **Les retraits de schéma restent coûteux** quand ils touchent beaucoup d'instances : il faut chercher une
  preuve à chacune de leurs conséquences. L'ordre d'examen des règles est celui de la table du régime ; un
  ordre choisi d'après le fait à prouver ferait mieux.
- **Deux tiers des triplets déduits sous `rdfs`** — `rdf:type rdfs:Resource`, triplets sur les littéraux —
  se répondraient par calcul au lieu d'être stockés et maintenus ([I5.6](05-planification.md#i56-feuille-de-route)).
  C'était la matière du chaînage arrière (étape 3), livré depuis ([I8](08-chainage-arriere.md)) : sous ce
  moteur-là aucun triplet déduit n'est gardé ; sous celui-ci, tous le restent.
- Le journal n'est pas imputé au plafond de mémoire de l'inférence ; il est borné à part (une trentaine de
  mégaoctets).
- Les replis sont comptés (`Store::entailment_activity`) mais le serveur ne les expose pas.
