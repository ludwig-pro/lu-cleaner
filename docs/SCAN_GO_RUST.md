# Go ou Rust pour mesurer les artefacts de projets ?

Sur les 12 gros projets du test, le moteur Rust réduit le temps médian de la
commande `artifacts` de **47 %** par rapport au parcours de secours actuel.
Une partie du gain vient de la répartition du travail. Le même changement en Go
réduit déjà la durée de **28 %**. Sur un seul gros projet, le moteur Go actuel
termine en premier.

Ce premier essai remplaçait uniquement la mesure des tailles. La [comparaison des deux CLI autonomes](SCAN_NATIVE_RUST.md) évalue désormais la réécriture complète du binaire en Rust, avec répartition adaptative du travail.

## Même commande, trois moteurs de mesure

```sh
lu-cleaner artifacts <racines> --json --min-size 0 --scan-mode fast
```

Le test utilise une copie temporaire de la CLI. Dans le même exécutable,
la découverte des projets, les règles de sélection et la production du
rapport restent en Go. Seule la fonction qui mesure les arbres de fichiers
change. Le temps inclut le démarrage du processus et la sortie JSON.

| Projets | Fichiers | Go actuel | Go par projet | Rust par projet | Durée Rust par rapport à Go actuel |
| ---: | ---: | ---: | ---: | ---: | ---: |
| 12 | 2 458 | 13,09 ms | 12,38 ms | 11,23 ms | −14,2 % |
| 12 | 8 218 | 22,07 ms | 18,65 ms | 15,76 ms | −28,6 % |
| 12 | 51 226 | 96,75 ms | 70,11 ms | 51,06 ms | −47,2 % |
| 1 | 18 436 | 44,10 ms | 72,86 ms | 59,98 ms | +36,0 % |

Les durées sont des médianes de 30 passages par cellule. Les pourcentages
comparent les médianes avant arrondi. Sur les 51 226 fichiers, Rust termine
avant le Go actuel dans 30 essais sur 30, et avant le Go par projet dans
29 essais sur 30. À répartition comparable, son avantage médian sur ce
dernier est de **27,2 %**. Le temps CPU cumulé passe respectivement de
307,05 ms et 222,05 ms à 178,82 ms.

Le parcours actuel répartit aussi les sous-dossiers d'un même projet entre
plusieurs tâches. Les deux prototypes parcourent chaque arbre en série, avec
jusqu'à huit arbres en parallèle. Ils gardent les compteurs locaux et prennent
un créneau d'entrée/sortie pour l'arbre entier. Ils ne reproduisent pas
l'annulation à l'intérieur d'un arbre, les contrôles d'accès par dossier,
le suivi du cache persistant ou la détection des clones APFS. Sur le projet
unique, Rust utilise moins de temps CPU (61,82 ms contre 109,00 ms), mais
termine après le moteur actuel dans 27 essais sur 30.

## Deux commandes autonomes pour isoler le parcours

L'exécutable entièrement écrit en Rust et son témoin Go acceptent les mêmes
arguments pour ces projets explicites. Ils vérifient la présence de
`package.json`, mesurent les `node_modules` et écrivent les statistiques en
JSON dans l'ordre des racines. Leur périmètre se limite à cette opération
en lecture seule. La détection générale, Git, le tableau de bord et le
nettoyage restent hors de ce test.

| Projets | Fichiers | Go | Rust | Durée Rust par rapport à Go |
| ---: | ---: | ---: | ---: | ---: |
| 12 | 2 458 | 4,02 ms | 3,97 ms | −1,2 % |
| 12 | 8 218 | 9,36 ms | 7,17 ms | −23,4 % |
| 12 | 51 226 | 55,82 ms | 40,82 ms | −26,9 % |
| 1 | 18 436 | 62,35 ms | 52,49 ms | −15,8 % |

Le plus petit scénario donne 15 victoires à chaque version. L'écart de
0,05 ms ne permet pas de les départager. Les bibliothèques de lecture des
répertoires, les allocations et les coûts de démarrage diffèrent aussi
entre les deux exécutables.

## Protocole et vérifications

- Linux x86-64, processeur AMD EPYC 9V74, quota de quatre cœurs, Go 1.25.14,
  Rust 1.100.1 avec `-O`. Les adaptations Linux restent dans la copie
  temporaire. Elles désactivent les appels macOS indisponibles, dont
  l'inspection native des processus, et interdisent la suppression.
- Chaque scénario réutilise le même jeu de données généré par
  [bench_scan.py](../scripts/bench_scan.py). Il inclut des répertoires larges
  et profonds, des liens physiques internes et externes, un lien symbolique
  circulaire et un fichier creux. La création des données, la compilation et
  la vérification des résultats sont exclues du chronométrage.
- Deux passages de chauffe par variante, puis 30 passages chronométrés.
  L'ordre tourne et s'inverse entre les essais. Le cache de pages du système
  reste actif. Le cache persistant de lu-cleaner est désactivé.
- Un parcours Python indépendant avec `lstat` vérifie les tailles allouées,
  les octets récupérables et le nombre de fichiers. Il vérifie aussi la taille
  logique, les dossiers et la date la plus récente pour les deux exécutables
  autonomes. Dans la CLI, chaque rapport doit donner les mêmes éléments,
  risques, recommandations, totaux et erreurs après normalisation.
- Les 600 exécutions chronométrées passent ces contrôles.
  [Les données brutes](benchmarks/2026-12-12-go-rust.json) incluent les
  temps écoulés et CPU de chaque processus. Les résultats décrivent ces
  arborescences locales et ce système de fichiers.

## Reproduire sur macOS ou Linux

Depuis la racine du dépôt, avec Python 3, Go 1.25 ou plus récent, une chaîne
Rust stable et un compilateur C pour cgo, lancer la commande suivante.

```sh
python3 scripts/bench_rust.py --samples 30 --output /tmp/lu-go-rust.json
```

Le script affiche la médiane, le 95e centile et le temps CPU médian.
Les lignes `go` et `rust` viennent des exécutables autonomes. Les lignes
`cli_current`, `cli_go` et `cli_rust` utilisent la même commande de lu-cleaner.
Sur Mac, **`cli_native`** permet de comparer les prototypes au parcours
habituel avec `getattrlistbulk` activé. C'est la référence pertinente avant
de décider d'une migration. Le test utilise toujours un dossier temporaire
isolé et des données sans clones APFS. L'option `--standalone` limite le
benchmark aux deux petits exécutables.
