# I7. Inférence — sauvegarde des triplets déduits

> Chantier « inférence », document 7/8 : deuxième étape de la **version optimisée**. Elle s'appuie sur la
> première ([I6](06-maintenance-incrementale.md)), dont elle garde le moteur, le dépôt et le vocabulaire.

## I7.1 Objet

Depuis la première étape, les triplets déduits d'un graphe sont tenus à jour tant que le processus vit. Un
redémarrage les perd : la première requête sous inférence qui le suit les recalcule tous — 6,7 s pour
2,6 millions de triplets en mode mémoire, 9,0 s en mode disque ([I7.7](#i77-mesures)). Et la commande
`rusted query`, qui ouvre le magasin, répond et s'arrête, les recalcule à chaque appel.

Cette étape les **sauvegarde**. Dans un magasin durable, les triplets déduits de chaque graphe complété sont
écrits dans un fichier du dossier du magasin. Après un redémarrage, ils sont relus, puis portés à l'état
courant par ce que le journal du magasin rapporte depuis leur écriture — avec le moteur de la première
étape. Sur le même jeu de données, la première requête sous inférence d'un serveur redémarré répond en une
dizaine de millisecondes, et son démarrage s'allonge de 0,3 s en mode disque, de 0,75 s en mode mémoire ; une
commande `rusted query` répond en 0,29 s au lieu de 7,9 s en mode disque, en 0,85 s au lieu de 6,0 s en mode
mémoire. Ce que cela coûte, et les cas sans gain, sont en [I7.7](#i77-mesures).

L'étape était annoncée comme « triplets déduits persistants en mode disque ». Le périmètre retenu avec le
commanditaire avant de commencer est celui d'une **sauvegarde** : elle vaut pour les deux modes de
stockage, et les triplets déduits restent servis depuis la mémoire.

Ce qui ne change pas :

- **les réponses** : ce sont celles d'un magasin qui recalcule tout — c'est le critère d'acceptation, et
  l'appareil de vérification de cette étape le contrôle ([I7.6](#i76-vérification)) ;
- **le statut des triplets déduits** : ils ne font pas partie des données. Rien n'est écrit dans les index
  du magasin ; les fichiers ne sont qu'une copie de ce qui se recalcule, et les supprimer ne perd rien ;
- **le chemin des requêtes** : elles lisent, comme avant, une fermeture en mémoire. Le fichier n'est lu que
  si la mémoire ne la tient pas ;
- l'inférence reste désactivée par défaut, et un magasin qui ne l'emploie pas n'écrit aucun de ces fichiers.

Avancement de la version optimisée :

| Étape | Contenu | État |
|---|---|---|
| 1 | Tenue à jour des triplets déduits, en mémoire | [I6](06-maintenance-incrementale.md) |
| **2** | **Sauvegarde des triplets déduits : plus de calcul au redémarrage** | ce document |
| 3 | Chaînage arrière : répondre sans fermeture | [I8](08-chainage-arriere.md) |
| 4 | Requêtes nommées, réécriture des requêtes d'après le schéma | à faire |

## I7.2 Exigences

| Id | Exigence |
|---|---|
| EF-INF-SAU-01 | Dans un magasin durable (`--location`), sous le moteur incrémental, les triplets déduits de chaque graphe complété — un graphe, ou la fusion de plusieurs — sont sauvegardés dans le dossier du magasin, sous les régimes `rdf`, `rdfs` et `rhodf`. |
| EF-INF-SAU-02 | Après un redémarrage — arrêt ordinaire ou arrêt brutal —, ils sont relus au lieu d'être recalculés, et portés à l'état courant du magasin par ce que son journal rapporte depuis leur écriture. |
| EF-INF-SAU-03 | Les réponses sont celles d'un magasin qui recalcule tout : mêmes triplets, mêmes refus pour incohérence, mêmes messages. |
| EF-INF-SAU-04 | Un fichier n'est jamais cru sur parole. Absent, tronqué, altéré, mal nommé, écrit par un autre magasin, par une autre construction du logiciel, sous d'autres règles, ou pour un état que le journal ne relie plus à l'état courant : il est écarté, et les triplets déduits sont recalculés. Aucun fichier ne peut fausser une réponse ni faire échouer une requête. |
| EF-INF-SAU-05 | Un fichier ne désigne jamais un état que le magasin pourrait perdre : l'état pour lequel il vaut est durable avant lui. |
| EF-INF-SAU-06 | Les triplets déduits sauvegardés traversent les points de contrôle et les compactages, demandés ou entraînés par une écriture, dans les deux modes de stockage. |
| EF-INF-SAU-07 | L'exploitant peut désactiver la sauvegarde (`--entailment-save off`) : rien n'est alors écrit ni relu. Supprimer les fichiers d'un magasin fermé ne perd aucune donnée. |
| EF-INF-SAU-08 | L'exploitant sait ce qui s'est passé : triplets déduits relus et durée de la relecture, au démarrage d'un serveur et dans les mesures d'une requête ; fichiers relus et réécrits par un point de contrôle ; décompte des fermetures relues et écrites. |
| EF-INF-SAU-09 | Le plafond de mémoire des triplets déduits (`--entailment-memory`) reste respecté : une relecture est imputée avant d'avoir lieu ; ce qui ne tient pas reste sur disque. |
| EF-INF-SAU-10 | Un magasin qui n'emploie pas l'inférence ne paie rien : aucun fichier ; à l'écriture, un coup d'œil. |
| EF-INF-SAU-11 | L'échec d'une écriture de fichier (disque plein, dossier inaccessible) ne fait échouer ni la requête ni l'écriture qui l'a entraînée. Après trois échecs d'affilée, le magasin cesse d'écrire ces fichiers jusqu'à sa réouverture, sans cesser de les lire. |
| EF-INF-SAU-12 | Un fichier ne porte jamais des triplets déduits d'une lecture incomplète : en mode disque, après une lecture en échec ([CI-R3](03-contraintes-techniques.md#i36-robustesse)), le magasin n'écrit plus aucun de ces fichiers jusqu'à sa réouverture. |

Limites assumées de cette étape :

| Id | Limite |
|---|---|
| EF-INF-LIM-03 (révisée) | Les triplets déduits sont tenus à jour tant que le processus vit, et **sauvegardés** dans un magasin durable sous le moteur incrémental. Ne le sont pas, et restent recalculés : ceux du régime `d` (EF-INF-LIM-05) ; ceux d'un graphe que la requête est seule à nommer (`FROM` un graphe que le magasin ne contient pas) ; ceux du moteur de référence, qui ne garde rien. |
| EF-INF-LIM-09 | **Écritures en mode disque.** Quand une écriture tronque le journal du magasin, les fichiers qu'elle périme sont réécrits dans la foulée, par le fil qui a validé : cette écriture attend. Sous un petit budget de stockage, où le journal est tronqué souvent, des écritures soutenues sont ralenties — à vingt universités sous un budget de 16 Mio, vingt écritures de 6 000 triplets prennent 2,5 s au lieu de 1,0 s ([I7.7](#i77-mesures)). |
| EF-INF-LIM-10 | **Ce que la mémoire ne tient pas ne traverse pas une troncature entraînée par une écriture** : un fichier que le processus n'a pas relu est alors périmé, et ses triplets déduits sont recalculés à la première requête qui les demande. (`rusted serve` relit tout au démarrage ; un point de contrôle demandé relit d'abord.) De même après un arrêt brutal survenu entre la troncature et la réécriture. |
| EF-INF-LIM-11 | **Démarrage et maintenance.** `rusted serve` relit avant d'écouter : son démarrage s'allonge du temps de la relecture. `rusted checkpoint` et `rusted optimize` relisent les fichiers, puis les réécrivent. |
| EF-INF-LIM-12 (révisée) | **Les fichiers ne passent pas d'une construction du logiciel à l'autre.** Un fichier n'est relu que par un exécutable fait des mêmes sources que celui qui l'a écrit ; sinon il est écarté, et les triplets déduits sont recalculés une fois. Toute modification des sources de `rusted-store` ou des *crates* dont elle dépend compte, même sans effet sur ce qui est déduit : voir « Ce que le fichier engage » ([I7.5](#i75-pourquoi-une-fermeture-relue-est-juste)). Jusqu'à la consolidation ([I7.10](#i710-consolidation)), seul un changement du numéro de version écartait les fichiers. |
| EF-INF-LIM-13 | **Place sur disque** : 24 octets par triplet déduit, pour chaque graphe complété et chaque régime interrogés, en plus des données. |

La limite EF-INF-LIM-04 demeure : les triplets déduits d'un graphe tiennent en mémoire. Le fichier est relu
en entier ; il ne sert pas à interroger ce que la mémoire ne peut pas contenir.

Critères d'acceptation :

| Id | Critère |
|---|---|
| CA-INF-17 | **Magasin rouvert.** À travers des écritures par tous les chemins, des arrêts, des arrêts brutaux, des points de contrôle et des compactages, le magasin qui sauvegarde ses triplets déduits rend ce que rend un magasin qui recalcule tout : sous chacun des trois régimes sauvegardés, graphe par graphe, refus compris ; dans les deux modes de stockage ; sous les réglages ordinaires, et sous des réglages où le journal est tronqué à presque chaque écriture. |
| CA-INF-18 | **Rien de recalculé pour s'être arrêté.** Sous les réglages ordinaires, les réouvertures ne font calculer aucune fermeture de plus qu'à un magasin qui ne s'arrête jamais. |
| CA-INF-19 | **Fichiers douteux.** Un fichier vidé, tronqué, allongé, altéré, étranger, mal nommé, en avance sur le journal, ou que le journal ne relie plus à l'état courant, n'est jamais cru : la réponse est celle du recalcul. |
| CA-INF-20 | Les tests du W3C et les scénarios d'inférence de l'étape précédente passent sans changement, sous les deux moteurs, dans les deux modes de stockage. |
| CA-INF-21 | **Mutations** : chaque altération délibérée de la sauvegarde fait échouer au moins un test. |
| CA-INF-22 | Sans inférence, rien ne change : mêmes résultats de tests, pas de ralentissement au banc. |
| CA-INF-23 | Le gain est mesuré et publié, avec les cas où il n'y en a pas ; à l'échelle, le serveur qui relit ses triplets déduits et celui qui les recalcule rendent les mêmes triplets. |

## I7.3 Où garder les triplets déduits

Quatre façons de faire ont été pesées.

| Option | Principe | Pourquoi elle est ou non retenue |
|---|---|---|
| Dans les index du magasin | Écrire les triplets déduits comme des quads, marqués, à côté des triplets explicites : la « matérialisation » de [I2.4](02-etat-de-l-art.md#i24-techniques). | Écartée à cette étape. Les triplets déduits cesseraient d'être à part : chaque lecture — requête sans inférence, export, décompte — devrait les filtrer ; le vocabulaire RDFS et les témoins, que les fermetures désignent par des identifiants privés ([I4.7](04-architecture-et-specifications-techniques.md#i47-jonction-avec-sparql)), devraient entrer au dictionnaire ; un graphe a une fermeture par régime, et une par fusion où il entre ; enfin chaque écriture devrait tenir ces quads à jour dans sa transaction, alors que la tenue à jour est paresseuse (I6.4) et ne coûte rien à qui n'interroge pas. C'est en revanche la voie pour des triplets déduits qui ne tiennent pas en mémoire ([I7.9](#i79-ce-qui-reste)). |
| **Une image par fermeture, à côté du magasin** | Écrire la fermeture telle qu'elle est en mémoire, dans un fichier ; la relire en entier. | **Retenue.** Rien ne change dans les index ni dans le chemin des requêtes : la fermeture relue *est* la fermeture en mémoire de la première étape. Le fichier est une copie, que l'on peut supprimer. Prix : un fichier se réécrit en entier, et la fermeture doit tenir en mémoire, comme avant. |
| Une image, plus un journal de ses mises à jour | Ajouter à l'image, au fil des écritures, les triplets déduits gagnés et perdus. | Écartée. Le journal du magasin dit déjà ce qui a changé dans les triplets explicites ; le moteur de la première étape en tire ce qui change dans les triplets déduits. Un second journal dirait la même chose, et il faudrait le garder cohérent avec le premier. Prix : au redémarrage, ce qui a changé depuis l'image est recalculé par mise à jour, non relu. |
| Sauvegarder à l'arrêt | Écrire les fermetures quand le magasin se ferme. | Écartée. Un arrêt brutal perdrait tout ; or un serveur ne s'arrête jamais autrement que par un signal. Les fichiers doivent valoir à tout instant : ils sont écrits pendant le service. |

La question qui reste est celle que tout cache sur disque doit résoudre : **pour quel état du magasin le
fichier vaut-il, et comment le savoir après un redémarrage ?** La réponse est dans le journal du magasin.

## I7.4 Architecture

```text
 requête sous inférence, état n                       validation d'une écriture
        │                                                    │
        ▼                                                    ▼
 fermeture de n en mémoire ? ── oui ─▶ sert           enregistrement au journal du magasin
        │ non                                                │
        ▼                                                    ▼
 fermeture d'un état k < n en mémoire ?               le journal a-t-il été tronqué ?
        │ non              │ oui                         │ non        │ oui
        ▼                  ▼                             ▼            ▼
 fichier closure-…bin ?   mise à jour (I6.4)           rien      fermetures dont le fichier est
        │ oui     │ non                                           dépassé : mises à jour, puis
        ▼         ▼                                               réécrites, par le fil qui valide
 en-tête : clé,  calcul complet (I6.4)
 position p
        │
        ▼
 le journal mène-t-il de p à n ? ── non ─▶ fichier écarté, calcul complet
        │ oui : ce qui a changé de p à n
        ▼
 image relue, somme de contrôle vérifiée
        │
        ▼
 Closure::resume : rattrapage par mise à jour (I6.4)
        │
        ▼
 fermeture de n, déposée ─▶ à la fin de l'évaluation : passe de sauvegarde
```

### Désigner un état : les positions du journal

En mémoire, une fermeture vaut pour un état que désigne son numéro (`Snapshot::version`, I6.4). Ce numéro
repart de zéro à chaque ouverture : il ne peut rien désigner d'une ouverture à l'autre. Le stockage a donc
reçu une désignation qui survit au processus, sans rapport avec l'inférence elle-même.

Un magasin durable est, à tout instant, ce que disent ses fichiers de référence — le point de contrôle en
mode mémoire, le manifeste et les tranches en mode disque — complété par les enregistrements de son journal,
un par transaction validée. La **position** atteinte dans le journal désigne donc un état :

- `Snapshot::journal()` rend, pour l'état lu, un `JournalState` : sa position (`JournalPosition` : numéro du
  fichier de journal, longueur atteinte, **condensé** des enregistrements qui précèdent), le numéro du plus
  ancien fichier de journal conservé, et le condensé de départ du fichier courant ;
- le condensé enchaîne la longueur et la somme de contrôle de chaque enregistrement. Il part d'une valeur qui
  dépend, en mode mémoire, du point de contrôle que le journal complète ; en mode disque, d'un nombre tiré
  au hasard à la création du magasin, et du numéro du segment. Deux histoires différentes qui mèneraient au
  même fichier et à la même longueur — un journal dont la fin a été perdue puis réécrite autrement, le
  journal d'un autre magasin — n'ont pas le même condensé : une position prise dans l'une n'est pas reconnue
  dans l'autre ;
- `Storage::journal_changes(position, état, limite)` relit le journal de la position à l'état et rend ce
  que chaque transaction a changé — les mêmes modifications normalisées que reçoit l'observateur des
  validations (I6.4). Ou bien `Later` : la position est postérieure à l'état. Ou bien `Lost` : le journal
  n'y passe pas, ou ne le dit plus, ou pas dans la limite demandée ;
- `Storage::sync_journal(position)` rend le journal durable jusqu'à une position, quel que soit le réglage
  de synchronisation du magasin ;
- l'observateur des validations est prévenu une seconde fois, **après** la publication de l'état et hors du
  verrou de l'écrivain (`CommitObserver::published`) : il peut alors lire le magasin et prendre son temps
  sans retenir les autres écritures.

Un **point de contrôle** tronque le journal : les positions prises avant lui ne désignent plus rien
(`Lost`). C'est le cas quand on le demande (`rusted checkpoint`, `rusted optimize`), et quand une écriture
l'entraîne :

| Mode | Ce qui tronque le journal pendant une écriture |
|---|---|
| mémoire | Le journal a atteint 64 Mio, ou la transaction est trop volumineuse pour y être écrite : le magasin est réécrit en entier dans un point de contrôle, et un nouveau journal commence. |
| disque | Tous les niveaux volatils des index ont rejoint les fichiers d'index : les segments de journal antérieurs sont supprimés avec l'installation du manifeste. La fréquence dépend du budget du stockage (`--storage-memory`) — rarement sous le budget par défaut, à presque chaque écriture sous un petit budget. |

### Le fichier

Un fichier par fermeture, dans le dossier du magasin : `closure-<clé>.bin`, où la clé est une empreinte de
64 bits du régime et des graphes (`closure-99b48319f7c73c61.bin` pour le graphe par défaut sous `rdfs`).

```text
en-tête   « RSTDCLOS », format du fichier (2)
          empreinte des sources du logiciel qui a écrit le fichier (I7.5)
          régime ; graphes (leurs identifiants ; 0 : le graphe par défaut)
          position de l'état dans le journal : fichier, longueur, condensé
          CRC-32 de l'en-tête
image     format de l'image ; version du logiciel ; régime
          empreinte de la théorie : règles, axiomes, types, triplets de la base, identifiants compris
          propriétés rdf:_n du graphe ; triplets de la base énoncés par le graphe (I6.4)
          contradiction, s'il y en a une : son message
          nombre de mises à jour ; travail du dernier calcul complet (I6.4, « Replis »)
          triplets déduits, dans l'ordre sujet, prédicat, objet : trois identifiants de 8 octets chacun
fin       CRC-32 de tout ce qui précède
```

Il pèse 24 octets par triplet déduit, plus quelque 150 octets : 2 133 490 octets pour les 88 889 triplets
déduits d'une université sous `rdfs`, 40 Mio pour les 1 755 668 de vingt universités. En mémoire, la même
fermeture en occupe le triple : les trois ordres de tri. Le fichier n'en porte qu'un ; les deux autres sont
refaits par tri à la relecture, l'un d'eux dans un second fil d'exécution quand la fermeture est grande.

Le fichier ne contient ni les triplets explicites, ni la base du régime — quelques centaines de triplets,
recalculés à chaque ouverture —, mais il porte l'**empreinte** de la théorie sous laquelle il a été écrit,
et, depuis la consolidation, celle des sources du logiciel qui l'a écrit.
Les termes y sont désignés par leurs identifiants du dictionnaire, qui valent d'une ouverture à l'autre.

Un fichier est remplacé d'un coup : écrit sous un nom temporaire (`closure-<clé>.tmp`), synchronisé sur le
disque si le magasin synchronise son journal, puis renommé. Avant cela, le journal est rendu durable jusqu'à
la position que le fichier désigne (EF-INF-SAU-05) : un fichier ne doit pas survivre à une panne du système
à laquelle son état ne survivrait pas.

### Quand un fichier est écrit

Trois occasions, et jamais à la fermeture du magasin :

1. **À la fin d'une évaluation** — requête, mise à jour, export — qui a déposé une fermeture : calculée,
   mise à jour ou relue (`Inference::save_due`). La passe a lieu dans le fil qui a évalué, une fois les
   résultats produits, que l'évaluation ait abouti ou non. Une fermeture du dépôt est alors écrite si elle
   n'a pas de fichier ; si elle a été recalculée de zéro depuis qu'il a été écrit ; si le journal du magasin
   ne relie plus le fichier à elle ; ou si le fichier a pris du **retard** — le journal a reçu, depuis son
   écriture, autant d'octets qu'il en pèse, sans descendre sous 64 Kio ni dépasser 16 Mio. Jusqu'à 16 Mio,
   tenir un fichier à jour demande ainsi au plus autant d'écritures que le journal lui-même ; le plafond
   borne ce qu'une réouverture doit rattraper pour une fermeture que l'on interroge. Une requête qui trouve
   ses fermetures à jour ne paie qu'un coup d'œil.
2. **Après une validation qui a tronqué le journal**, dans les deux modes (`CommitObserver::published`,
   `Inference::save_overtaken`). Les fichiers écrits avant la troncature ne pourraient plus être rattrapés :
   chaque fermeture dont le fichier est ainsi dépassé est portée à l'état courant — mise à jour, jamais
   recalculée — puis réécrite, par le fil qui a validé, hors du verrou de l'écrivain. C'est ce qui fait
   retrouver les triplets déduits par la réouverture suivante même si aucune requête ne les redemande d'ici
   là. Si la fermeture n'est plus en mémoire, ou ne peut pas être mise à jour, son fichier est supprimé : il
   ne désigne plus rien.
3. **Autour d'un point de contrôle ou d'un compactage demandés** (`Store::checkpoint`, `Store::optimize`) :
   les fermetures sauvegardées que la mémoire ne tient pas sont d'abord relues, dans la limite du budget ;
   l'opération a lieu ; puis tous les fichiers dépassés sont réécrits comme en 2.

Entre deux de ces occasions, le fichier prend du retard sur le magasin : des écritures qu'aucune requête
sous inférence ne sépare n'y touchent pas. Elles ne paient donc rien — c'est la paresse de la première
étape (I6.4) —, et c'est la réouverture qui rattrape, par mise à jour, ce que la première requête aurait
rattrapé ([I7.7](#i77-mesures)). Le rattrapage est borné : au-delà de 2²⁰ quads modifiés, la limite du
journal du dépôt (I6.4), le fichier est écarté et la fermeture recalculée.

Une première version écrivait moins : en mode disque, un fichier dépassé par une troncature n'était réécrit
qu'à la requête sous inférence suivante. Un magasin arrêté avant cette requête recalculait à la réouverture ;
sur le scénario des réouvertures ([I7.6](#i76-vérification)), cela faisait calculer de 30 à 46 fermetures,
selon les réglages, au lieu de 21. La réécriture immédiate a été préférée ; son prix est la limite
EF-INF-LIM-09.

Une écriture qui échoue laisse en place le fichier précédent et n'est signalée à personne : rien n'en dépend.
Trois échecs d'affilée arrêtent les écritures jusqu'à la réouverture (EF-INF-SAU-11).

**Jamais après une lecture en échec** (EF-INF-SAU-12). En mode disque, une lecture qui échoue tronque le
parcours en cours : ce qui en est déduit est incomplet. La requête échoue, et le magasin refuse tout jusqu'à
sa réouverture (CI-R3) — la fermeture incomplète qu'il tient en mémoire ne sert donc à personne. Un fichier,
lui, survivrait à la réouverture. Toute écriture de fichier consulte donc d'abord le verrou de défaillance du
stockage (`Inference::write`) ; il est armé à l'instant où la lecture échoue, donc avant que la fermeture
existe. Les fichiers écrits jusque-là restent bons : ils l'ont été par un magasin dont aucune lecture n'avait
échoué.

### Quand un fichier est relu

À la première requête qui demande une fermeture que la mémoire ne tient pas (`SnapshotCache::reload`), ou
d'avance, pour toutes celles qui valent encore et tiennent dans le budget (`Store::reload_entailments`) :
`rusted serve` le fait avant d'écouter, pour que la première requête n'attende pas.

1. L'en-tête est lu et vérifié ; il doit nommer la fermeture demandée — le nom du fichier n'est qu'une
   empreinte.
2. Le journal est interrogé : `journal_changes`, de la position du fichier à l'état que lit la requête.
3. L'image est lue. Sa mémoire est imputée au budget avant d'être prise ; l'échéance de la requête est
   consultée entre deux paquets de triplets.
4. La somme de contrôle du fichier entier est vérifiée, avant tout emploi de ce qui a été lu.
5. La fermeture est portée à l'état lu par ce que le journal a rapporté (`Closure::resume`) : c'est la mise
   à jour de la première étape, avec tous ses replis (I6.4). Elle est alors déposée comme si elle venait
   d'être calculée.

| Ce qui arrive | Suite |
|---|---|
| Pas de fichier ; en-tête illisible ; en-tête d'une autre fermeture | Fichier supprimé s'il existe ; calcul complet. Le dépôt n'y retourne pas. |
| Le journal ne mène pas de la position du fichier à l'état lu (`Lost`) : point de contrôle passé, autre histoire, autre magasin, trop à rattraper | Idem. |
| Image d'un autre format, d'une autre version du logiciel, d'un autre régime, d'une autre théorie ; image malformée ; somme de contrôle fausse | Idem. |
| La fermeture ne peut pas être mise à jour jusqu'à l'état lu : un des replis de I6.4 (vocabulaire entré au dictionnaire, graphe vidé d'un bloc, retraits trop nombreux…) | Idem. |
| Le fichier vaut pour un état plus récent que celui que lit la requête (`Later`) | Fichier gardé ; cette requête calcule pour elle-même. |
| L'échéance de la requête passe pendant la relecture | Fichier gardé ; la requête échoue pour dépassement de délai, comme elle aurait échoué au calcul. |
| Le budget mémoire ne l'admet pas | Fichier gardé ; la requête échoue pour dépassement du plafond, comme elle aurait échoué au calcul. |

Une fermeture **recalculée** alors que son fichier existait le remplace à la passe de sauvegarde qui suit :
si aucune mise à jour ne menait de l'ancienne à la nouvelle, aucune n'y mènerait du fichier à la
réouverture, qui buterait sur le même obstacle. Sans cette règle, un graphe vidé puis rechargé était
recalculé à chaque réouverture.

À la première passe de sauvegarde de chaque ouverture, le dossier est débarrassé des restes d'écritures
interrompues et des fichiers qui ne serviront plus — illisibles, mal nommés, ou que le journal ne couvre
plus.

### Arrêts brutaux

Aucun fichier n'est écrit à l'arrêt : un arrêt brutal ne se distingue d'un arrêt ordinaire que par ce que le
magasin lui-même a perdu. Trois cas :

- **le processus est tué** : le journal garde tout ce qui a été validé. Le fichier vaut pour une position du
  journal ; la réouverture le relit et rattrape le reste ;
- **le processus est tué pendant une validation**, en mode disque : que la transaction soit perdue ou
  gardée, le fichier est relu et rattrapé. Il n'est écarté que si la validation a tronqué le journal et que
  l'arrêt précède la réécriture (EF-INF-LIM-10). Un essai arrête le magasin à chaque étape d'une
  validation — index écrits, journal écrit, manifeste prêt, manifeste installé, fin — et le vérifie ;
- **le système tombe** : il peut emporter la fin d'un journal que le magasin ne synchronise pas
  (`--no-sync`), et un fichier écrit après elle désignerait un état que le magasin n'a plus. C'est pourquoi
  le journal est rendu durable jusqu'à la position du fichier avant que celui-ci soit mis en place, quel
  que soit ce réglage. Si un fichier se trouvait malgré tout en avance sur le journal — un journal restauré
  d'une copie plus ancienne, par exemple —, le condensé de sa position le trahirait : il est d'abord laissé
  de côté (`Later`), puis écarté dès que le journal, reparti d'avant, repasse par la même longueur avec un
  autre contenu (`Lost`). Il n'est jamais cru.

### Concurrence

- Une seule passe de sauvegarde à la fois. Celle qui suit une évaluation n'attend pas : si une autre est en
  cours, elle est remise à l'évaluation suivante. Celle qui suit une troncature attend son tour.
- Les lecteurs ne sont jamais retenus : une passe de sauvegarde lit des fermetures immuables (I6.4,
  « Ensembles en couches »), et la réécriture qui suit une troncature a lieu après la publication de l'état,
  hors du verrou de l'écrivain. Seule l'écriture qui a tronqué le journal attend la fin de la réécriture.
- Une relecture et une passe de sauvegarde peuvent porter sur le même fichier. La relecture note ce que le
  dépôt savait du fichier avant de le lire ; si le dépôt en sait autre chose quand elle finit — un autre fil
  l'a écrit, relu ou écarté —, c'est cela qui fait foi : elle ne supprime ni n'enregistre rien.
- Une requête attardée, qui lit un état ancien, ne remplace jamais ce qui vaut pour un état plus récent : ni
  la fermeture que le dépôt tient, ni un fichier. Ce qu'elle calcule pour elle-même n'est alors pas gardé.

### Mémoire

La relecture impute au budget la mémoire de la fermeture avant de la prendre ; comme un calcul, elle fait
vider le dépôt une fois avant de renoncer. La relecture d'avance (`reload_entailments`, et celle qui précède
un point de contrôle demandé) ne vide jamais le dépôt : ce que personne n'attend ne chasse pas ce qui sert.
Une fermeture qui ne tient pas dans le budget reste sur disque, intacte, et attend un budget suffisant.

### Façade

```rust
StoreOptions       { entailment_save: bool, … }                  // défaut : true
Store::reload_entailments() -> usize                             // graphes complétés relus d'avance
EntailmentStats    { reloaded: bool, … }                         // relue du disque ; `duration` : sa relecture
EntailmentActivity { computed, updated, abandoned, reloaded, saved }
Store::checkpoint(), Store::optimize()                           // les fichiers les traversent
```

`rusted … --entailment-save on|off`, sur `query`, `update`, `dump`, `serve`, `checkpoint` et `optimize` ;
ces deux dernières commandes reçoivent aussi `--entailment-memory`, puisqu'elles relisent. Ce que disent les
commandes :

```text
rusted serve            triplets déduits relus du disque : 88889, pour 1 graphe complété, en 0.010 s
rusted checkpoint       triplets déduits sauvegardés : 1 graphe complété relu, 1 réécrit
rusted query --entailment-stats
                        inférence rdfs sur le graphe par défaut : 88889 triplets déduits, plus 181 de la base du régime ; relus du disque en 0.009 s, 6.1 Mio
```

Deux choix, que l'exploitant peut vouloir connaître :

- **`rusted query` écrit dans le dossier du magasin.** C'est ce qui permet à la commande suivante de relire
  au lieu de recalculer. Ce n'est pas nouveau en nature : ouvrir un magasin, même pour le lire, en prend le
  verrou et en touche déjà les fichiers. `--entailment-save off` l'évite.
- **`rusted serve --read-only` sauvegarde aussi.** L'option refuse les écritures des clients ; les triplets
  déduits ne sont pas des données, et leurs fichiers sont un cache que le serveur tient pour lui.

## I7.5 Pourquoi une fermeture relue est juste

Soit un fichier relu pour répondre à une requête qui lit l'état n. La fermeture servie est celle de n si
six choses sont vraies ; chacune est établie par un mécanisme, et gardée par des essais et des mutations
([I7.6](#i76-vérification)).

1. **Ce qui a été écrit était la fermeture d'un état p.** La fermeture écrite sortait d'un calcul complet,
   d'une mise à jour (I6.5), ou d'une relecture — juste elle-même, de proche en proche, par les conditions
   qui suivent. Et aucune lecture du magasin n'avait échoué pendant qu'elle était déduite : après une lecture
   en échec, plus rien n'est écrit (EF-INF-SAU-12).
2. **Le fichier est celui qui a été écrit.** Sa somme de contrôle couvre tout ce qui est lu, et elle est
   vérifiée avant que la fermeture serve. L'en-tête a la sienne : il est cru avant que l'image soit lue.
3. **Il a été écrit pour cette fermeture.** L'en-tête nomme le régime et les graphes, comparés à ce qui est
   demandé ; l'image porte l'empreinte de la théorie — règles, axiomes, types, base, avec leurs
   identifiants —, comparée à celle de la théorie d'aujourd'hui.
4. **L'état p est un état que ce magasin a eu, et que désigne la position du fichier.** Le condensé de la
   position dépend de tous les enregistrements qui la précèdent dans le journal et, par sa valeur de départ,
   du point de contrôle ou du magasin : `journal_changes` relit le journal et ne reconnaît la position que
   s'il y repasse. Et le fichier n'a été mis en place qu'une fois le journal durable jusqu'à p.
5. **Le journal rapporte exactement ce qui a changé de p à n.** Il rend une tranche par transaction
   validée, dans l'ordre, et rien s'il lui en manque une : les mêmes modifications normalisées que
   l'observateur des validations reçoit du vivant du processus.
6. **La mise à jour de p à n est juste.** C'est celle de la première étape : sa preuve est en I6.5, sa
   vérification en I6.6. La fermeture relue est, pour elle, une fermeture comme une autre — à ceci près
   qu'elle a perdu ses couches (I6.4), ce qui ne change pas son contenu.

La première condition manquait à la première rédaction de cette liste, et le contrôle correspondant au code :
voir les défauts trouvés en chemin ([I7.6](#i76-vérification)).

Les conditions 2 à 5 sont contrôlées à chaque relecture : ce qui manque à l'une d'elles mène au calcul
complet. La première et la dernière ne peuvent pas l'être à ce moment-là : elles tiennent à la façon dont le
fichier a été écrit, et à la mise à jour de la première étape.

**Ce que le fichier engage.** La première condition suppose juste le logiciel qui a écrit le fichier.
L'empreinte de la théorie détecte un changement de règles. Elle ne détecte pas une correction du *calcul* qui
laisserait les règles intactes : un fichier écrit avant la correction porterait des triplets que le code
corrigé ne déduirait plus, sans qu'aucune somme de contrôle le voie. Le numéro de version que porte l'image
— celui du paquet, `0.1.0` aujourd'hui — n'y suffit pas : il ne change pas d'un commit à l'autre.

Chaque fichier porte donc, dans son en-tête, l'**empreinte des sources** du logiciel qui l'a écrit, et n'est
relu que par un exécutable fait des mêmes sources (EF-INF-LIM-12).

- L'empreinte est calculée à la construction (`crates/rusted-store/build.rs`, `src/sources.rs`), sur les
  chemins et les contenus de tous les fichiers des répertoires `src/` de `rusted-store` et des cinq *crates*
  du dépôt dont elle dépend : `rusted-model`, `rusted-io`, `rusted-storage`, `rusted-inference`,
  `rusted-sparql`. Le dépôt n'a aucune dépendance extérieure : c'est tout le code qui calcule une fermeture,
  lit le magasin, ou décide pour quel état un fichier vaut. Un essai compare cette liste aux manifestes ; un
  autre, l'empreinte compilée aux sources présentes.
- Aucun tri n'est fait parmi ces sources. Dire lesquelles peuvent changer une fermeture demanderait d'en
  juger à chaque modification : c'est la discipline que l'empreinte remplace. Le prix est que **toute**
  modification — un commentaire, un essai unitaire rangé sous `src/`, un analyseur — écarte les fichiers :
  les triplets déduits sont alors recalculés une fois, à la première requête qui les demande.
- L'empreinte ne couvre ni le compilateur, ni les options de construction : deux exécutables faits des mêmes
  sources se relisent l'un l'autre.
- `rusted-store` ne se construit plus qu'à côté des autres *crates* du dépôt : ailleurs, la construction
  échoue plutôt que de produire une empreinte qui ne couvrirait pas tout.

Ce contrôle date de la consolidation qui a suivi cette étape ([I7.10](#i710-consolidation)). Avant elle,
entre deux constructions de même numéro de version, le garde-fou était une discipline — augmenter le numéro
de format de l'image (`IMAGE_FORMAT`, `crates/rusted-sparql/src/entailment.rs`) à chaque modification de ce
qui est déduit —, et c'était le point faible du dispositif : un oubli, et un magasin qui avait déjà servi
répondait faux, sans erreur. `IMAGE_FORMAT` ne dit plus que la forme de l'image. L'essai qui épingle l'image
d'une fermeture connue (`the_image_of_a_known_closure_is_pinned`) demeure : il signale un changement de ce
qui est déduit, voulu ou non ; plus rien ne dépend de ce qu'en fait la personne qui le lit.

Supprimer les fichiers `closure-*.bin` d'un magasin fermé reste toujours sûr.

**Ce que les contrôles ne font pas.** Ils protègent des accidents — panne, copie partielle, fichier d'un
autre magasin, journal restauré —, non d'une altération délibérée : un CRC-32 et un condensé de 64 bits ne
sont pas des empreintes cryptographiques, et l'empreinte des sources (FNV-1a, 64 bits) non plus. Qui peut
écrire dans le dossier d'un magasin peut de toute façon en modifier les données.

## I7.6 Vérification

L'oracle reste celui de la première étape ([I6.6](06-maintenance-incrementale.md#i66-vérification)) : **le
moteur de référence**, qui recalcule tout et ne garde rien — il n'écrit ni ne lit aucun fichier. Tout ce que
rend un magasin qui sauvegarde ses triplets déduits est comparé à ce que rend un magasin qui les recalcule.
S'y ajoute une question propre à cette étape : non seulement « la réponse est-elle juste ? », mais « par quel
chemin a-t-elle été obtenue ? » — un essai qui recalculerait tout en croyant relire passerait le premier
contrôle sans rien vérifier. Les essais comptent donc ce qui a été calculé, mis à jour, relu et écrit
(`Store::entailment_activity`).

| Niveau | Essai | Ce qu'il vérifie |
|---|---|---|
| Stockage | Essais de `journal.rs` (étendus). | Les positions : le journal relu d'une position à un état est confronté à ce que l'observateur des validations a reçu, dans les deux modes, à travers réouvertures, points de contrôle et changements de segment. Un journal altéré, amputé ou retiré ne relie plus rien ; une fin de journal réécrite autrement, la position d'un autre magasin, ne sont pas reconnues ; un point de contrôle, demandé ou entraîné par une validation, est annoncé à l'observateur et périme les positions antérieures ; la distance entre deux positions est ce que le journal a reçu. |
| Ensembles | `a_set_is_rebuilt_from_its_sorted_triples` (`index.rs`). | Un ensemble refait à partir de ses triplets triés est l'ensemble d'origine, ses trois ordres compris, de part et d'autre de la taille où le tri se partage entre deux fils ; des triplets mal triés ou répétés sont refusés. |
| Image | Sept essais de `entailment.rs` (`rusted-sparql`). | L'image d'une fermeture connue est épinglée, octet pour octet hors version et empreinte : un changement de ce qui est déduit ou écrit se voit ([I7.5](#i75-pourquoi-une-fermeture-relue-est-juste)). Une fermeture relue de son image est celle qui a été écrite — triplets déduits, état propre, mesures — et se met à jour comme elle ; la contradiction d'un graphe incohérent est gardée ; une image tronquée à chaque longueur, suivie d'octets en trop, d'un autre format, d'une autre version, d'un autre régime, ou dont les triplets sont échangés, répétés ou nuls, n'est pas relue ; un décompte démesuré ne fait rien réserver ; une image n'est relue que sous sa théorie ; la relecture est imputée au budget avant de rien réserver et se plie à l'échéance ; une fermeture relue est portée à l'état courant, ou déclarée à recalculer. |
| Fichier | Quatre essais de `saved.rs` ; `a_closure_file_says_what_it_holds`. | Noms stables d'une version à l'autre ; ce qui se sauvegarde et ce qui ne se sauvegarde pas ; seuil de réécriture ; recensement du dossier. Le fichier dit de quelle fermeture et de quel état il s'agit ; **un octet altéré, à chaque place du fichier tour à tour**, une troncature à chaque longueur, un octet de trop : il n'est plus relu. |
| Empreinte des sources | Cinq des six essais de `sources.rs` ; `the_fingerprint_of_the_sources_is_read_at_compile_time` (`saved.rs`). Ajoutés à la consolidation ([I7.10](#i710-consolidation)). | L'empreinte ne dépend pas de l'ordre dans lequel le système énumère les fichiers ; un fichier ajouté, retiré, renommé, déplacé ou modifié — fût-ce d'un commentaire — la change ; un répertoire manquant est une erreur, non une empreinte partielle ; sa valeur est épinglée sur un arbre d'essai. L'empreinte compilée est celle des sources présentes. La liste des *crates* couvertes est comparée aux manifestes, de proche en proche : une dépendance ajoutée et oubliée fait échouer l'essai. |
| Dépôt | Neuf essais de `rusted-store` (`closures.rs`), dont deux ajoutés à la consolidation. | Une requête attardée laisse en place le fichier d'un état plus récent, et ne dépose pas ce qu'elle calcule pour elle-même. Un fichier n'est réécrit qu'après son poids de journal : cent écritures, cent requêtes, de cinq à sept sauvegardes, de plus en plus espacées. Les points de contrôle, demandés ou entraînés par une validation, font réécrire les fichiers qu'ils dépassent, en mode disque aussi. **Arrêt à chaque étape d'une validation** du mode disque, que la transaction survive ou non, qu'elle tronque le journal ou non : le fichier est relu à bon escient, ou écarté. Après trois écritures de fichier manquées, le dépôt cesse d'essayer, et les requêtes n'en savent rien. **Lecture en échec** en mode disque, par un octet altéré dans chaque fichier d'index : la requête sous inférence échoue, aucun fichier n'est écrit, ni par elle, ni par la suivante, ni par un point de contrôle ; les fichiers d'index rétablis, le magasin rouvert recalcule et répond juste. **Lecture en échec hors d'un calcul** (ajouté) : le verrou de défaillance est armé alors qu'une fermeture est tenue, puis avant une relecture, puis avant un point de contrôle, un compactage et une relecture demandée — les réponses sont refusées, le fichier n'est jamais réécrit, et le magasin rouvert relit celui d'avant la défaillance, répond juste et sauvegarde de nouveau. **Fichier d'une autre construction** (ajouté) : un fichier forgé, valide en tout, qui porte une fermeture à laquelle il manque un triplet — sous l'empreinte de cette construction il est cru, et le magasin répond faux ; sous une autre il est écarté. |
| Magasin | Quinze scénarios (`tests/scenarios/inference/saved.rs`) et deux de magasins abîmés (`damaged.rs`), joués dans les deux modes de stockage, sous les deux moteurs. Trois d'entre eux datent de la consolidation. | Voir ci-dessous. |
| Exécutable | `entailment_save` (`rusted-cli`), dans les deux modes. | Rien n'est écrit sans inférence ni avec `--entailment-save off` ; la première requête calcule et écrit, la suivante relit et le dit ; une écriture par une commande sans inférence est rattrapée par le journal ; `checkpoint` et `optimize` relisent et réécrivent, et le disent ; sans la relecture — sauvegarde désactivée, plafond trop bas —, le fichier ne traverse pas le point de contrôle ; un fichier abîmé est écarté ; le serveur relit avant d'écouter, et le dit. |
| W3C, étape 1 | Suites du W3C ; scénarios de la première étape. | Mêmes résultats, sous les deux moteurs, dans les deux modes — CA-INF-20. En mode disque, ces essais ouvrent des magasins durables : ils sauvegardent désormais leurs triplets déduits au fil de leurs écritures, sous des réglages où le journal est tronqué à presque chacune. Un scénario a dû être retouché pour cette raison : voir le bilan ([I7.8](#i78-bilan-des-critères-dacceptation)). |
| Échelle | `bench/restart.py`. | Sur le jeu de type LUBM : après des écritures, un arrêt brutal (SIGKILL) et un redémarrage, le serveur qui relit ses triplets déduits et celui qui les recalcule rendent les mêmes triplets, par une empreinte indépendante de l'ordre — CA-INF-23. |

**Les scénarios.** Un magasin durable est suivi d'une ouverture à l'autre ; « arrêt » veut dire que le
magasin est lâché sans rien écrire de plus — il n'y a pas de fermeture propre —, « arrêt brutal » qu'il
continue sur une copie de son dossier prise pendant qu'il était ouvert.

| Scénario | Ce qu'il établit |
|---|---|
| `reopened_stores_answer_like_recomputing_stores_under_ordinary_settings` | **CA-INF-17, CA-INF-18.** Les 26 écritures du scénario de la première étape — par tous les chemins d'écriture — ; après chacune, tantôt rien, tantôt un arrêt, un arrêt brutal, un point de contrôle, un compactage, un point de contrôle suivi d'un arrêt ; puis, une fois sur deux, un second arrêt sans écriture. Après chaque étape, le magasin rend sous chacun des trois régimes sauvegardés, graphe par graphe, refus compris, ce que rend le magasin de référence. Vingt-six réouvertures : aucune fermeture calculée de plus que dans un magasin témoin qui ne s'arrête jamais — 21 de part et d'autre, dans chaque mode —, et 186 relues. |
| `reopened_stores_answer_like_recomputing_stores_under_tight_settings` | **CA-INF-17.** Le même, sous des réglages où le journal est tronqué à presque chaque écriture — par un point de contrôle en mode mémoire, par le manifeste en mode disque : les fichiers sont réécrits d'autant, et restent relus. En mode disque, deux fermetures de plus qu'au témoin sont calculées (23 contre 21) : celles d'un graphe supprimé puis recréé, dont le fichier, qu'aucune requête n'avait redemandé depuis la réouverture, n'a pas traversé la troncature suivante (EF-INF-LIM-10). |
| `saved_closures_are_read_back_after_a_restart` | Trois graphes, trois régimes : la réouverture relit tout, ne calcule rien, n'écrit rien, et répond de même. |
| `a_restart_resumes_from_the_journal_of_the_store` | Des écritures entre le fichier et l'arrêt : la fermeture relue est portée à l'état courant par le journal du magasin, sans recalcul. |
| `a_recomputed_closure_replaces_its_file` | Une fermeture qu'il a fallu recalculer remplace aussitôt son fichier : la réouverture suivante relit. |
| `saved_closures_go_through_checkpoints` | Point de contrôle et compactage : les fichiers les traversent, même ceux que l'ouverture n'avait pas demandés. |
| `files_the_journal_no_longer_reaches_are_set_aside` | Une ouverture qui ignore les fichiers écrit, puis tronque le journal : les fichiers sont écartés, les fermetures recalculées. |
| `damaged_files_are_never_trusted` | **CA-INF-19.** Fichiers vidés, tronqués de moitié, amputés d'un octet, allongés d'un octet, remplis d'autre chose, altérés dans l'en-tête, dans les triplets, dans la somme de contrôle, remplacés par ceux d'un autre magasin de même forme, rangés sous le nom d'un autre : la réponse est celle du recalcul, les fichiers redeviennent octet pour octet ce qu'ils étaient, la réouverture suivante relit. |
| `a_file_ahead_of_the_journal_is_not_trusted` | **CA-INF-19.** Le journal perd sa dernière transaction, les fichiers restent : ils ne sont pas crus — ni tels quels, ni quand le journal repasse par la même longueur avec une autre écriture. |
| `closures_over_budget_stay_on_disk` | Sous la moitié du budget nécessaire : la requête échoue comme au calcul, le fichier n'est pas touché ; le budget rétabli, il est relu. |
| `inconsistent_graphs_stay_refused_after_a_restart` | Un graphe incohérent reste refusé, avec le même message, sans recalcul ; réparé, il est recalculé. |
| `identifiers_in_files_survive_abandoned_transactions` | Les identifiants que portent les fichiers valent encore quand une transaction abandonnée en a créé d'autres entre-temps. |
| `nothing_is_written_unless_closures_are_kept` | Aucun fichier sans inférence, sous le régime `d`, pour un graphe que la requête est seule à nommer, ni sauvegarde désactivée. |
| `closures_are_saved_while_readers_and_a_writer_work` | Des lecteurs interrogent pendant qu'un écrivain modifie et demande des points de contrôle : chaque réponse est celle d'un état que le magasin a eu ; ce qui reste sur disque vaut pour le dernier. |
| `entailment_writes_nothing_into_the_store` | **[CI-C3](03-contraintes-techniques.md#i32-compatibilité).** Deux copies d'un même magasin, l'une interrogée sans inférence, l'autre sous les quatre régimes : leurs fichiers — ceux des fermetures exceptés — restent les mêmes octet pour octet, magasins ouverts, après un point de contrôle, puis fermés. Ajouté à la consolidation. |
| `damaged_stores_answer_right_or_not_at_all_under_ordinary_settings`, `…_under_tight_settings` | **[CI-R3](03-contraintes-techniques.md#i36-robustesse), EF-INF-SAU-12.** Un magasin est arrêté brutalement, ses dernières écritures dans le journal seul ; chacun de ses fichiers — ceux des fermetures exceptés — est altéré tour à tour : un bit inversé à neuf places, deux troncatures. Le magasin abîmé refuse de s'ouvrir, ou rend sous chaque régime sauvegardé la fermeture de ce qu'il rend sans inférence — calculée à part par le moteur de référence —, ou une erreur. Puis ses fichiers sont remis en état, ceux des fermetures laissés tels que la session abîmée les a laissés : il répond comme s'il n'avait jamais été abîmé. Le tout pour des fichiers de fermetures en retard sur le journal, à jour, puis absents. Ajoutés à la consolidation. |

Sous le moteur de référence, les mêmes scénarios vérifient l'inverse : rien n'est écrit ni relu, et chaque
réouverture recalcule.

**Mutations** (CA-INF-21). Le catalogue gagne onze altérations de la sauvegarde : écrire à chaque passe ; ne
jamais écrire ; ne pas réécrire après un point de contrôle ; ne pas remplacer le fichier d'une fermeture
recalculée ; laisser une requête attardée remplacer un fichier plus récent ; ne pas comparer la clé de
l'en-tête ; ne pas comparer l'empreinte de la théorie ; croire une position que le journal ne relie plus ; ne
pas rejouer le journal ; ne pas vérifier la somme de contrôle ; écrire après une lecture en échec. Bilan à la
livraison de l'étape : 265 mutations, toutes détectées. La consolidation en ajoute une douzième — relire le
fichier d'une autre construction du logiciel —, et une au dépôt des fermetures ; bilan à la consolidation :
267 mutations, toutes détectées. Le catalogue a grandi depuis
([I8.6](08-chainage-arriere.md#i86-vérification)) : [`mesures/mutations.md`](mesures/mutations.md) donne le
bilan courant.

Deux campagnes ont laissé **la même survivante** : ne pas comparer la clé de l'en-tête. La première fois,
l'essai rangeait bien un fichier sous le nom d'un autre, mais les deux graphes avaient des triplets déduits
voisins : la réponse fausse était la bonne. La seconde fois, le second graphe avait été refait pour que
l'erreur se voie — il nomme les termes du premier sans son schéma — et la mutation survivait encore : la
première passe de sauvegarde de l'ouverture débarrassait le dossier des fichiers mal nommés avant qu'aucune
requête les lise. L'essai interroge désormais le graphe en cause par la première requête de l'ouverture.
La leçon vaut au-delà : un essai de fichier douteux doit montrer que, sans le contrôle, la réponse serait
fausse.

**Défauts trouvés en chemin**, par ces essais ou en écrivant ce document, tous corrigés :

- **une fermeture déduite d'une lecture en échec était sauvegardée**, et la réouverture la croyait. En mode
  disque, une lecture qui échoue tronque un parcours et fait refuser toute requête jusqu'à la réouverture
  (CI-R3) — laquelle, avant cette étape, repartait sans aucun triplet déduit. Le fichier écrit entre-temps
  portait une fermeture incomplète : dans l'essai, les fichiers d'index rétablis, le magasin rouvert comptait
  0 membre d'une classe au lieu de 20 000, sans erreur. C'est le seul de ces défauts qui faussait une
  réponse. Il a été trouvé en relisant CI-R3 pour ce document, alors que tous les essais passaient : aucun ne
  faisait échouer une lecture sous inférence. Plus aucun fichier n'est écrit après une lecture en échec
  (EF-INF-SAU-12) ; un essai et une mutation gardent la règle ;
- une fermeture recalculée ne remplaçait pas son fichier : un graphe vidé puis rechargé était recalculé à
  chaque réouverture (règle de la lignée, I7.4) ;
- une relecture et une passe de sauvegarde concurrentes pouvaient supprimer le fichier que l'autre venait
  d'écrire : la relecture supprimait par nom, après coup (I7.4, « Concurrence ») ;
- en mode disque, une sauvegarde croisant une validation qui venait de remplacer le segment du journal
  comptait pour une écriture manquée, et trois d'affilée arrêtaient les sauvegardes : ce cas n'est plus
  compté ;
- une requête attardée, quand la mémoire ne tenait plus la fermeture, faisait remplacer le fichier d'un état
  plus récent par celui de l'état qu'elle lisait — sans réponse fausse, mais au prix d'un rattrapage plus
  long ensuite ;
- **hors de l'inférence**, dans le stockage en mode mémoire, et antérieur à cette étape : après un point de
  contrôle installé, si le journal qui le suit ne pouvait pas être créé, le magasin continuait d'écrire dans
  l'ancien journal, que la réouverture ignore — des transactions acquittées auraient été perdues. Lu dans le
  code, non reproduit avant la correction. Le magasin refuse désormais d'écrire jusqu'à sa réouverture, comme
  le faisait déjà le mode disque ; correction livrée à part, avec son essai.

La consolidation en a trouvé deux autres, par des essais écrits pour elle : [I7.10](#i710-consolidation).

**Intégration continue.** Les tests jouent les scénarios sous le moteur par défaut, puis sous le moteur de
référence. Le travail `tenue` des campagnes joue en outre `bench/restart.py` à une université, dans les deux
modes de stockage, et échoue si le serveur qui relit et celui qui recalcule ne rendent pas les mêmes
triplets. Depuis la consolidation, la campagne de mutations joue les scénarios dans les deux modes de
stockage : en mode mémoire, aucune lecture ne peut échouer.

## I7.7 Mesures

Rapport complet : [`mesures/sauvegarde.md`](mesures/sauvegarde.md), produit par `bench/restart.py` sur le jeu
de type LUBM des étapes précédentes ([I5.5](05-planification.md#i55-mesures)). Machine : 2 cœurs, 3,8 Gio.
Les durées sont des médianes sur trois exécutions, sauf mention ; elles dépendent de la machine, et aucune
n'a sollicité un disque lent. Elles ont été relevées sur le code du commit `1be03df` ; les deux commits de
code qui l'ont suivi dans cette étape ajoutent un essai, et un contrôle avant l'écriture d'un fichier — la
lecture d'un booléen (EF-INF-SAU-12).

### Redémarrage d'un serveur

Vingt universités : 2 586 273 triplets explicites, 1 755 668 triplets déduits sous `rdfs`. Le serveur calcule
les triplets déduits, reçoit vingt écritures de 6 000 triplets sans requête sous inférence entre elles, est
tué dès la dernière acquittée, puis relancé. « Prêt en » : du lancement à la première réponse ; la requête
qui suit compte les `ub:Person`, presque tous déduits.

| Mode de stockage | Sauvegarde | Prêt en | dont relecture | Première requête sous inférence | Du lancement à sa réponse |
|---|---|---:|---:|---:|---:|
| mémoire | désactivée | 631 ms | — | 6,73 s | 7,36 s |
| mémoire | active | 1,38 s | 757 ms | 10,9 ms | 1,39 s |
| disque | désactivée | 20,3 ms | — | 9,02 s | 9,04 s |
| disque | active | 336 ms | 316 ms | 14,7 ms | 0,35 s |
| disque, budget de 16 Mio | désactivée | 3,7 ms | — | 13,85 s | 13,85 s |
| disque, budget de 16 Mio | active | 245 ms | 241 ms | 10,7 ms | 0,26 s |

Sous `rhodf` (651 411 triplets déduits), du lancement à la réponse, sauvegarde désactivée puis active :
4,64 s puis 0,87 s en mode mémoire ; 5,99 s puis 0,13 s en mode disque ; 12,98 s puis 0,10 s sous le budget
de 16 Mio.

Ce que ces chiffres disent :

- **La première requête sous inférence ne recalcule plus rien** : une dizaine de millisecondes, le prix de la
  requête elle-même, au lieu de 7 à 14 secondes.
- **Le calcul est remplacé par une relecture au démarrage** : en mode disque, 0,32 s au lieu de 9,0 s de
  calcul, 29 fois moins ; sous un petit budget de stockage, où le calcul est le plus lent, 0,24 s au lieu de
  13,9 s, 57 fois moins. Le serveur répond à sa première requête sous inférence 0,35 s après son lancement au
  lieu de 9 s, et 0,26 s au lieu de 13,9 s.
- **En mode mémoire le gain est moindre** — 1,39 s au lieu de 7,36 s —, pour deux raisons. L'ouverture du
  magasin y coûte déjà 0,6 s : tout le point de contrôle est relu. Et la relecture y est plus longue : aucune
  des vingt écritures n'a tronqué le journal, donc le fichier n'a pas été réécrit, et le redémarrage rattrape
  d'un coup les 120 000 triplets écrits depuis.
- **La relecture a deux parts.** Lire le fichier : en mode disque, à vingt universités, 0,24 à 0,32 s pour
  un fichier de 45 Mio, soit deux millions de triplets déduits — de 0,12 à 0,16 µs par triplet. Rattraper ce
  qui a été écrit depuis, au prix de la mise à jour de la première étape : de l'ordre de 4 µs par triplet
  écrit sous `rdfs`, d'après les relectures du mode mémoire, qui rattrapent toutes 120 000 triplets — 448,
  518 et 757 ms à une, cinq et vingt universités, lecture du fichier comprise.

### Commandes

`rusted query`, processus entier, ouverture du magasin comprise, sous `rdfs` ; la requête compte les triplets
`rdf:type`. Les deux premiers calculs sont mesurés une fois.

| Universités, mode | Triplets déduits | Requête sans inférence | Premier calcul, sans sauvegarde | Premier calcul, sauvegardé | Requête suivante : relecture |
|---|---:|---:|---:|---:|---:|
| 1, mémoire | 88 889 | 23,4 ms | 269 ms | 284 ms | 41,3 ms |
| 1, disque | 88 889 | 17,8 ms | 354 ms | 347 ms | 20,2 ms |
| 5, mémoire | 378 369 | 124 ms | 1,30 s | 1,25 s | 176 ms |
| 5, disque | 378 369 | 9,1 ms | 1,34 s | 1,49 s | 62,4 ms |
| 20, mémoire | 1 755 668 | 515 ms | 5,96 s | 6,69 s | 851 ms |
| 20, disque | 1 755 668 | 34,2 ms | 7,94 s | 8,20 s | 287 ms |
| 20, disque, budget de 16 Mio | 1 755 668 | 37,2 ms | 13,02 s | 13,13 s | 316 ms |

- **Une commande ne recalcule plus ce que la précédente a calculé** : à vingt universités, 0,29 s au lieu de
  7,9 s en mode disque, 0,85 s au lieu de 6,0 s en mode mémoire — dont 0,5 s pour ouvrir le magasin.
- **Sauvegarder ne se distingue pas du bruit sur le premier calcul** : mesuré une fois, l'écart va de −4 % à
  +12 % sous `rdfs`, de −10 % à +11 % sous `rhodf`. L'écriture du fichier n'a pas été isolée ; relire puis
  réécrire les 40 Mio, ce que fait `rusted checkpoint`, prend 0,3 s en mode disque et 0,5 s en mode mémoire.
  Cette écriture a lieu dans le fil de la requête, après ses résultats : la requête qui calcule, et celle qui
  trouve son fichier en retard, rendent la main une fois le fichier écrit.
- Sous `rhodf`, à vingt universités : 136 ms au lieu de 5,50 s en mode disque, 646 ms au lieu de 4,11 s en
  mode mémoire.

### Là où il n'y a pas de gain, et ce que la sauvegarde coûte

- **Des écritures soutenues, en mode disque** (EF-INF-LIM-09). L'écriture qui tronque le journal met à jour
  les triplets déduits et réécrit leur fichier avant de rendre la main. Vingt écritures de 6 000 triplets,
  sous `rdfs` :

  | Universités, budget du stockage | Sans sauvegarde | Avec | Fichier réécrit | Écriture médiane | La plus longue |
  |---|---:|---:|---:|---:|---:|
  | 1, par défaut | 579 ms | 883 ms | 1 fois | 26,1 → 24,9 ms | 73 → 361 ms |
  | 5, par défaut | 740 ms | 1,27 s | 1 fois | 28,0 → 29,2 ms | 182 → 549 ms |
  | 5, 16 Mio | 1,15 s | 1,92 s | 10 fois | 43,3 → 105 ms | 189 → 252 ms |
  | 20, par défaut | 897 ms | 1,51 s | 1 fois | 31,5 → 28,5 ms | 250 → 727 ms |
  | 20, 16 Mio | 1,04 s | 2,51 s | 10 fois | 41,2 → 122 ms | 143 → 333 ms |

  Sous le budget par défaut, une écriture sur vingt attend : la plus longue dure de 0,36 à 0,73 s au lieu de
  0,07 à 0,25 s, et la suite dure de 1,5 à 1,7 fois plus longtemps. Sous un budget de 16 Mio, une écriture
  sur deux attend : l'écriture médiane est multipliée par 2,4 à 3, et la suite dure 1,7 fois plus longtemps à
  cinq universités, 2,4 fois à vingt.
  Chaque réécriture porte tout le fichier — 45 Mio à vingt universités — : son coût croît avec le graphe, non
  avec l'écriture. C'est le prix de la réécriture immédiate (I7.4) ; qui écrit beaucoup et interroge peu sous
  inférence peut préférer `--entailment-save off`. En mode mémoire, aucune de ces écritures n'a tronqué le
  journal : la suite dure de 0,4 à 0,5 s avec ou sans sauvegarde, l'écart — de −18 % à +16 % — étant du bruit.
- **Un fichier en retard d'autant que le graphe.** À une université, en mode mémoire, les 120 000 triplets
  écrits depuis le fichier valent le graphe d'origine (127 092 triplets) : la relecture, rattrapage compris,
  prend 448 ms, et le serveur répond 556 ms après son lancement au lieu de 748 ms. Le gain n'est plus que
  d'un quart : rattraper coûte ici 3,6 µs par triplet écrit, recalculer 2,7 µs par triplet du graphe entier.
  Le cas est celui d'écritures qu'aucune requête sous inférence ne sépare : dès qu'une telle requête a lieu,
  la règle du retard fait réécrire le fichier (I7.4). Et le rattrapage est borné : au-delà de 2²⁰ quads
  modifiés, le fichier est écarté et la fermeture recalculée.
- **Le démarrage du serveur s'allonge** de la relecture (EF-INF-LIM-11) : 0,3 s en mode disque, 0,75 s en mode
  mémoire à vingt universités, pour chaque graphe complété et chaque régime qui ont un fichier — que des
  requêtes sous inférence suivent ou non.
- **`rusted checkpoint` et `rusted optimize` relisent et réécrivent** : à vingt universités, un point de
  contrôle passe de 4,7 ms à 296 ms en mode disque, de 0,76 s à 1,27 s en mode mémoire. `rusted optimize`
  n'a pas été mesuré.
- **Ce qui n'est pas sauvegardé reste recalculé** : le régime `d`, les graphes que la requête est seule à
  nommer, le moteur de référence (EF-INF-LIM-03) ; et ce qui est écarté — après un changement de version, ou
  une troncature que la mémoire n'a pas accompagnée (EF-INF-LIM-10, EF-INF-LIM-12).
- **Place sur disque** (EF-INF-LIM-13) : 2,0, 8,7 et 40,2 Mio sous `rdfs` à 1, 5 et 20 universités ; 0,7, 3,2
  et 14,9 Mio sous `rhodf`.

### Justesse à l'échelle

Après chaque redémarrage, le script compare tout ce que rendent le serveur qui a relu ses triplets déduits et
celui qui les a recalculés — triplets explicites et déduits — par une empreinte indépendante de l'ordre : les
mêmes 420 953 triplets sous `rdfs` et 359 270 sous `rhodf` à une université, 1 028 875 et 894 956 à cinq,
3 911 654 et 3 437 689 à vingt, dans tous les modes mesurés.

### Sans inférence

`bench/compare_bench.py`, l'exécutable de `main` avant cette étape (`6a3c8c6`) contre celui de la branche,
sans inférence, 25 exécutions de chacun : chaque mode de stockage est comparé deux fois. Puis, parce que
25 exécutions ne départagent pas des écarts de quelques pour cent, le banc entier repris sur 100 exécutions de
chacun, dans chaque mode, avec un intervalle de confiance à 95 % pour chaque rapport. Rapport :
[`mesures/sans-inference-sauvegarde.md`](mesures/sans-inference-sauvegarde.md).

- **Une comparaison sur quatre dépasse le seuil de 10 %**, sur une mesure : l'ouverture d'un magasin en mode
  disque après optimisation, 345 µs contre 309 (+12 %, étendues recouvrantes), pour un objectif de 200 ms. La
  seconde comparaison du même mode la donne à 300 µs contre 298 ; une reprise à part, sur 200 exécutions de
  chaque exécutable, à un rapport de 1,013 (de 0,957 à 1,054) ; la reprise du banc entier, à 0,951 (de 0,898
  à 0,998). Le dépassement n'est pas confirmé ; il est tenu pour du bruit.
- Les autres mesures porteuses d'un objectif restent à moins de 5 % dans les quatre comparaisons. Le parcours
  de tous les triplets en mode mémoire y est mesuré 4 à 5 % plus lent les deux fois ; la reprise ne le
  confirme pas (0,985, de 0,955 à 1,045).
- **Sur 100 exécutions, rien n'est plus lent en mode mémoire** — aucun rapport au-dessus de 1,015 — ; **en
  mode disque, deux mesures le sont de 2 à 3 %**, intervalle excluant l'égalité : le chargement N-Triples, de
  2,3 % (de 1,011 à 1,036), et un tri, de 2,6 % (de 1,011 à 1,040). Le parcours de tous les triplets y est 9 %
  plus rapide (de 0,888 à 0,941). La cause de ces écarts n'a pas été identifiée : le tri et le parcours ne
  passent par aucun code que cette étape modifie, et le chargement n'y gagne que des opérations en temps
  constant par transaction. Des écarts dans les deux sens, jusqu'à 9 % dans un code inchangé, font penser au
  placement du code dans l'exécutable ; cette hypothèse n'a pas été vérifiée.
- La prise d'un instantané, qui porte désormais la position du journal, coûte une demi-nanoseconde à une
  nanoseconde de plus : 33,5 ns contre 33,0 en mode mémoire, 34 contre 33 en mode disque.
- La transaction d'un triplet, que l'observateur des validations aurait pu ralentir, est inchangée — en
  mémoire, journalisée sans synchronisation, ou synchronisée en mode disque : égale à 3 % près dans les
  quatre comparaisons, rapports de 0,981 à 1,004 dans la reprise.

Les 483 tests d'avant cette étape passent toujours, parmi les 544 d'aujourd'hui — un seul a été retouché
([I7.8](#i78-bilan-des-critères-dacceptation)) —, et les suites du W3C donnent le même décompte (2800 réussis,
30 ignorés, dans les deux modes).

## I7.8 Bilan des critères d'acceptation

| Id | Critère | Résultat |
|---|---|---|
| CA-INF-17 | Magasin rouvert : mêmes réponses qu'un magasin qui recalcule tout | ✅ 26 écritures par tous les chemins, 26 réouvertures — arrêts et arrêts brutaux —, points de contrôle et compactages ; trois régimes, tous les graphes, refus compris ; deux modes de stockage, réglages ordinaires et réglages où le journal est tronqué à presque chaque écriture : mêmes triplets après chaque étape |
| CA-INF-18 | Rien de recalculé pour s'être arrêté | ✅ sous les réglages ordinaires, dans chacun des deux modes : 21 fermetures calculées par le magasin rouvert 26 fois, 21 par le magasin témoin qui ne s'arrête jamais ; 186 relues. Sous les réglages où le journal est tronqué sans cesse, le critère ne s'applique pas : 21 encore en mode mémoire, 23 en mode disque (EF-INF-LIM-10) |
| CA-INF-19 | Fichiers douteux jamais crus | ✅ dix façons d'abîmer ou de substituer un fichier, appliquées aux fichiers des trois régimes ; fichier en avance sur le journal ; fichier que le journal ne relie plus ; un octet altéré à chaque place d'un fichier, tour à tour : chaque fois la réponse du recalcul, puis des fichiers refaits |
| CA-INF-20 | Tests du W3C et scénarios de l'étape précédente, sous les deux moteurs | ✅ 2800 réussis, 0 échec, 30 ignorés dans chaque mode de stockage ; les 25 scénarios de l'étape précédente, deux modes, deux moteurs : 100 réussis. **Un scénario a été retouché**, `ordinary_writes_never_recompute`, en deux endroits. Il affirmait qu'avant la requête qui suit une écriture, les triplets déduits datent encore de l'état précédent : en mode disque, sous les réglages d'essai, l'écriture tronque le journal et les met à jour aussitôt (I7.4), et l'affirmation admet désormais les deux cas. Il comparait d'un bloc tous les compteurs d'activité : celui des fichiers écrits bouge à chaque troncature, et la comparaison porte désormais sur les fermetures calculées, mises à jour et abandonnées — plus une affirmation nouvelle, que rien n'est relu. Ce qu'il vérifie des réponses et de l'absence de recalcul n'a pas changé |
| CA-INF-21 | Mutations | ✅ 265 mutations, toutes détectées, dont les 11 de cette étape |
| CA-INF-22 | Sans inférence, rien ne change | ✅ aucun des 483 tests d'avant n'a été retiré, un seul retouché (CA-INF-20), tous passent ; même décompte du W3C ; au banc, une mesure du mode disque dépasse le seuil de 10 % dans une comparaison sur quatre (+12 %, étendues recouvrantes), ce que ni la seconde comparaison ni deux reprises, sur 200 puis 100 exécutions, ne confirment (rapports de 1,013 et de 0,951) ; les autres mesures porteuses d'un objectif restent à moins de 5 %. Sur 100 exécutions : rien de plus lent en mode mémoire ; en mode disque, le chargement et un tri plus lents de 2 à 3 %, le parcours de tous les triplets plus rapide de 9 %, sans cause identifiée ([I7.7](#sans-inférence)) |
| CA-INF-23 | Gain mesuré et publié, avec les cas sans gain ; mêmes triplets à l'échelle | ✅ [I7.7](#i77-mesures), [`mesures/sauvegarde.md`](mesures/sauvegarde.md) ; à vingt universités, mêmes 3 911 654 triplets sous `rdfs` et 3 437 689 sous `rhodf`, relus ou recalculés, dans les deux modes |

## I7.9 Ce qui reste

- **Des triplets déduits qui ne tiennent pas en mémoire.** Le fichier est relu en entier ; il ne sert pas à
  interroger ce que la mémoire ne peut pas contenir, et le plafond `--entailment-memory` reste la borne
  (EF-INF-LIM-04). Deux voies : les ranger dans les index du magasin (I7.3, première option), au prix de ce
  que cette option coûte ; ou lire le fichier sur place, par blocs — il faudrait alors y porter les trois
  ordres de tri, qu'il ne garde pas. Le chaînage arrière (étape 3) réduit d'abord ce qu'il y a à garder : deux
  tiers des triplets déduits sous `rdfs` se répondent par calcul ([I5.6](05-planification.md#i56-feuille-de-route)).
- **Les écritures du mode disque attendent la réécriture** (EF-INF-LIM-09), et ce que la mémoire ne tient pas
  ne traverse pas une troncature (EF-INF-LIM-10). Les deux limites ont la même cause : le journal du magasin
  est tronqué sans égard pour les fichiers qui en dépendent. Le remède est de laisser le stockage **retenir**
  les segments de journal dont un fichier a encore besoin, dans une limite donnée : la réécriture pourrait
  alors attendre la requête suivante, ou se faire dans un fil à part, et plus rien ne serait perdu. Cela
  touche à la reprise après arrêt brutal des deux modes de stockage ; ce n'est pas fait.
- **Un fichier se réécrit en entier**, 24 octets par triplet déduit, même pour un triplet de changé. La règle
  du retard borne ce coût à celui du journal ; un fichier fait d'une image et de ses mises à jour l'abaisserait
  (I7.3, troisième option), au prix d'un second journal. Aucune compression non plus : des triplets triés s'y
  prêteraient bien.
- **`rusted serve` relit avant d'écouter** (EF-INF-LIM-11). Il pourrait écouter d'abord et relire dans un fil
  à part ; seules les requêtes sous inférence attendraient.
- **Les fichiers ne passent pas d'une construction du logiciel à l'autre** (EF-INF-LIM-12). Les garder
  demanderait de s'engager sur la stabilité de ce qui est calculé, version après version ; un recalcul par
  mise à jour du logiciel a paru préférable à cet engagement. Depuis la consolidation, l'empreinte des
  sources écarte aussi les fichiers pour une modification sans effet sur ce qui est déduit : la resserrer
  demanderait de dire, source par source, ce qui peut changer une fermeture.
- **Le serveur ne s'arrête que tué** : il ne reçoit pas les signaux. La sauvegarde n'en dépend pas — rien
  n'est écrit à l'arrêt —, mais un arrêt propre permettrait d'écrire les fichiers en retard, et d'épargner
  le rattrapage au redémarrage suivant.
- Les compteurs (`Store::entailment_activity` : fermetures calculées, mises à jour, relues, fichiers écrits)
  ne sont toujours pas exposés par le serveur.
- Aucune mesure n'a sollicité un disque lent, ni un jeu de données plus grand que la mémoire.
- **Les écarts de 2 à 3 % du banc sans inférence**, que la reprise sur 100 exécutions de cette étape laisse
  sans cause en mode disque (I7.7), n'ont pas été remesurés. La consolidation a établi, sur ses propres
  exécutables, que des écarts de cet ordre — et un de 15 à 18 % sur le parcours d'un index — tenaient au
  placement du code machine et non au code ([I7.10](#i710-consolidation)) : c'est l'explication la plus
  probable de ceux-ci, sans qu'elle soit vérifiée pour eux. Le placement lui-même n'est pas fixé : d'une
  construction à l'autre, une boucle courte peut gagner ou perdre plus de 10 % sans qu'on y touche.

## I7.10 Consolidation

Avant la troisième étape, quatre points de cette étape et de la précédente ont été repris, sans fonction
nouvelle. Les sections qui précèdent décrivent le logiciel tel qu'il est après cette reprise ; leurs
décomptes et leurs mesures restent ceux de la livraison de l'étape, sauf là où la consolidation est nommée.

**1. Un fichier ne vaut que pour le code qui l'a écrit.** C'était le point faible du dispositif : entre deux
constructions de même numéro de version, rien n'écartait le fichier laissé par un code corrigé depuis, sinon
une discipline de développement. Chaque fichier porte désormais l'empreinte des sources du logiciel, et
n'est relu que par un exécutable fait des mêmes (I7.5, « Ce que le fichier engage »). Le format du fichier
passe à 2, et son en-tête gagne huit octets.

L'empreinte couvre toutes les sources des six *crates* dont dépend ce qui est déduit ou écrit — modèle,
analyse, stockage, règles, SPARQL, façade —, commentaires et essais unitaires compris : plus large que le
seul code d'inférence, parce que rien ne garantit qu'une retouche du stockage ou de l'analyse laisse une
fermeture intacte. Pour l'exploitant, la conséquence est celle-ci : après **toute** mise à jour de
l'exécutable dont ces sources diffèrent, les triplets déduits sont recalculés une fois, à la première
requête qui les demande — au lieu de l'être seulement à un changement de numéro de version. Les fichiers
écrits avant la consolidation sont écartés de même.

Vérifié avec les exécutables eux-mêmes — celui de `main` et celui de la branche, tour à tour sur le même
magasin d'une université (127 092 triplets, 88 889 déduits sous `rdfs`), dans chaque mode de stockage :
chacun écarte le fichier de l'autre, recalcule (0,20 à 0,27 s) et réécrit — 2 133 482 octets pour `main`,
2 133 490 pour la branche —, puis relit le sien en 0,008 à 0,010 s à la commande suivante. La réponse est la
même partout.

**2. Trois angles morts de la vérification.**

- *Aucun essai n'abîmait le magasin lui-même sous inférence.* Les scénarios de fichiers douteux n'altèrent
  que les fichiers de fermetures, et le défaut le plus grave de l'étape — une fermeture déduite d'une lecture
  en échec, sauvegardée puis crue — avait été trouvé en relisant une contrainte, non par un essai. Deux
  scénarios altèrent désormais, tour à tour, chaque fichier d'un magasin arrêté brutalement (`damaged.rs`,
  [I7.6](#i76-vérification)), et un essai du dépôt arme le verrou de défaillance hors d'un calcul. Ils n'ont
  trouvé aucun défaut de l'inférence ; ils en ont trouvé un du stockage (ci-dessous).
- *La campagne de mutations ne jouait les scénarios qu'en mode mémoire*, où aucune lecture ne peut échouer.
  Elle les joue désormais aussi en mode disque, en dernière batterie. Cette lacune ne cachait aucune
  survivante : jouées batterie par batterie, les mutations de la sauvegarde et du dépôt étaient toutes
  détectées sans elle. Mais « écrire après une lecture en échec » ne l'était que par un seul essai du dépôt,
  et par aucun scénario ; elle l'est maintenant par deux essais du dépôt et, en mode disque, par les deux
  scénarios de magasins abîmés.
- *Les contraintes techniques n'avaient jamais été confrontées une à une aux tests.* Elles le sont :
  [I3.9](03-contraintes-techniques.md#i39-ce-qui-établit-chaque-contrainte) dit, pour chacune des 35, quel
  test échouerait si elle cessait d'être tenue, et ce qui reste hors des tests. Quatre n'en avaient aucun,
  une cinquième n'était vérifiée qu'à la main, et deux autres — la mémoire par triplet déduit, le graphe
  jamais recopié — ne l'étaient que par une borne deux fois trop large. Cinq tests ont été écrits, deux
  tests existants affirment davantage, et l'un des nouveaux a trouvé un défaut (ci-dessous).

**3. Le dépôt des fermetures a son module.** Le code qui garde les triplets déduits d'une requête à l'autre
— le dépôt, la vue qu'en a une requête, les passes de sauvegarde, la relecture — occupait, avec ses essais,
la moitié de `crates/rusted-store/src/lib.rs`, à la portée de toute la façade ; ses deux verrous et leurs
règles avaient donné deux défauts de concurrence pendant l'étape ([I7.6](#i76-vérification) : la relecture
et la sauvegarde concurrentes, la requête attardée). Il est dans `closures.rs`, déplacé tel quel, et ses
verrous sont privés du module : `lib.rs` passe de 2 732 lignes à 1 312, sans changement de comportement.

**4. Le banc comparatif donne un intervalle de confiance.** `bench/compare_bench.py` comparait deux médianes
à un seuil : sur une machine bruitée, une médiane franchit un seuil par hasard (I7.7). L'écart est désormais
jugé paire par paire — les deux exécutables sont lancés l'un juste après l'autre —, par la médiane des
rapports de coût et son intervalle de confiance à 95 %, tiré des statistiques d'ordre : aucune hypothèse sur
le bruit, aucun tirage. Une mesure porteuse d'un objectif est *dégradée* si tout l'intervalle est au-delà du
seuil, *non départagée* s'il le contient — il faut alors davantage d'exécutions —, *tenue* sinon ; l'outil
donne aussi l'écart d'ensemble, la moyenne géométrique que nomme
[CI-N4](03-contraintes-techniques.md#i33-objectifs) et qu'aucun outil ne calculait
([`bench/README.md`](../../bench/README.md)). Ce n'est pas la méthode de la reprise sur 100 exécutions de
cette étape, dont les intervalles venaient d'un rééchantillonnage : celle-ci est exacte.

Le banc sans inférence a été rejoué avec cet outil, avant et après la consolidation, sur 50 paires dans
chaque mode ([`mesures/sans-inference-consolidation.md`](mesures/sans-inference-consolidation.md)) :

- **l'outil déclare une mesure dégradée, le parcours de tous les triplets** : plus lent de 15 % en mode
  mémoire (rapport de coût de 1,149, de 1,120 à 1,180) et de 18 % en mode disque (1,177, de 1,158 à 1,235).
  Les autres mesures restent à moins de 3 % ; l'écart d'ensemble est de 1,7 % en mode mémoire, hors du bruit,
  et dans le bruit en mode disque ;
- **ce parcours n'a pourtant pas changé** : la consolidation ne modifie rien de ce qu'il exécute, et les deux
  exécutables, désassemblés, portent pour lui le même code, instruction pour instruction — 1 136 octets plus
  loin dans le second ;
- **l'écart tient au placement du code** : entre deux exécutables faits des mêmes sources, mais dont chaque
  fonction commence à une adresse multiple de 64 octets, il disparaît — 1,002 (de 0,960 à 1,050) en mode
  mémoire, 1,008 (de 0,962 à 1,054) en mode disque —, et les écarts de 2 à 3 % du mode mémoire avec lui.

Deux choses restent vraies. L'exécutable que cette machine construit de la branche parcourt bien un index
moins vite que celui de `main`, et le suivant ira plus ou moins vite sans qu'on y touche : le placement n'a
pas été fixé, et aucun réglage de construction n'a changé. Et à fonctions alignées, trois requêtes sans
objectif du mode disque sortent plus lentes de 3 à 4 %, sans cause établie (rapport cité). L'hypothèse
laissée en suspens à l'étape ([I7.7](#sans-inférence)) est ainsi vérifiée pour cette comparaison-ci ; les
écarts de l'étape, eux, n'ont pas été remesurés. L'outil rappelle désormais cette vérification sous son
tableau, dès qu'il déclare dégradée une mesure de temps.

**Défauts trouvés**, tous deux par des essais écrits pour la consolidation, et corrigés :

- **dans le stockage en mode disque, hors de l'inférence et antérieur à elle** : l'ouverture d'un magasin
  dont un fichier d'index est abîmé s'interrompait, pendant le rejeu du journal, sur une assertion de mise
  au point — un bloc illisible fait paraître absent ce qu'il porte, et le retrait d'un quad qui s'y trouve
  ressemblait à une modification rejouée deux fois. Seules les constructions de mise au point ont ces
  assertions : l'exécutable publié armait le verrou de défaillance, comme prévu. L'assertion admet
  désormais une lecture en échec ; un essai du stockage rejoue le journal par-dessus des fichiers abîmés ;
- **la base d'un régime était gardée deux fois** quand deux requêtes calculaient ensemble les triplets
  déduits d'un même graphe : 13 Kio de trop sous `rdfs` pour la vie du magasin, sans effet sur les réponses
  ([I3.9](03-contraintes-techniques.md#i39-ce-qui-établit-chaque-contrainte), contraintes CI-L6 et CI-P2).

**Bilan.**

| Contrôle | Avant la consolidation | Après |
|---|---|---|
| `cargo test --workspace` | 544 réussis, 1 ignoré | 566 réussis, 1 ignoré |
| Scénarios d'inférence, deux modes de stockage, sous chaque moteur | 78 | 88 |
| Suites du W3C, dans chaque mode | 2800 réussis, 30 ignorés | inchangé |
| Mutations | 265, toutes détectées | 267, toutes détectées |
| Essais du banc (`python3 -m unittest discover -s bench`) | 30 | 53 |

**Ce qui n'a pas été repris**, en connaissance de cause :

- l'attente des écritures du mode disque (EF-INF-LIM-09) : voir [I7.9](#i79-ce-qui-reste) ;
- les écarts de 2 à 3 % relevés à l'étape (I7.7) : la mesure ci-dessus les rend attribuables au placement du
  code, sans l'établir pour eux ;
- la mise en forme et les lints (`rustfmt`, `clippy`), que l'intégration continue ne joue pas ;
- **les erreurs d'écriture du stockage en mode mémoire.** Ce mode n'avait pas de point d'injection de
  pannes, à la différence du mode disque : aucun essai n'y faisait échouer une écriture du journal ou d'un
  point de contrôle. Un défaut de cette famille a été corrigé pendant l'étape, lu dans le code (I7.6). La
  passe d'essais sur ces chemins a été faite depuis, à part — elle touche au stockage, non à l'inférence :
  ce qu'elle a établi et changé est au
  [document 4, § 4.4.6](../04-architecture-et-specifications-techniques.md#446-persistance), ses essais au
  [rapport de conformité](../conformite.md#8-tests-propres-au-projet).
