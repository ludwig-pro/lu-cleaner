//! Download candidates share one directory and differ only by filename suffix.
use super::{items, Item, Risk, Settings, Source};
use std::{fs, os::unix::fs::MetadataExt, path::PathBuf};

const RULES: &[Source] = sources! {
    "system" "system" "" {
        "downloads-installers" Caution false "Downloads/*.[dD][mM][gG]";
        "downloads-installers" Caution false "Downloads/*.pkg";
        "downloads-archives" Caution false "Downloads/*.zip";
        "downloads-archives" Caution false "Downloads/*.tar.gz";
        "downloads-mobile-builds" Caution false "Downloads/*.ipa";
        "downloads-mobile-builds" Caution false "Downloads/*.apk";
    }
};

fn matches(name: &[u8], suffix: &str) -> bool {
    if suffix == ".[dD][mM][gG]" {
        name.len() >= 4 && name[name.len() - 4..].eq_ignore_ascii_case(b".dmg")
    } else {
        name.ends_with(suffix.as_bytes())
    }
}

struct Group {
    rule: &'static Source,
    suffix: &'static str,
    paths: Vec<PathBuf>,
}

fn groups(s: &Settings) -> Vec<Group> {
    // All download rules are caution-only. The smart picker still allows
    // manual choices even when a recommendation-only report would omit them.
    if s.recommended_only || s.risk < Risk::Caution || !s.category("system") {
        return Vec::new();
    }
    let mut groups: Vec<_> = RULES
        .iter()
        .filter(|rule| s.kind(rule.kind, rule.provider))
        .map(|rule| Group {
            rule,
            suffix: rule
                .path
                .strip_prefix("Downloads/*")
                .expect("download rule"),
            paths: Vec::new(),
        })
        .collect();
    if groups.is_empty() {
        return Vec::new();
    }
    // Expand the parent separately to reject links and cloud placeholders.
    for dir in crate::catalog::expand(&s.home, "Downloads") {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if crate::cancelled() {
                break;
            }
            let name = entry.file_name();
            for group in &mut groups {
                if matches(name.as_encoded_bytes(), group.suffix)
                    && entry.metadata().is_ok_and(|m| {
                        !m.is_symlink()
                            && !crate::walk::dataless(&m)
                            && (!m.is_file() || m.blocks() * 512 >= s.min)
                    })
                {
                    group.paths.push(entry.path());
                }
            }
        }
    }
    groups
}

pub(super) fn scan(s: &Settings) -> impl Iterator<Item = Item> + '_ {
    // Emit one group at a time in rule order, without a second list of items.
    groups(s)
        .into_iter()
        .flat_map(move |g| items(g.rule, s, g.paths))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{catalog::expand_if, cli::Cli};
    use clap::Parser;
    use std::os::unix::fs::symlink;

    #[test]
    fn suffixes_match_the_original_globs_for_non_utf8_names() {
        for rule in RULES {
            let suffix = rule.path.strip_prefix("Downloads/*").unwrap();
            let glob = glob::Pattern::new(&format!("*{suffix}")).unwrap();
            for name in [
                b"bad-\xff.zip".as_slice(),
                b"\xff.DMG",
                b"\xff.apk",
                b"foo.zi\xff",
            ] {
                assert_eq!(
                    matches(name, suffix),
                    glob.matches(&String::from_utf8_lossy(name))
                );
            }
        }
    }

    #[test]
    fn one_pass_matches_the_six_globs_in_rule_order() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().canonicalize().unwrap();
        let dir = root.join("Downloads");
        fs::create_dir(&dir).unwrap();
        for name in [
            "test.DmG",
            ".dmg",
            "test.pkg",
            "test.zip",
            "test.tar.gz",
            "test.ipa",
            "test.apk",
            "upper-0.PKG",
            "upper-1.ZIP",
            "upper-2.TAR.gz",
            "upper-3.APK",
            "data.zip.txt",
            "test.jpg",
            ".zip",
            "résumé.pkg",
            "build.zip.ipa",
        ] {
            fs::write(dir.join(name), "data").unwrap();
        }
        fs::write(dir.join("empty.apk"), "").unwrap();
        fs::create_dir(dir.join("folder.pkg")).unwrap();
        symlink(dir.join("test.zip"), dir.join("link.zip")).unwrap();
        let cli = Cli::parse_from(["lu-cleaner", "scan"]);
        let mut s = Settings::new(&cli, root).unwrap();
        for min in [0, 1, 1 << 20] {
            s.min = min;
            let expected: Vec<_> = RULES
                .iter()
                .flat_map(|rule| {
                    let paths = expand_if(&s.home, rule.path, |m| {
                        !m.is_file() || m.blocks() * 512 >= s.min
                    });
                    items(rule, &s, paths)
                })
                .collect();
            let paths = |rows: Vec<Item>| {
                rows.into_iter()
                    .map(|it| (it.kind, it.path))
                    .collect::<Vec<_>>()
            };
            assert_eq!(paths(scan(&s).collect()), paths(expected));
        }
    }
}
