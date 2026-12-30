use super::*;
use clap::Parser;
use unicode_width::UnicodeWidthStr;
use KeyCode::*;

fn with_picker(args: &[&str], test: impl FnOnce(&mut Picker<'_>)) {
    let dir = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"].iter().chain(args));
    let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
    let mut items = vec![];
    for (cat, path, size, risk) in [
        ("worktrees", "dev/café", 9_000_000_000, Risk::Caution),
        (
            "artifacts",
            "dev/café/node_modules",
            3_000_000_000,
            Risk::Safe,
        ),
        (
            "artifacts",
            "dev/さくら/Pods",
            2_000_000_000,
            Risk::Moderate,
        ),
        ("android", "sdk/device", 1_000_000_000, Risk::Never),
    ] {
        let mut item = Item::new(cat, cat, "test", path, dir.path().join(path), risk);
        item.size = size;
        item.freed = size / 2;
        item.recommended = risk <= Risk::Moderate;
        item.note = "Dependencies can be reinstalled.".into();
        if risk == Risk::Caution {
            item.warn = "Uncommitted changes".into()
        }
        items.push(item)
    }
    let report = Report {
        items,
        ms: 1900,
        errors: Default::default(),
        timing: Default::default(),
        deep: None,
    };
    let mut picker = Picker::new(&cli, &settings, &report);
    picker.disk = serde_json::json!({"used":98_000_000_000_u64,"free":2_000_000_000_u64,"total":100_000_000_000_u64});
    test(&mut picker);
}

fn keys(p: &mut Picker<'_>, keys: &[KeyCode]) {
    for k in keys {
        assert!(matches!(p.handle(*k, 10), Action::Continue))
    }
}

fn lines(p: &Picker<'_>, w: usize, h: usize) -> Vec<String> {
    let (frame, page) = p.render(w, h, true);
    assert_eq!(frame.len(), h);
    assert!(page > 0);
    frame
        .iter()
        .map(|line| {
            let text = line.text();
            assert!(text.width() <= w, "{w}×{h} {text:?}");
            assert!(!text.chars().any(char::is_control));
            text
        })
        .collect()
}

#[test]
fn dashboard_has_adjacent_headings_and_live_preview() {
    with_picker(&[], |p| {
        let rows = lines(p, 180, 40);
        let header = rows.iter().position(|l| l.contains("CATEGORY")).unwrap();
        let data = rows.iter().position(|l| l.contains("› Worktrees")).unwrap();
        assert!((1..=2).contains(&(data - header)));
        assert!(rows[header].contains("RECLAIMABLE"));
        assert!(rows[data].contains("4.5 GB"));
        let screen = rows.join("\n");
        assert!(screen.contains("98% used"));
        assert!(screen.contains("0 selected"));
        assert!(screen.contains("9.0 GB"));
        assert!(screen.contains("Uncommitted changes"));
        assert_eq!(p.reclaimable, 5_500_000_000);
        keys(p, &[Down]);
        let next = lines(p, 180, 40).join("\n");
        assert!(next.contains("dev/さくら/Pods"));
        assert!(!next.contains("Uncommitted changes"));
        assert!(lines(p, 79, 24).join("\n").contains("dev/さくら/Pods"));
        keys(p, &[Enter, Esc]);
        assert_eq!(p.pos, 1);
        assert!(p.grouped());
    });
}

#[test]
fn preview_distinguishes_read_only_from_zero_reclaimable_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"]);
    let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
    let mut report = Report {
        items: vec![
            Item::new(
                "android",
                "android",
                "test",
                "device",
                dir.path().join("device"),
                Risk::Never,
            ),
            Item::new(
                "android",
                "android",
                "test",
                "image",
                dir.path().join("image"),
                Risk::Safe,
            ),
        ],
        ms: 0,
        errors: Default::default(),
        timing: Default::default(),
        deep: None,
    };
    for enabled in [false, true] {
        report.items[1].cleanable = enabled;
        let picker = Picker::new(&cli, &settings, &report);
        assert_eq!(picker.groups[0].size, 0);
        let screen = lines(&picker, 120, 36).join("\n");
        assert_eq!(screen.contains("Nothing selected here"), enabled);
        assert_eq!(screen.contains("View only"), !enabled);
    }
}

