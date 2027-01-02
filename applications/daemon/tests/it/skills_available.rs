//! `skills.available` through a real `otd`: a temp checkout and a fake home, each holding skills,
//! read for the driver a chat runs.

use std::path::Path;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{CheckoutId, CheckoutKind, NewCheckout, NewRepository};
use ot_client::{OtApiClient, SkillSource, codes};

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

fn skill(dir: &Path, folder: &str, body: &str) -> anyhow::Result<()> {
    let d = dir.join(folder);
    std::fs::create_dir_all(&d)?;
    std::fs::write(d.join("SKILL.md"), body)?;
    Ok(())
}

#[tokio::test]
async fn lists_the_drivers_skills_with_the_checkout_winning() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let (data, repo_dir, home) = (root.join("data"), root.join("repo"), root.join("home"));
    std::fs::create_dir_all(&data)?;
    skill(
        &repo_dir.join(".claude/skills"),
        "review",
        "---\nname: review\ndescription: The repo's review\n---\n",
    )?;
    skill(
        &repo_dir.join(".agents/skills"),
        "ot-loop",
        "---\nname: ot-loop\ndescription: Drive a plan\n---\n",
    )?;
    skill(
        &home.join(".claude/skills"),
        "review",
        "---\nname: review\ndescription: The home's review\n---\n",
    )?;
    skill(&home.join(".claude/skills"), "graphify", "no frontmatter\n")?;
    skill(
        &home.join(".codex/skills"),
        "deploy",
        "---\nname: deploy\ndescription: Ship it\n---\n",
    )?;

    let otd = Daemon::start_with_env(&data, FAST, &[], &[(ot_platform::HOME_VAR, &home)]).await?;
    let client = otd.unix().await?;
    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    let checkout = client
        .checkout_register(NewCheckout {
            repository_id: repo.id,
            kind: CheckoutKind::Primary,
            path: repo_dir.to_string_lossy().into_owned(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;

    let claude = client
        .skills_available(vec![checkout.id], "claude".to_owned())
        .await?;
    let got: Vec<_> = claude
        .iter()
        .map(|s| (s.slug.as_str(), s.description.as_deref(), s.source))
        .collect();
    assert_eq!(
        got,
        [
            ("graphify", None, SkillSource::Mac),
            ("review", Some("The repo's review"), SkillSource::Repository),
        ]
    );

    let codex = client
        .skills_available(vec![checkout.id], "codex".to_owned())
        .await?;
    let got: Vec<_> = codex.iter().map(|s| (s.slug.as_str(), s.source)).collect();
    assert_eq!(
        got,
        [
            ("deploy", SkillSource::Mac),
            ("ot-loop", SkillSource::Repository)
        ]
    );

    let home_only = client
        .skills_available(Vec::new(), "claude".to_owned())
        .await?;
    assert_eq!(
        home_only
            .iter()
            .find(|s| s.slug == "review")
            .map(|s| s.source),
        Some(SkillSource::Mac)
    );

    let unknown = client
        .skills_available(vec![CheckoutId::new_v7()], "claude".to_owned())
        .await;
    assert!(is_code(&unknown, codes::NOT_FOUND), "{unknown:?}");
    let bad_driver = client
        .skills_available(vec![checkout.id], "nope".to_owned())
        .await;
    assert!(is_code(&bad_driver, codes::INVALID), "{bad_driver:?}");
    Ok(())
}
