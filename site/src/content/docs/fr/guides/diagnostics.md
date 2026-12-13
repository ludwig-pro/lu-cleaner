---
title: Rapports d'erreurs techniques
description: Des rapports facultatifs avec consentement et des données techniques strictement limitées.
sidebar:
  order: 10
---

Les rapports techniques sont **désactivés par défaut**. Ils servent à corriger les erreurs internes et les erreurs fatales du programme Rust. Aucun suivi d'usage, enregistrement de session, profiling continu ou identifiant permanent d'utilisateur ou de machine. Toutes les fonctions restent disponibles sans consentement.

Au premier démarrage du sélecteur interactif, si un destinataire est configuré, la CLI demande votre consentement. **Entrée signifie non.** Un changement de notice ou de destinataire exige un nouvel accord.

La question automatique exige que stdin, stdout et stderr soient des terminaux. Aucun dialogue au démarrage avec des flux redirigés, `--json` ou `--yes`, ni pour l'aide, la version, la configuration, l'historique et les commandes de diagnostics. Sans DSN public configuré, il n'y a rien à activer et aucune question n'est posée. Ctrl-C annule la question et la commande ; une absence de réponse reste indécise. Si la préférence ne peut pas être lue ou enregistrée, la commande continue avec l'envoi désactivé pour cette invocation.

```sh
lu-cleaner diagnostics status
lu-cleaner diagnostics enable
lu-cleaner diagnostics disable
lu-cleaner diagnostics export > lu-cleaner-report.json
```

`enable` affiche la notice et le destinataire, puis demande une réponse affirmative explicite. Entrée signifie non. Le refus est mémorisé. Les scripts et `--json` ne déclenchent aucun dialogue. Le flag `--yes` du nettoyage ne vaut jamais consentement aux rapports. Pour automatiser, lire la notice et accepter explicitement sa version :

```sh
lu-cleaner diagnostics enable --accept-notice 2026-10-03.2 --json
```

Un changement de destinataire ou de notice nécessite un nouvel accord. `disable` arrête les rapports en attente et supprime le rapport local. Il ne peut pas rappeler une requête déjà partie ou un rapport reçu. Pour une demande d'effacement, contacter [contact@ludwigvantours.dev](mailto:contact@ludwigvantours.dev), avec l'identifiant de l'événement fourni par `diagnostics export` si disponible. Ne pas publier de logs personnels dans une issue publique.

## Destinataire officiel

Le mainteneur utilise le projet dédié **lu-cleaner** de l'organisation Sentry **ludwig-developer**. Les événements d'erreur sont stockés dans sa région **Union européenne (Allemagne)**. Cela décrit le stockage des événements, sans garantir que toutes les données du compte ou des services Sentry restent en Europe.

Le projet utilise uniquement Error Monitoring, avec masquage des IP et règles supplémentaires supprimant les informations géographiques dérivées et les champs utilisateur, requête, extra, breadcrumbs et contextes non sollicités. lu-cleaner n'envoie ni tracing, ni enregistrement de session, ni collecte de logs, ni profiling continu.

Sentry peut ajouter ses propres métadonnées techniques de traitement, notamment un contexte de trace pour une erreur individuelle. La CLI ne transmet aucune transaction de performance ni donnée de session.

Le forfait Developer gratuit fournit [30 jours d'historique détaillé des événements](https://sentry.io/pricing/). Les métadonnées agrégées des issues et releases peuvent rester plus longtemps : cela ne garantit pas la suppression de toutes les données serveur après 30 jours. Le dernier rapport local filtré expire après sept jours. Pour un DSN personnalisé, vérifier sa région, sa conservation, ses règles de confidentialité et son contact avant de consentir.

## Les données

| Incluses | Exclues |
| --- | --- |
| Version, famille du système, architecture | Nom d'utilisateur, hostname, identifiant permanent du Mac |
| Nom de commande, mode eco/fast, composant et code d'erreur fixes | Arguments, noms de projets, racines, URL Git, chemins personnels |
| Code fixe de panne interne | Texte de la panne, environnement, variables locales, logs |
| Identifiant de cet événement uniquement | Contenus de fichiers, bases SQLite, conversations IA, historique de nettoyage |

Le destinataire HTTPS voit l’adresse IP de la connexion. Avec votre accord, une panne interne de Rust génère un rapport `internal_panic`. Si une ou plusieurs opérations de nettoyage échouent, la CLI génère un seul rapport `cleanup_failed`. Les éléments ignorés par sécurité, les simulations et les annulations ne déclenchent aucun rapport de nettoyage. La CLI enregistre le rapport localement et tente de l’envoyer une seule fois avec un délai de deux secondes. Elle ne garde aucune file d’envoi. Le rapport expire après sept jours, lors du prochain accès aux diagnostics.

## Limites et erreurs

Une interruption brutale du processus ou une panne du système peut empêcher la création du rapport. En cas d’erreur, relancez un scan avant de reprendre un nettoyage.

Utilisez `lu-cleaner history` pour voir les opérations réussies et le motif des échecs. Cet historique reste sur votre machine, même si les rapports sont activés. Sa sortie JSON contient des chemins locaux, évitez de la publier. La CLI conserve un fichier courant et un précédent de 5 Mio maximum chacun. Une erreur d’écriture affiche un avertissement.

## Brancher le destinataire

Les versions publiées utilisent la variable GitHub Actions `LU_DIAGNOSTICS_DSN`. Pour compiler avec une destination personnalisée et vérifier l’état local, utilisez une clé publique Sentry. Aucun jeton d’administration n’est nécessaire.

```sh
LU_DIAGNOSTICS_DSN='https://PUBLIC_KEY@SENTRY_HOST/PROJECT_ID' make build
./bin/lu-cleaner diagnostics status --json
```
