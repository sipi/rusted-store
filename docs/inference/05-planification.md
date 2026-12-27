# I5. Inférence RDFS — planification

> Chantier « inférence », document 5/5 : lots, ordre, risques, avancement, mesures, feuille de route. Ce
> document est tenu à jour au fil du chantier ; les sections I5.4 à I5.8 décrivent l'état réel.

## I5.1 Principes

- **Simple d'abord.** Cette livraison ne cherche pas la vitesse. Chaque choix qui opposait simplicité et
  performance a été tranché pour la simplicité ; la vitesse est l'objet de la livraison suivante, qui aura
  celle-ci pour référence.
- **Vérifier par plusieurs chemins indépendants** ([I3.7](03-contraintes-techniques.md#i37-vérification)) :
  aucun n'est suffisant seul.
- **Ne rien changer quand l'inférence est désactivée**, et le mesurer.
- **Un lot = un commit poussé**, tests verts.

## I5.2 Lots

| Lot | Contenu | Vérification |
|---|---|---|
| LI0 | Documents I1 à I5. | relecture |
| LI1 | *Crate* `rusted-inference` : termes, règles, `TripleSet`, moteur naïf, tables `rdf`, `rdfs`, `rhodf`, témoins, cohérence. | tests unitaires ; exemples des normes |
| LI2 | Types de données ; « S entraîne E » ; table de termes autonome. | tests unitaires |
| LI3 | Banc W3C : exécution des tests `rdf-mt` et `rdf-semantics`. | 48 + 29 tests |
| LI4 | Contrôle par le modèle ; propriétés ; `rhodf` face à `rdfs`. | graphes W3C et aléatoires |
| LI5 | Jonction SPARQL : vue, termes privés, conditions de réponse, chemins, `DESCRIBE`, mises à jour. | scénarios dans les deux modes ; exemples de *Entailment Regimes* |
| LI6 | Façade, cache, budget ; ligne de commande ; serveur. | tests de la façade, de la CLI, du serveur |
| LI7 | Banc W3C : exécution des tests `sparql11/entailment` (RDF, RDFS, D). | 40 tests, deux modes |
| LI8 | Second calcul par `INSERT … WHERE` ; témoins face à la norme ; mutations. | égalité des fermetures ; chaque mutation détectée |
| LI9 | Jeu de type LUBM ; mesures ; non-régression sans inférence. | chiffres publiés en I5.5 |
| LI10 | Documentation du projet, seuils de l'intégration continue, demande de fusion. | intégration continue |

## I5.3 Ordonnancement

LI0 → LI1 → LI2 → LI3 → LI4 → LI5 → LI6 → LI7 → LI8 → LI9 → LI10. LI3 vient avant la jonction SPARQL :
la lecture des normes est validée par le W3C avant que le moteur de requêtes ne s'appuie dessus.

## I5.4 Risques

| Risque | Parade |
|---|---|
| Mauvaise lecture d'une norme | Tests du W3C (117) ; exemples des normes repris à la lettre. |
| Règle ou axiome oublié (incomplétude) | Contrôle par le modèle, écrit d'après les conditions normatives et non d'après les règles. |
| Règle fausse (incorrection) | Tests négatifs du W3C ; chaque règle est un schéma de la norme ; second calcul. |
| Erreur d'appariement dans le moteur | Second calcul par le moteur SPARQL ; propriétés. |
| Erreur dans le raccourci des témoins | Comparaison avec la procédure de la norme, sans témoins, sur triplets aléatoires. |
| Complétude non garantie pour les termes-triplets et les types de données | Énoncé comme limite (EF-INF-LIM-01, -02) ; tests W3C correspondants. |
| Régression quand l'inférence est désactivée | Tests et banc avant/après. |
| Mémoire | Plafond, imputé pendant le calcul ; test de dépassement. |
| Lenteur de la version simple sur de gros graphes | Assumée et mesurée ; objet de la version optimisée. |

## I5.5 Mesures

*À renseigner par le lot LI9.*

## I5.6 Feuille de route

| Étape | Contenu | Référence de vérification |
|---|---|---|
| **1. Version simple** (cette demande de fusion) | Ce chantier. | W3C, contrôles internes |
| **2. Version optimisée** | Matérialisation incrémentale **ou** chaînage arrière, au choix de l'exploitant ; réécriture, en tout ou partie, des requêtes préparées et des requêtes nommées enregistrées dans le magasin (fonction nouvelle). | la version simple, triplet pour triplet |
| **3. Règles de l'utilisateur** | Datalog simple et règles SPARQL `CONSTRUCT`, sur le même moteur. | la version simple du moteur |
| **4. OWL 2** | Profils RL, EL, QL. Les 26 tests OWL de `sparql11/entailment` serviront. | suites du W3C |
| **5. SWRL** | Atomes prédéfinis. | — |

## I5.7 État des exigences

*À renseigner en fin de chantier.*

## I5.8 Critères d'acceptation

*À renseigner en fin de chantier.*
