---
title: Raccourcis clavier
description: Parcourir le tableau de bord Rust, filtrer les éléments, vérifier un nettoyage et explorer le disque en lecture seule.
sidebar:
  order: 4
---

Lancez `lu-cleaner --dry-run` pour essayer les commandes sans rien supprimer. Le tableau de bord démarre sans sélection, sauf avec `--smart`. Les commandes interactives `clean`, `devices`, `worktrees` et `artifacts` ouvrent directement la liste des éléments.

## Sélecteur

### Navigation

| Touche | Action |
| --- | --- |
| `↑` ou `k`, `↓` ou `j` | Monter ou descendre. L’aperçu suit la ligne en surbrillance. |
| `Page précédente`, `Page suivante` | Se déplacer d’une page visible. |
| `Début` ou `g`, `Fin` ou `G` | Aller à la première ou à la dernière ligne. |
| `Entrée` ou `→` sur une catégorie | Ouvrir la liste de ses éléments. |
| `Entrée` ou `i` sur un élément | Alterner entre le chemin et les détails en bas de l’écran. |
| `Échap`, `←` ou `Retour arrière` | Effacer le filtre, revenir aux catégories ou quitter la liste principale. |
| `?` | Afficher l’aide. Appuyez sur `?`, `Échap` ou `Entrée` pour revenir. |
| `q` | Quitter pendant la navigation. |

### Sélection

La surbrillance indique la position du curseur. Une coche signale un élément sélectionné et une étoile marque une recommandation. Un tiret à la place de la case indique un élément en lecture seule.

| Touche | Action |
| --- | --- |
| `Espace` | Sélectionner ou désélectionner un élément dans une liste. |
| `a` | Ajouter les recommandations de la vue actuelle. Depuis la vue d’ensemble, cette action couvre toutes les catégories. |
| `u` | Vider la sélection dans **toutes** les catégories, y compris les éléments masqués par un filtre. |
| `d` | Examiner toute la sélection avant confirmation. |

### Filtre de texte

Appuyez sur `/` puis saisissez une partie du nom, du type, de l’identifiant de catégorie ou du chemin. Le filtre ignore la casse. Corrigez avec `Retour arrière`, gardez le filtre avec `Entrée` ou effacez-le avec `Échap`. Votre sélection reste intacte.

### Fenêtre de confirmation

Vérifiez le mode et les chemins. Parcourez la liste avec les flèches. Appuyez sur `Échap` pour revenir sans nettoyer ou sur `Ctrl+C` pour quitter avant la confirmation.

| Sélection | Saisie demandée |
| --- | --- |
| Éléments ordinaires | Tapez `y`, puis appuyez sur `Entrée`. |
| Au moins un élément de niveau caution, avec un avertissement ou nécessitant `--force` | Tapez `yes`, puis appuyez sur `Entrée`. |

`Entrée` seule annule l’opération. En mode **Dry run**, la confirmation lance une simulation. Choisissez `--trash` au lancement pour déplacer les fichiers admissibles vers la Corbeille. Par défaut, la suppression est définitive après confirmation et contrôles de sécurité.

## Analyseur

`lu-cleaner analyze [chemin]` ouvre un explorateur **en lecture seule**. Sans chemin, il démarre dans votre dossier personnel. Les touches de déplacement et de pagination sont les mêmes que dans le sélecteur.

| Touche | Action |
| --- | --- |
| `Entrée` ou `→` | Ouvrir le dossier en surbrillance. |
| `←` ou `Retour arrière` | Remonter au dossier parent. |
| `q`, `Échap` ou `Ctrl+C` | Quitter l’explorateur. |

## Voir aussi

- [Votre premier nettoyage](/lu-cleaner/fr/getting-started/first-cleanup/)
- [Niveaux de risque et sélection intelligente](/lu-cleaner/fr/concepts/risk-and-smart-select/)
- [Analyser un dossier](/lu-cleaner/reference/commands/analyze/)
