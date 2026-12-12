# Mesure des deux CLI autonomes

Le 12 décembre 2026, sur cette machine Linux, la CLI Rust a terminé plus vite en médiane dans les cinq scénarios de la commande `artifacts`. Les deux binaires tournent séparément. Le [premier essai](SCAN_GO_RUST.md) remplaçait seulement le calcul des tailles dans la CLI Go.

## Résultats

Les durées sont en millisecondes. Le gain correspond à la réduction de la médiane du temps écoulé. La colonne p95 donne la 29ᵉ mesure après tri des 30 durées. Le temps CPU médian additionne le temps utilisateur et système.

| Scénario | Fichiers | Go | Rust | Gain | p95 Go | p95 Rust | CPU Go | CPU Rust |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| 12 projets | 2 458 | 13,40 | 5,93 | 55,73 % | 17,00 | 7,50 | 23,67 | 10,76 |
| 12 projets | 8 218 | 22,30 | 10,51 | 52,86 % | 28,24 | 14,18 | 56,00 | 27,03 |
| 12 projets | 51 226 | 95,74 | 46,08 | 51,87 % | 140,13 | 51,83 | 309,76 | 171,99 |
| 1 projet | 18 436 | 41,26 | 21,63 | 47,58 % | 68,71 | 25,74 | 105,51 | 60,67 |
| 12 dépôts Git | 8 218 | 40,07 | 28,92 | 27,83 % | 67,70 | 56,35 | 120,59 | 78,91 |

Les exécutables optimisés sans symboles de débogage pèsent 3,02 Mo pour Rust et 13,35 Mo pour Go. Les [mesures brutes](benchmarks/2026-12-12-native-rust.json) incluent les empreintes SHA-256 et les temps de chaque invocation.

## Méthode

- Linux x86_64, système de fichiers overlay, quota CPU équivalent à quatre cœurs. Compilation avec rustc 1.100.1 et Go 1.25.14.
- Un nouveau processus par mesure. La durée inclut le démarrage, la détection des projets, la lecture des métadonnées et la sortie JSON. La compilation, la création des données et la vérification des résultats sont hors chronomètre.
- Deux passages de chauffe par binaire puis 30 paires alternées Go/Rust et Rust/Go par scénario. Le cache de pages du système est chaud. Le cache persistant de la CLI est désactivé.
- Chaque projet contient un `package.json`, des paquets sous `node_modules`, des dossiers profonds et un lien physique. Le premier projet ajoute un dossier plat, un lien physique vers l’extérieur, une boucle symbolique et un fichier creux. Les douze dépôts Git incluent chacun une règle `.gitignore` et un index. Le dernier scénario utilise une seule racine parente.
- La commande commune est `artifacts <racines> --json --min-size 0 --scan-mode fast`. Le script vérifie le nombre de fichiers, la taille allouée et les octets récupérables par un calcul indépendant avec `lstat`. Il contrôle aussi les cibles, projets, types, catégories, marqueurs requis, méthodes, risques, indicateurs de nettoyage et de recommandation et totaux pour chaque invocation.
- Le test échoue si une cible manque, si un champ comparé diffère ou si le scan déclare une erreur. Les avertissements, les dates et les temps internes sont exclus de la comparaison.

## Portée

Le témoin est la [version Go précédente](../scripts/testdata/go-reference/). Sous Linux, le script prépare une copie temporaire et [désactive les appels réservés à macOS](../scripts/testdata/bench_rust/linux.py), dont l’inspection native des processus, le suivi FSEvents et le parcours APFS. Rust utilise son parcours Linux et lit les processus dans `/proc`. Les gains reflètent les deux implémentations de la commande sur cette machine. Ils ne permettent pas d’isoler le coût du langage.

Ces résultats ne couvrent ni un scan de tout le dossier personnel, ni la suppression, ni le démarrage à froid du disque, ni les performances du parcours natif et du cache sur Mac. Les tests de nettoyage utilisent uniquement des dossiers temporaires. Une validation sur Mac reste nécessaire pour APFS, FSEvents, les outils Apple et le binaire universel.

## Reproduire

Rust et Cargo suffisent pour construire la CLI. Le comparatif nécessite aussi Python 3, Git et Go 1.25 pour compiler le témoin. L’option `--go /chemin/vers/ancien-binaire` permet d’utiliser un témoin déjà compilé.

```sh
make build
python3 scripts/bench_native.py --rust bin/lu-cleaner --samples 30 --output /tmp/lu-native.json
```

Sur Mac, la commande utilise les lectures natives par défaut. Relancer avec `--fallback` et un autre fichier de sortie permet de comparer le parcours portable.
