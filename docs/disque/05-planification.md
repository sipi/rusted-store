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
| LD13 Termes-triplets sur disque ; `COPY`, `MOVE`, `ADD` par tranches | | EF-DSK-MEM-07, EF-DSK-OPS-07 | mémoire bornée sur données RDF 1.2 |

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
| LD0 Conception | ✅ | Documents D1 à D5. |
| LD1 Socle disque | ⬜ | |
| LD2 Index à niveaux sur disque | ⬜ | |
| LD3 Dictionnaire sur disque | ⬜ | |
| LD4 Persistance | ⬜ | |
| LD5 Transactions | ⬜ | |
| LD6 Façade, ligne de commande, serveur | ⬜ | |
| LD7 Équivalence | ⬜ | |
| LD8 Mesures et publication | ⬜ | |
| LD9 à LD13 Évolutions | ⬜ | |
