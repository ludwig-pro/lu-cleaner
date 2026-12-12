---
title: Repérer les gros fichiers et comparer deux analyses
description: Cherchez au-delà des caches de développement, vérifiez les doublons et comparez l’occupation du disque avant et après une compilation.
sidebar:
  order: 9
---

Si [la première analyse](/lu-cleaner/fr/getting-started/quick-start/#lire-le-rapport) n’explique qu’une partie de l’espace occupé, complétez-la par une recherche en lecture seule des fichiers et dossiers volumineux.

```bash
lu-cleaner scan --deep
```

Les scanners habituels restent actifs. **Les résultats de l’analyse approfondie sont purement informatifs.** Ils ne donnent lieu à aucune suppression et n’augmentent pas l’estimation de l’espace récupérable.

## Que vérifier dans le rapport ?

- **Dossiers et fichiers volumineux.** Le seuil par défaut est de 1 Go d’espace alloué. Pour examiner un dossier avec `lu-cleaner analyze ~/Downloads`, remplacez le chemin par celui du rapport. Des rubriques distinctes recensent les modèles d’IA locaux, les images de machines virtuelles, les installations de Xcode et les runtimes de simulateurs.
- **Doublons.** Par défaut, lu-cleaner examine les fichiers d’au moins 100 Mo et vérifie les doublons en calculant l’empreinte SHA-256 du contenu intégral. Sur APFS, des fichiers identiques peuvent partager des blocs. Leur taille peut donc surestimer le gain d’une suppression.
- **Projets inactifs.** L’analyse peut repérer des projets même en dehors des [racines configurées](/lu-cleaner/fr/reference/configuration/#roots). Elle recherche ceux dont aucun fichier n’a changé depuis 90 jours. Pour porter ce délai à 180 jours, ajoutez `--older-than 180d`.
- **Traces possibles d’applications désinstallées.** Des dossiers de données et de cache anciens sans application correspondante dans Spotlight sont un indice. Vérifiez que l’application a bien été désinstallée et sauvegardez les données utiles.

Ajoutez `--summary` pour voir les totaux par type. Le rapport texte détaillé affiche jusqu’à 15 résultats par catégorie et par type de découverte. Utilisez `--top 5` pour raccourcir la liste, `--all` ou `--top 0` pour tout afficher. La [sortie JSON](/lu-cleaner/fr/reference/json-output/) conserve tous les résultats.

## Limiter la recherche

Par défaut, lu-cleaner explore votre dossier personnel, `/Applications` et `/Library/Developer/CoreSimulator/Images`. Il peut aussi recenser les images de simulateurs que `simctl` signale dans les ressources système d’Apple. Pour examiner d’abord vos téléchargements, lancez cette commande.

```bash
lu-cleaner scan --deep --root ~/Downloads --min-size 500MB
```

`--root` remplace les emplacements par défaut de l’analyse approfondie. Répétez l’option pour inclure plusieurs dossiers. Elle limite aussi la recherche habituelle des artefacts de projet. Les autres scanners conservent leur périmètre et peuvent donc signaler des chemins situés ailleurs.

`--min-size 500MB` abaisse à 500 Mo le seuil des gros fichiers et dossiers et relève à 500 Mo celui des doublons. Les autres types utilisent la valeur configurée de `min_size` sauf si vous la remplacez. Ce filtre s’applique aussi à l’analyse habituelle.

`--category`, `--kind`, `--risk` et `--smart` filtrent uniquement l’analyse habituelle. Par exemple, avec `--smart`, les résultats de l’analyse approfondie restent visibles à côté des recommandations.

La recherche supplémentaire ignore les dossiers d’identifiants protégés, les liens symboliques, les conteneurs d’applications, les dossiers cloud connus et les fichiers disponibles uniquement en ligne. La vérification des doublons ignore le contenu des paquets, les disques des machines virtuelles et les images de simulateurs. Des emplacements illisibles peuvent rendre le rapport incomplet.

## Comparer deux analyses

Enregistrez un état de référence avant de compiler un projet, d’installer des dépendances ou de télécharger un simulateur. Choisissez un nouveau nom de fichier. `--save` refuse d’écraser un fichier existant.

```bash
lu-cleaner scan --save before.json
```

Après l’opération, relancez l’analyse avec les mêmes racines et les mêmes filtres.

```bash
lu-cleaner scan --compare before.json
```

Pour inclure l’analyse approfondie, ajoutez `--deep` aux **deux** commandes. lu-cleaner refuse de comparer des périmètres différents. Le fichier contient les totaux sans les noms ni les chemins des fichiers individuels.

L’écart principal porte sur l’estimation de l’espace récupérable. Une valeur positive indique que cette estimation a augmenté. L’analyse approfondie suit séparément les variations des tailles observées. Évitez de les additionner, car un modèle d’IA peut aussi être un doublon dans un dossier volumineux.

La comparaison aide à repérer ce qui a changé. Pour vérifier le gain réel sur le volume, consultez le guide sur [l’espace estimé et l’espace mesuré](/lu-cleaner/fr/guides/disk-space-not-freed/).
