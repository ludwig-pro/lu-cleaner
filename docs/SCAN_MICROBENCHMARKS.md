# Mesures du scan et du tableau de bord

Ces mesures isolent les opérations qui se répètent pendant un scan. Elles
portent sur des données synthétiques. La durée d'un scan complet sur Mac
dépend aussi du disque, de Git, des outils installés et de la validation
du cache par FSEvents.

| Opération | Avant | Après | Octets alloués par opération, avant → après |
| --- | ---: | ---: | ---: |
| Actualiser les données de 2 048 lignes du tableau de bord | 6,38 ms | 1,59 ms | 1 316 817 → 336 790 |
| Calculer le total de 1 536 éléments avec des chemins imbriqués | 2,33 ms | 0,64 ms | 392 290 → 88 576 |
| Parcourir 96 dossiers de 48 fichiers source | 2,87 ms | 2,08 ms | 1 379 033 → 689 684 |
| Lister et trier 2 048 noms | 1,05 ms | 0,63 ms | 368 790 → 199 139 |
| Trouver 100 noms par motif parmi 2 048 | 1,22 ms | 0,50 ms | 379 588 → 209 981 |
| Finaliser le calcul pour 20 000 familles de clones sans liens physiques | 2,24 ms | 0,22 ms | 1 574 144 → 0 |
| Mesurer 256 dossiers de 8 fichiers avec le parcours de secours | 3,19 ms | 3,06 ms | 1 186 425 → 743 415 |

Les octets représentent le volume cumulé des allocations Go pendant une
opération. Le pic de mémoire du processus dépend aussi de la durée de vie des
objets. Sur le parcours de secours, les durées varient trop pour conclure à
une accélération. Le volume alloué diminue de 37 %.

## Méthode et limites

Comparaison avec `dcce7f0` sous Linux x86-64, Go 1.25.14, `GOMAXPROCS=2`.
Chaque valeur est la médiane de six passages par version. L'ordre avant,
après, après, avant a été répété trois fois. Les jeux de données sont créés
en dehors des mesures. Le cache de pages du système reste actif.

Les deux copies temporaires utilisent les mêmes adaptations pour compiler
sous Linux. Les tests de parcours lisent de vrais dossiers temporaires avec
le parcours de secours. Les familles de clones sont construites en mémoire.
La mesure du tableau de bord couvre le filtrage, les catégories et les
totaux. Elle exclut le rendu du terminal.

## Relancer les mesures sur macOS

```sh
GOMAXPROCS=2 go test -p 1 -run '^$' -bench . -benchmem -count 6 -benchtime=300ms \
  ./internal/scanctl ./internal/core ./internal/tui ./internal/fsx ./internal/providers/artifacts
LU_NO_BULK=1 GOMAXPROCS=2 go test -run '^$' -bench '^BenchmarkSizePackages$' -benchmem -count 6 ./internal/fsx
```

Le premier passage utilise le parcours natif lorsqu'il est disponible.
`BenchmarkConsumeBulk` permet aussi de mesurer le décodage seul sur des
enregistrements synthétiques. La seconde commande force le parcours de
secours. Les tests ne nécessitent aucun nettoyage du dossier utilisateur.