#[test]
fn smart_filter_and_review_keep_a_global_deduplicated_selection() {
    with_picker(&[], |p| {
        assert!(p.selection.items.is_empty());
        keys(
            p,
            &[
                Char('/'),
                Char('/'),
                Char('P'),
                Char('o'),
                Char('D'),
                Enter,
                Char('a'),
            ],
        );
        assert_eq!(p.selection.items.len(), 1);
        assert_eq!(p.selection.estimate, 1_000_000_000);
        keys(p, &[Esc, Char('a')]);
        assert_eq!(p.selection.items.len(), 2);
        assert_eq!(p.groups[1].selected_size, 2_500_000_000);
        keys(p, &[Enter, Char(' '), Char('d')]);
        assert_eq!(p.selection.items.len(), 3);
        assert_eq!(p.selection.estimate, 5_500_000_000);
        let display = lines(p, 80, 24).join("\n");
        assert!(display.contains("Type yes"));
        assert!(display.contains("node_modules"));
        keys(p, &[Char('y'), Enter]);
        assert!(!matches!(p.input, Input::Review { .. }));
        keys(p, &[Char('d'), Down, Down]);
        assert!(lines(p, 80, 24).join("\n").contains("3 / 3"));
        keys(p, &[Esc]);
        assert_eq!(p.pos, 0);
        keys(p, &[Char('d'), Char('y'), Char('e'), Char('s')]);
        assert!(matches!(p.handle(Enter, 10), Action::Confirm));
    });
}

#[test]
fn read_only_items_and_empty_filters_do_not_create_actions() {
    with_picker(&[], |p| {
        keys(p, &[End, Enter, Char(' '), Char('a'), Char('d')]);
        assert!(p.selection.items.is_empty());
        assert!(lines(p, 120, 21).join("\n").contains("View only"));
        // This name exists only in another category. The random temporary
        // home path is also searchable, so avoid single ASCII letters.
        keys(
            p,
            &[Char('/'), Char('さ'), Enter, PageDown, Char(' '), Char('d')],
        );
        assert!(lines(p, 80, 24).join("\n").contains("No matching items"));
        assert!(p.selection.items.is_empty());
        keys(p, &[Esc, Esc, Char('a'), Char('u'), Char('d')]);
        assert!(matches!(p.input, Input::Browse));
        assert!(matches!(p.handle(Char('q'), 10), Action::Quit));
    });
}

#[test]
fn filtering_restores_matches_after_edits_and_category_changes() {
    with_picker(&[], |p| {
        keys(p, &[Enter, Char('/'), Char('é'), Char('/'), Char('n')]);
        assert!(p.visible().is_empty());
        keys(p, &[Backspace, Backspace]);
        assert_eq!(p.visible().len(), 1);
        assert_eq!(p.visible()[0].category, "worktrees");
        keys(p, &[Esc, Esc, Char('/'), Char('é')]);
        assert_eq!(p.visible().len(), 2);
        keys(p, &[Char('/'), Char('N'), Enter, Char(' ')]);
        assert_eq!(p.selection.items.len(), 1);
        assert_eq!(p.selection.items[0].category, "artifacts");
    });
}

#[test]
fn extending_a_query_can_change_a_previous_lowercase_character() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"]);
    let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
    let report = Report {
        items: vec![Item::new(
            "artifacts",
            "artifacts",
            "test",
            "ΟΣΑ",
            dir.path().join("test"),
            Risk::Safe,
        )],
        ms: 0,
        errors: Default::default(),
        timing: Default::default(),
        deep: None,
    };
    let mut p = Picker::new(&cli, &settings, &report);
    keys(&mut p, &[Char('/'), Char('Ο'), Char('Σ')]);
    assert!(p.visible().is_empty());
    keys(&mut p, &[Char('Α')]);
    assert_eq!(p.visible().len(), 1);
}

#[test]
fn broad_search_prefix_never_truncates_later_matches() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"]);
    let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
    let report = Report {
        items: (0..1025)
            .map(|i| {
                Item::new(
                    "artifacts",
                    "artifacts",
                    "test",
                    "project",
                    format!("project-{i}").into(),
                    Risk::Safe,
                )
            })
            .collect(),
        ms: 0,
        errors: Default::default(),
        timing: Default::default(),
        deep: None,
    };
    let mut p = Picker::new(&cli, &settings, &report);
    keys(&mut p, &[Char('/'), Char('p')]);
    assert_eq!(p.visible().len(), 1025);
    for c in "roject-1024".chars() {
        keys(&mut p, &[Char(c)]);
    }
    assert_eq!(p.visible().len(), 1);
    assert_eq!(p.visible()[0].first(), Path::new("project-1024"));
}

