---
name: lu-cleaner documentation
description: An illustrated Mac field guide to installing lu-cleaner and reading a first scan.
colors:
  primary: "#304bef"
  primary-hover: "#2339c2"
  blue: "#2d45de"
  active: "#ebefff"
  ink: "#111731"
  body: "#343d56"
  muted: "#59647e"
  bg: "#fff"
  subtle: "#f7f9fd"
  line: "#e1e5ef"
  edge: "#cdd4e4"
  terminal: "#141a31"
  terminal-text: "#f3f5ff"
  prompt: "#78ebbb"
typography:
  display:
    fontFamily: "Geist Variable, sans-serif"
    fontSize: "5.5rem"
    fontWeight: 760
    lineHeight: 1.03
    letterSpacing: "-0.04em"
  headline:
    fontFamily: "Geist Variable, sans-serif"
    fontSize: "2.5rem"
    fontWeight: 730
    lineHeight: 1.15
    letterSpacing: "-0.04em"
  title:
    fontFamily: "Geist Variable, sans-serif"
    fontSize: "1.75rem"
    fontWeight: 660
    lineHeight: 1.28
    letterSpacing: "-0.03em"
  body:
    fontFamily: "Geist Variable, sans-serif"
    fontSize: "1rem"
    fontWeight: 400
    lineHeight: 1.72
  label:
    fontFamily: "Geist Variable, sans-serif"
    fontSize: "0.97rem"
    fontWeight: 600
    lineHeight: 1.25
    letterSpacing: "-0.012em"
  command:
    fontFamily: "JetBrains Mono Variable, monospace"
    fontSize: "0.96rem"
    fontWeight: 400
    lineHeight: 1.75
rounded:
  sidebar-link: "0.45rem"
  search: "0.55rem"
  button: "0.62rem"
  code: "0.65rem"
  window: "0.9rem"
spacing:
  pad: "2.5rem"
  nav-pad-x: "1.5rem"
  sidebar-pad-x: "1.125rem"
components:
  button-primary:
    backgroundColor: "{colors.primary}"
    textColor: "#fff"
    typography: "{typography.label}"
    rounded: "{rounded.button}"
    padding: "0.75rem 1.25rem"
  button-primary-hover:
    backgroundColor: "{colors.primary-hover}"
  button-secondary:
    backgroundColor: "{colors.bg}"
    textColor: "{colors.ink}"
    typography: "{typography.label}"
    rounded: "{rounded.button}"
    padding: "0.75rem 1.25rem"
  button-secondary-hover:
    textColor: "{colors.blue}"
  page-nav:
    textColor: "{colors.muted}"
    height: "4.5rem"
  search:
    backgroundColor: "{colors.subtle}"
    textColor: "{colors.muted}"
    rounded: "{rounded.search}"
    height: "2.35rem"
  sidebar-link-current:
    backgroundColor: "{colors.active}"
    textColor: "{colors.blue}"
    rounded: "{rounded.sidebar-link}"
    padding: "0.41rem 0.65rem"
  command-window:
    backgroundColor: "{colors.terminal}"
    textColor: "{colors.terminal-text}"
    rounded: "{rounded.window}"
  command-example:
    typography: "{typography.command}"
    padding: "1.45rem 1.7rem 1.55rem"
  guide-link:
    textColor: "{colors.body}"
    padding: "0.69rem 0"
---

# Design System: lu-cleaner documentation

## Overview

**Creative North Star: "The illustrated Mac field guide"**

A smiling pixel Mac welcomes the reader. The first page pairs a short introduction with the exact commands to install the CLI, scan the disk and preview a cleanup.

Inside a chapter, the illustrations give way to a quiet reading column. Keep each command close to its explanation and show readers how to interpret the result.

**Key Characteristics**

- Pixel illustrations on a faint dot grid
- Cobalt links and a single filled action
- Selectable commands and clearly labeled reports

## Colors

