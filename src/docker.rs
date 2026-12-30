//! Keep Docker operations bound to a verified local engine. Never expose a
//! prune action for volumes or follow a changed context during cleanup.
use crate::{
    cli::Risk,
    config::{amount, Settings},
    model::Item,
    system::{executable, run},
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::{env, process::Command};

fn docker(args: &[&str]) -> Result<String> {
    Ok(
        String::from_utf8(run(Command::new("docker").args(args), 6)?)?
            .trim()
            .to_owned(),
    )
}
fn engine() -> Result<(String, String)> {
    ensure!(env::var_os("DOCKER_HOST").is_none(), "custom docker host");
    // Inspect the active context once and bind subsequent commands to its
    // explicit name. JSON keeps socket paths and context names unambiguous.
    let (name, endpoint): (String, String) = serde_json::from_str(&docker(&[
        "context",
        "inspect",
        "--format",
        "[{{json .Name}},{{json .Endpoints.docker.Host}}]",
    ])?)?;
    ensure!(
        name.starts_with(|c: char| c.is_ascii_alphanumeric())
            && name
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.+".contains(&c)),
        "invalid Docker context"
    );
    ensure!(
        endpoint.starts_with("unix:///") && !endpoint.contains('\n'),
        "nonlocal Docker context"
    );
    Ok((name, endpoint))
}
// Keep probe eligibility and the fixed set of commands in sync.
const TARGETS: &[(&str, &str, Risk, &str)] = &[
    (
        "Build Cache",
        "docker-build-cache",
        Risk::Safe,
        "builder prune -a -f",
    ),
    (
        "Images",
        "docker-unused-images",
        Risk::Moderate,
        "image prune -a -f",
    ),
    (
        "Containers",
        "docker-stopped-containers",
        Risk::Caution,
        "container prune -f",
    ),
    ("Local Volumes", "docker-unused-volumes", Risk::Caution, ""),
];

fn parse(df: &str, name: &str, endpoint: &str) -> Vec<Item> {
    let rows = serde_json::from_str::<Vec<Value>>(df).unwrap_or_else(|_| {
        df.lines()
            .filter_map(|s| serde_json::from_str(s).ok())
            .collect()
    });
    rows.into_iter()
        .filter_map(|row| {
            let typ = row["Type"].as_str()?;
            let size = amount(row["Reclaimable"].as_str()?.split('(').next()?, false).ok()?;
            if size == 0 {
                return None;
            }
            let &(_, kind, risk, cmd) = TARGETS.iter().find(|t| t.0 == typ)?;
            let mut it = Item {
                id: format!("system:{kind}:{name}"),
                name: format!("Docker {typ} ({name})"),
                kind: kind.into(),
                category: "containers".into(),
                category_title: "Containers".into(),
                provider: "system".into(),
                cleanable: !cmd.is_empty(),
                risk,
                size,
                freed: size,
                method: "command".into(),
                veto: true,
                ..Default::default()
            };
            it.meta.insert("context".into(), name.into());
            it.meta.insert("endpoint".into(), endpoint.into());
            if cmd.is_empty() {
                it.report("Docker volumes may contain persistent data")
            } else {
                it.command = ["docker", "--context", name]
                    .into_iter()
                    .chain(cmd.split_whitespace())
                    .map(str::to_owned)
                    .collect();
                it.note =
                    "Reclaims space inside the local Docker engine. The VM disk may shrink later."
                        .into();
            }
            Some(it)
        })
        .collect()
}
fn inspect() -> Result<Vec<Item>> {
    let (context, endpoint) = engine()?;
    let data = docker(&["--context", &context, "system", "df", "--format", "json"])?;
    Ok(parse(&data, &context, &endpoint))
}
pub fn scan(s: &Settings, recommended_only: bool) -> Vec<Item> {
    // Engine usage has no last-used time and is never recommended. The
    // interactive smart picker still shows it for manual selection.
    if s.age > 0
        || recommended_only
        || !s.category("containers")
        || !executable("docker")
        || !TARGETS
            .iter()
            .any(|&(_, kind, risk, _)| risk <= s.risk && s.kind(kind, "system"))
    {
        return vec![];
    }
    s.progress.start("docker");
    let items = inspect().unwrap_or_default();
    s.progress.finish("docker", items.len());
    items
}
pub fn verify(it: &Item) -> Result<()> {
    let candidate = inspect()?
        .into_iter()
        .find(|x| x.id == it.id)
        .context("Docker target disappeared")?;
    ensure!(
        candidate.cleanable
            && candidate.meta == it.meta
            && candidate.command == it.command
            && candidate.size == it.size,
        "Docker context or usage changed"
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_fixed_commands_and_no_volume_prune() {
        let df = r#"{"Type":"Build Cache","Reclaimable":"17.6MB (30%)"}
{"Type":"Local Volumes","Reclaimable":"1.0GB (50%)"}"#;
        let v = parse(df, "local", "unix:///tmp/test");
        assert_eq!(v[0].size, 17_600_000);
        assert_eq!(
            v[0].command,
            [
                "docker",
                "--context",
                "local",
                "builder",
                "prune",
                "-a",
                "-f"
            ]
        );
        assert!(!v[1].cleanable);
        assert!(v[1].command.is_empty());
    }
}