#[test]
fn command_picker_and_confirmation_preserve_mode_and_note() {
    with_picker(&["artifacts", "--smart", "--dry-run"], |p| {
        assert!(!p.grouped());
        assert_eq!(p.selection.items.len(), 2);
        keys(p, &[Down, Enter]);
        assert!(lines(p, 83, 20)
            .join("\n")
            .contains("Dependencies can be reinstalled."));
        keys(p, &[Char('d')]);
        assert!(lines(p, 78, 20).join("\n").contains("Dry run"));
        keys(p, &[Char('y')]);
        assert!(matches!(p.handle(Enter, 10), Action::Confirm));
    });
    with_picker(&["--trash", "--smart"], |p| {
        keys(p, &[Char('d')]);
        assert!(lines(p, 78, 22).join("\n").contains("Move to Trash"));
    });
}

#[test]
fn every_view_fits_after_resizing_and_hides_terminal_controls() {
    with_picker(&[], |p| {
        for k in [
            Null,
            Enter,
            Char('i'),
            Char('?'),
            Esc,
            Char(' '),
            Char('d'),
            Esc,
            Char('/'),
            Char('界'),
            Char('\x1b'),
            Char('\n'),
        ] {
            keys(p, &[k]);
            for (w, h) in [
                (1, 1),
                (3, 2),
                (10, 4),
                (27, 6),
                (40, 11),
                (52, 18),
                (55, 23),
                (79, 24),
                (90, 32),
                (111, 29),
                (119, 30),
                (140, 30),
                (180, 42),
            ] {
                lines(p, w, h);
            }
        }
        let no_color = p.render(180, 40, false).0;
        assert!(no_color.iter().all(|l| !l.text().contains('▀')));
    });
}

#[test]
fn disk_explorer_uses_original_name_for_navigation() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let entry = crate::scan::AnalysisEntry {
        parent: Path::new("/tmp/parent"),
        name: OsStr::from_bytes(b"dir-\xff").into(),
        size: 0,
        dir: true,
        files: 0,
        unreadable: 0,
    };
    assert_eq!(entry.name(), "dir-\u{fffd}");
    assert_eq!(entry.path().as_os_str().as_bytes(), b"/tmp/parent/dir-\xff");
}

#[test]
fn disk_explorer_handles_empty_and_untrusted_names() {
    let entry = crate::scan::AnalysisEntry {
        parent: Path::new("/tmp"),
        name: std::ffi::OsStr::new("workspace\n\u{1b}[2J").into(),
        size: 1000,
        dir: true,
        files: 1,
        unreadable: 0,
    };
    for entries in [&[][..], &[entry][..]] {
        for (w, h) in [(1, 1), (45, 8), (120, 24)] {
            let (lines, page) = view::explorer(w, h, Path::new("/tmp"), entries, 0);
            assert!(page > 0);
            for l in lines {
                assert!(l.text().width() <= w);
                assert!(!l.text().chars().any(char::is_control))
            }
        }
    }
}

#[test]
fn incomplete_scan_directs_the_user_to_the_provider_warning() {
    with_picker(&[], |p| {
        p.issues
            .push("catalog  ·  some entries could not be inspected".into());
        for w in [79, 118, 180] {
            let frame = lines(p, w, 36).join("\n");
            assert!(frame.contains("Partial scan"));
            assert!(!frame.contains("✓ Fast scan"));
        }
        keys(p, &[Char('?')]);
        assert!(lines(p, 98, 22)
            .join("\n")
            .contains("some entries could not be inspected"));
        keys(p, &[Esc]);
        assert!(p.grouped());
    });
}

#[test]
fn live_scan_shows_sampled_paths_and_real_measurement_totals() {
    let home = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"]);
    let mut s = Settings::new(&cli, home.path().to_owned()).unwrap();
    s.progress = crate::progress::Progress::new(true);
    let render = |w, h| {
        let lines = view::scanning(w, h, &s, &s.progress.snapshot(), Duration::from_secs(2));
        assert_eq!(lines.len(), h);
        lines
            .iter()
            .map(|line| {
                let text = line.text();
                assert!(text.width() <= w && !text.chars().any(char::is_control));
                text
            })
            .collect::<Vec<_>>()
            .join("\n")
    };
    s.progress.start("artifacts");
    s.progress.directory(&s.home.join("dev/さくら"));
    s.progress.directory(&s.home.join("ignored-between-frames"));
    let first = render(80, 24);
    assert!(first.contains("Build artifacts") && first.contains("2 directory visits"));
    assert!(first.contains("~/dev/さくら") && !first.contains("ignored-between-frames"));
    assert!(!first.contains("Measuring"));
    s.progress.finish("artifacts", 2);
    s.progress.start("docker");
    s.progress.measuring(3);
    s.progress
        .path(&s.home.join("dev/さくら/\x1b[2J\nnode_modules"));
    s.progress.complete();
    let sizing = render(80, 24);
    assert!(
        sizing.contains("1/3") && sizing.contains("2 items") && sizing.contains("node_modules")
    );
    for h in 1..=18 {
        for w in [1, 16, 42, 80] {
            render(w, h);
        }
    }
    s.progress.complete();
    s.progress.complete();
    let waiting = render(80, 24);
    assert!(waiting.contains("Waiting for Docker") && waiting.contains("3 paths processed"));
    s.progress.finish("docker", 0);
    s.progress.checking();
    assert!(render(80, 24).contains("Checking running processes"));
}