The frontmatter describes the light theme. Use the paired `--lu-*` properties in [custom.css](src/styles/custom.css) so Starlight and Pagefind follow the same theme.

### Primary

Cobalt fills the primary action in both themes. Use `--lu-blue` for text links, focus and current locations. It lightens to periwinkle (#9fafFF) on dark pages.

### Secondary

Mint marks the shell prompt, successful copies and recommended totals. Pair color with a symbol or a label. Keep yellow glints in the illustrations.

### Neutral

Use ink for titles, body for prose and muted for supporting labels. Separate white paper from the tinted sidebar with a fine line. In dark mode the page becomes navy (#101426) and the command window deepens to #080c1c.

## Typography

Geist Variable carries the wordmark, navigation and prose. Use the display style only for the product name. Chapter headings step down from headline to title, then to 1.325rem. On phones the first two levels shrink to 2rem and 1.525rem.

Use JetBrains Mono Variable for commands, paths and output. Article code (0.855rem) and transcripts (0.82rem) are denser than the quick start. Align numeric columns with tabular figures.

## Layout

- Center the header (86rem maximum) above the home content (70rem). Give the hero copy slightly more room than the artwork (1.1fr to 1fr). Align the command window and three guide columns to the same margins.
- Keep articles within 46rem, with a chapter list on the left and a section outline on the right. Below 50rem, move article navigation into the menu and reduce the header to 4rem.
- At 45rem and below, center the introduction above the Mac and stack guide groups. At 29rem and below, place the guide link beneath the quick-start heading so translated labels leave the tabs in place.

## Elevation & Depth

Use fine dividers between guide rows and a tint behind the current chapter. In light mode the command window has a small shadow (`0 6px 16px -10px #0e164448`). In dark mode its deeper fill provides separation.

## Shapes

Keep the stepped silhouettes of the Mac and section icons crisp. Fade the hero’s 16px dot grid toward the copy. Use small rounded corners on controls and a larger curve around the terminal. Reserve circles for the window lights.

## Components

- **Navigation.** Underline the current section (2px), tint the current chapter and mark the active outline link with a blue vertical line. Keep the search shortcut visible when space allows.
- **Hero actions.** The filled link jumps to the first command. The outlined play link opens the demo in place. Both have a minimum height of 3rem. On hover, darken the fill or turn the outline and label blue.
- **Quick start.** Show Homebrew first, then .pkg and Cargo, followed by Scan and Dry run. The .pkg tab links directly to the installer. Change the guide link with the selected tab. Support arrow keys, Home and End. If copying fails, select the command and explain how to copy it manually.
- **Guide index.** Pair each heading with a pixel icon. Make the whole row a link and turn both the text and caret blue on hover.
- **Article examples.** Use Expressive Code for copyable input and a labeled terminal for sample output. Wrap short reports on phones and let wide transcripts scroll horizontally.

### Artwork and provenance

- [mac.png](src/assets/mac.png) is original transparent pixel art generated with ImageGen for this redesign. It depicts a smiling Macintosh with keyboard, folder and stars. Astro serves responsive WebP versions.
- [og.png](public/og.png) is the original 1200 × 630 social preview. The site typeset the same artwork and title in HTML and CSS, then Chromium captured the composition.
- [PixelIcon.astro](src/components/PixelIcon.astro), [logo.svg](src/assets/logo.svg) and [favicon.svg](public/favicon.svg) are hand-authored vectors.
- The dashboard, scan and worktree recordings and posters in [public/demos](public/demos/) are unchanged assets from the pre-Rust repository. Keep the version context visible.

## Do's and Don'ts

### Do:

- **Do** check English and French labels at phone widths in both themes.
- **Do** preserve the blue 3px focus outline and the inset 2px focus outline inside the command window.
- **Do** honor reduced motion and let the cursor settle after its single 2.5s animation.

### Don't:

- **Don't** include the prompt or explanatory comment in copied commands.
- **Don't** use a screenshot in place of selectable commands or sample output.
- **Don't** turn the guide index into a grid of raised cards.
