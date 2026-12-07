//! `repository.skills` and `repository.readSkill` through a real `otd`, on a fixture home.

mod common;

use std::path::Path;

use common::{Daemon, Timing, is_code};
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository, RepositoryId};
use ot_client::{OtApiClient, SkillFileBody, SkillSource, codes};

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
async fn discovers_and_reads_skills_and_refuses_escapes() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = std::fs::canonicalize(dir.path())?;
    let (data, repo_dir, home) = (root.join("data"), root.join("repo"), root.join("home"));
    std::fs::create_dir_all(&data)?;
    skill(
        &repo_dir.join(".agents/skills"),
        "ot-loop",
        "---\nname: ot-loop\ndescription: Drive a plan\n---\n# Loop\n",
    )?;
    std::fs::create_dir_all(repo_dir.join(".claude/skills"))?;
    std::os::unix::fs::symlink(
        repo_dir.join(".agents/skills/ot-loop"),
        repo_dir.join(".claude/skills/ot-loop"),
    )?;
    std::fs::create_dir_all(repo_dir.join(".agents/skills/ot-loop/scripts"))?;
    std::fs::write(
        repo_dir.join(".agents/skills/ot-loop/scripts/run.sh"),
        "echo hi\n",
    )?;
    std::fs::write(
        repo_dir.join(".agents/skills/ot-loop/blob.bin"),
        [0u8, 159, 146],
    )?;
    std::fs::write(repo_dir.join("secret.txt"), "secret")?;
    std::os::unix::fs::symlink(
        repo_dir.join("secret.txt"),
        repo_dir.join(".agents/skills/ot-loop/leak.txt"),
    )?;
    skill(&home.join(".claude/skills"), "graphify", "no frontmatter\n")?;
    let install = home.join("plugin-install");
    skill(&install.join("skills"), "pdf", "---\nname: pdf\n---\n")?;
    std::fs::create_dir_all(home.join(".claude/plugins"))?;
    std::fs::write(
        home.join(".claude/plugins/installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {
            "docs@market": [{"scope": "user", "installPath": install}]
        }})
        .to_string(),
    )?;

    let otd = Daemon::start_with_env(&data, FAST, &[], &[("HOME", &home)]).await?;
    let client = otd.unix().await?;
    let repo = client
        .repository_register(NewRepository {
            name: "app".to_owned(),
            ..NewRepository::default()
        })
        .await?;
    client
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

    let found = client.repository_skills(repo.id).await?;
    let names: Vec<(&str, SkillSource)> = found
        .skills
        .iter()
        .map(|s| (s.name.as_str(), s.source))
        .collect();
    assert_eq!(
        names,
        [
            ("ot-loop", SkillSource::Repository),
            ("graphify", SkillSource::Mac),
            ("docs:pdf", SkillSource::Plugin),
        ]
    );

    let path = found.skills[0].path.clone();
    let read = client
        .repository_read_skill(repo.id, path.clone(), None)
        .await?;
    assert!(matches!(&read.file.body, SkillFileBody::Text { text } if text.contains("# Loop")));
    let files: Vec<&str> = read.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(files, ["SKILL.md", "blob.bin", "scripts/run.sh"]);
    let blob = client
        .repository_read_skill(repo.id, path.clone(), Some("blob.bin".to_owned()))
        .await?;
    assert_eq!(blob.file.body, SkillFileBody::NotPreviewable);

    for bad in ["../../../secret.txt", "leak.txt"] {
        let refused = client
            .repository_read_skill(repo.id, path.clone(), Some(bad.to_owned()))
            .await;
        assert!(is_code(&refused, codes::INVALID), "{bad}: {refused:?}");
    }
    let outside = client
        .repository_read_skill(repo.id, repo_dir.to_string_lossy().into_owned(), None)
        .await;
    assert!(is_code(&outside, codes::NOT_FOUND), "{outside:?}");
    let unknown = client.repository_skills(RepositoryId::new_v7()).await;
    assert!(is_code(&unknown, codes::NOT_FOUND), "{unknown:?}");
    Ok(())
}