#[test]
fn cleanup_tracks_checks_outcomes_and_scrollable_summary() {
    use crate::clean::Update;
    with_picker(&["--dry-run"], |picker| {
        let mut state = Cleanup::default();
        let render = |state: &Cleanup<'_>, w, h| {
            let (lines, page) = picker.cleanup_view(w, h, state);
            assert!(page > 0);
            assert_eq!(lines.len(), h);
            lines
                .iter()
                .map(|line| {
                    let text = line.text();
                    assert!(text.width() <= w && !text.chars().any(char::is_control));
                    text
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        state.update(Update::Plan(4));
        state.update(Update::Active(&picker.items[1], "Checking"));
        let live = render(&state, 80, 24);
        assert!(live.contains("Checking") && live.contains("~/dev/café/node_modules"));
        assert!(live.contains("Ctrl+C") && live.contains("Dry run"));
        for (item, status) in picker
            .items
            .iter()
            .zip(["dry-run", "covered", "skipped", "failed"])
        {
            state.update(Update::Result {
                item,
                status,
                estimated: 1_000_000,
                trashed: 0,
                message: if status == "skipped" {
                    "changed\x1b\npath".into()
                } else {
                    String::new()
                },
            });
        }
        state.finished = true;
        movement(Up, &mut state.pos, state.rows.len(), 1);
        let summary = render(&state, 86, 24);
        for text in [
            "Finished with issues",
            "4/4",
            "1 simulated",
            "1 failed",
            "1 skipped",
            "1 covered",
            "1.0 MB estimated freed",
            "changed  path",
            "browse results",
        ] {
            assert!(summary.contains(text), "{summary}");
        }
        for h in 1..=16 {
            for w in [1, 20, 74, 75, 120] {
                render(&state, w, h);
            }
        }
    });
}

#[test]
fn toggles_match_full_refresh_in_report_order() {
    with_picker(&[], |base| {
        let dir = tempfile::tempdir().unwrap();
        let cli = Cli::parse_from(["lu-cleaner"]);
        let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
        for case in ["overlap", "disjoint", "duplicate ID"] {
            let mut items = base.items.to_vec();
            if case != "overlap" {
                items[0].path = Some("/other".into());
            }
            if case == "duplicate ID" {
                items[1].id = items[0].id.clone();
            }
            items[2].require_force = true;
            items[1].paths.push("/another".into());
            items[1].stats = [17, 29]
                .map(|freed| crate::walk::Stats {
                    freed,
                    ..Default::default()
                })
                .into();
            let report = Report {
                items,
                ms: 0,
                errors: Default::default(),
                timing: Default::default(),
                deep: None,
            };
            let mut p = Picker::new(&cli, &settings, &report);
            let mut reference = Picker::new(&cli, &settings, &report);
            assert_eq!(p.unique_ids, case != "duplicate ID");
            assert_eq!(p.disjoint, case != "overlap");
            for i in [2, 0, 1, 0, 2, 1, 0, 1, 2] {
                p.toggle(&report.items[i]);
                let id = &report.items[i].id;
                if !reference.selection.ids.remove(id) {
                    reference.selection.ids.insert(id.clone());
                }
                reference.refresh_selection();
                let snapshot = |picker: &Picker<'_>| {
                    (
                        picker
                            .selection
                            .items
                            .iter()
                            .map(|x| x.name.clone())
                            .collect::<Vec<_>>(),
                        picker.selection.estimate,
                        picker
                            .groups
                            .iter()
                            .map(|g| (g.selected, g.selected_size))
                            .collect::<Vec<_>>(),
                    )
                };
                assert_eq!(snapshot(&p), snapshot(&reference), "{case} row {i}");
            }
        }
    })
}

#[test]
fn bulk_selection_uses_target_stats_and_checks_duplicate_id_rows() {
    let dir = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"]);
    let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
    let bundle = Item {
        id: "bundle".into(),
        category: "artifacts".into(),
        path: Some("/a".into()),
        paths: vec!["/b".into(), "/c".into()],
        // The last target has no stats and must use the item estimate.
        stats: [17, 29]
            .map(|freed| crate::walk::Stats {
                freed,
                ..Default::default()
            })
            .into(),
        freed: 13,
        cleanable: true,
        recommended: true,
        ..Item::default()
    };
    let command = Item {
        id: "command".into(),
        category: "worktrees".into(),
        freed: 7,
        cleanable: true,
        recommended: true,
        ..Item::default()
    };
    let mut report = Report {
        items: vec![bundle, command],
        ms: 0,
        errors: Default::default(),
        timing: Default::default(),
        deep: None,
    };
    // Exercise both the fast path and a non-cleanable row selected via
    // a duplicate ID. The latter was outside the disjointness check.
    for duplicate in [false, true] {
        if duplicate {
            report.items.push(Item {
                id: "bundle".into(),
                category: "artifacts".into(),
                path: Some("/a/cache".into()),
                freed: 1000,
                risk: Risk::Never,
                ..Item::default()
            });
        }
        let mut p = Picker::new(&cli, &settings, &report);
        assert!(p.disjoint);
        assert_eq!(p.recommended, 66);
        keys(&mut p, &[Char('a'), Char('a')]);
        assert_eq!(p.selection.items.len(), report.items.len());
        assert_eq!(p.selection.estimate, 66);
        assert_eq!(p.groups[0].selected_size, 7);
        assert_eq!(p.groups[1].selected_size, 59);
        assert_eq!(p.groups[1].selected, report.items.len() - 1);
        keys(&mut p, &[Char('d')]);
        assert!(matches!(p.input, Input::Review { caution, .. } if caution == duplicate));
    }
}

#[test]
fn review_recovers_missing_rows_and_requires_full_confirmation() {
    with_picker(&[], |p| {
        keys(p, &[Char('a'), Enter, Char(' ')]);
        assert_eq!(p.selection.items.len(), 3);
        // Simulate a stale preview missing the selected caution item.
        p.selection.items.remove(0);
        p.selection.estimate = 0;
        keys(p, &[Char('d')]);
        assert_eq!(p.selection.items.len(), 3);
        assert_eq!(p.selection.estimate, 5_500_000_000);
        assert!(matches!(p.input, Input::Review { caution: true, .. }));
        keys(p, &[Char('y'), Enter]);
        keys(p, &[Char(' '), Char('d')]);
        assert!(matches!(p.input, Input::Review { caution: false, .. }));
        keys(p, &[Char('y')]);
        assert!(matches!(p.handle(Enter, 10), Action::Confirm));
    })
}

#[test]
#[ignore = "manual picker latency benchmark"]
fn profile_picker() {
    use std::{hint::black_box, time::Instant};
    let dir = tempfile::tempdir().unwrap();
    let cli = Cli::parse_from(["lu-cleaner"]);
    let settings = Settings::new(&cli, dir.path().to_owned()).unwrap();
    for n in [100, 10000, 100000] {
        let items = (0..n)
            .map(|i| {
                let path = format!("/Users/test/dev/project-{:06}/node_modules", i * 3571 % n);
                let mut item = Item::new(
                    "artifacts",
                    "artifacts",
                    "node_modules",
                    "Node dependencies",
                    path.into(),
                    Risk::Safe,
                );
                item.size = 20000000;
                item.freed = item.size;
                item.recommended = true;
                item
            })
            .collect();
        let report = Report {
            items,
            ms: 1900,
            errors: Default::default(),
            timing: Default::default(),
            deep: None,
        };
        let start = Instant::now();
        let mut p = Picker::new(&cli, &settings, &report);
        eprintln!("n={n} init {:?}", start.elapsed());
        keys(&mut p, &[Enter]);
        for (label, action, reps) in [
            ("move", Down, 21),
            ("sparse", Char(' '), 20),
            ("all", Char('a'), 1),
            ("dense", Char(' '), 10),
        ] {
            let mut runs = Vec::new();
            for _ in 0..reps {
                let t = Instant::now();
                keys(&mut p, &[action]);
                black_box(p.render(120, 36, true));
                runs.push(t.elapsed());
            }
            runs.sort();
            eprintln!(
                "{label} {:?} selected {} total {}",
                runs[reps / 2],
                p.selection.items.len(),
                p.selection.estimate
            );
        }
    }
}
