//! `repository.skills`, `repository.readSkill`, `skills.catalog` and `skills.compareCopies` through
//! a real `otd`, on a fixture home.

use std::path::Path;

use crate::common::{Daemon, Timing, is_code};
use ot_client::domain::{CheckoutKind, NewCheckout, NewRepository, RepositoryId, SkillScope};
use ot_client::{OtApiClient, SkillFileBody, SkillFileDifference, SkillSource, codes};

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
    let root = ot_platform::files::canonicalize(dir.path())?;
    let (data, repo_dir, home) = (root.join("data"), root.join("repo"), root.join("home"));
    std::fs::create_dir_all(&data)?;
    skill(
        &repo_dir.join(".agents/skills"),
        "ot-loop",
        "---\nname: ot-loop\ndescription: Drive a plan\n---\n# Loop\n",
    )?;
    std::fs::create_dir_all(repo_dir.join(".claude/skills"))?;
    ot_platform::files::link_folder(
        &repo_dir.join(".agents/skills/ot-loop"),
        &repo_dir.join(".claude/skills/ot-loop"),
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
    // A link to a file needs administrator rights on Windows.
    #[cfg(unix)]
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

    let otd = Daemon::start_with_env(&data, FAST, &[], &[(ot_platform::HOME_VAR, &home)]).await?;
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

#[tokio::test]
async fn the_catalog_lists_every_skill_with_its_copies() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let root = ot_platform::files::canonicalize(dir.path())?;
    let (data, home) = (root.join("data"), root.join("home"));
    std::fs::create_dir_all(&data)?;
    let repo_dirs = [root.join("one"), root.join("two")];
    let shared = "---\nname: shared\ndescription: The same in both\n---\n# Shared\n";
    for (repo, edited) in repo_dirs.iter().zip(["one\n", "two\n"]) {
        let skills = repo.join(".agents/skills");
        skill(&skills, "shared", shared)?;
        skill(&skills, "forked", "---\nname: forked\n---\n")?;
        // Same paths and sizes, so only the contents tell the copies apart.
        std::fs::write(skills.join("forked/notes.md"), edited)?;
        std::fs::create_dir_all(repo.join(".claude/skills"))?;
        ot_platform::files::link_folder(
            &skills.join("shared"),
            &repo.join(".claude/skills/shared"),
        )?;
    }
    let mine = home.join(".claude/skills");
    skill(
        &mine,
        "graphify",
        "---\nname: graphify\ndescription: Graphs\n---\n",
    )?;
    skill(&mine, "secret", "---\nname: secret\n---\n")?;
    let (user, project) = (home.join("user-plugin"), home.join("project-plugin"));
    skill(&user.join("skills"), "pdf", "---\nname: pdf\n---\n")?;
    skill(&project.join("skills"), "lint", "---\nname: lint\n---\n")?;
    std::fs::create_dir_all(home.join(".claude/plugins"))?;
    std::fs::write(
        home.join(".claude/plugins/installed_plugins.json"),
        serde_json::json!({"version": 2, "plugins": {
            "docs@market": [{"scope": "user", "installPath": user}],
            "tools@market": [
                {"scope": "project", "projectPath": repo_dirs[1], "installPath": project}
            ],
        }})
        .to_string(),
    )?;

    let otd = Daemon::start_with_env(&data, FAST, &[], &[(ot_platform::HOME_VAR, &home)]).await?;
    let client = otd.unix().await?;
    let mut ids = Vec::new();
    for (name, path) in ["one", "two"].into_iter().zip(&repo_dirs) {
        let repo = client
            .repository_register(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?;
        client
            .checkout_register(NewCheckout {
                repository_id: repo.id,
                kind: CheckoutKind::Primary,
                path: path.to_string_lossy().into_owned(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        ids.push(repo.id);
    }
    client
        .skills_set_hidden("secret".parse()?, SkillScope::Global, Some(true))
        .await?;
    client
        .skills_set_hidden(
            "secret".parse()?,
            SkillScope::Repository(ids[0]),
            Some(false),
        )
        .await?;

    let catalog = client.skills_catalog().await?.skills;
    let names: Vec<&str> = catalog.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "docs:pdf",
            "forked",
            "graphify",
            "secret",
            "shared",
            "tools:lint"
        ]
    );
    let [pdf, forked, graphify, secret, shared, lint] = catalog.as_slice() else {
        anyhow::bail!("{catalog:?}");
    };
    let sources = |skill: &ot_client::CatalogSkill| -> Vec<(SkillSource, Option<RepositoryId>)> {
        skill
            .copies
            .iter()
            .map(|copy| (copy.source, copy.repository_id))
            .collect()
    };
    let both = [
        (SkillSource::Repository, Some(ids[0])),
        (SkillSource::Repository, Some(ids[1])),
    ];

    assert_eq!(sources(shared), both);
    assert_eq!(shared.repository_ids, ids);
    assert_eq!(shared.description.as_deref(), Some("The same in both"));
    assert!(!shared.differs);
    let files: Vec<_> = shared.copies[0]
        .files
        .iter()
        .map(|f| (f.path.as_str(), f.lines))
        .collect();
    assert_eq!(files, [("SKILL.md", Some(5))]);

    assert_eq!(sources(forked), both);
    assert!(forked.differs && shared.differences.is_none());
    let differences = forked.differences.as_ref().expect("differences");
    let [from, to] = [0, 1].map(|n| forked.copies[n].path.clone());
    assert!([&from, &to].contains(&&differences.reference));
    let [other] = differences.copies.as_slice() else {
        anyhow::bail!("{differences:?}");
    };
    assert_eq!(other.differing, ["notes.md"]);
    // Written moments apart, so neither is known to be older.
    assert!(!other.older);

    let compare = |name: &str, from: &str, to: &str, file: Option<&str>| {
        client.skills_compare_copies(
            name.to_owned(),
            from.to_owned(),
            to.to_owned(),
            file.map(str::to_owned),
        )
    };
    let same = compare("forked", &from, &to, None).await?;
    assert_eq!(same.file, "SKILL.md");
    assert_eq!(same.difference, SkillFileDifference::Same);
    let notes = compare("forked", &from, &to, Some("notes.md")).await?;
    let SkillFileDifference::Lines { hunks, .. } = notes.difference else {
        anyhow::bail!("{notes:?}");
    };
    let lines: Vec<&str> = hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
    assert_eq!(lines, ["one", "two"]);
    let escaped = compare("forked", &from, &to, Some("../shared/SKILL.md")).await;
    assert!(is_code(&escaped, codes::INVALID), "{escaped:?}");
    // Only the named skill's own copies: not another folder, nor another skill's.
    let home_dir = home.to_string_lossy();
    for (name, to) in [
        ("forked", &*home_dir),
        ("forked", shared.copies[0].path.as_str()),
        ("nope", to.as_str()),
    ] {
        let refused = compare(name, &from, to, None).await;
        assert!(
            is_code(&refused, codes::NOT_FOUND),
            "{name} {to}: {refused:?}"
        );
    }
    assert_eq!(forked.description, None);

    assert_eq!(sources(graphify), [(SkillSource::Mac, None)]);
    assert!(graphify.repository_ids.is_empty());
    assert!(!graphify.differs && !graphify.hidden_globally);

    assert!(secret.hidden_globally);
    let overrides: Vec<_> = secret
        .repository_overrides
        .iter()
        .map(|o| (o.repository_id, o.hidden))
        .collect();
    assert_eq!(overrides, [(ids[0], false)]);

    assert_eq!(sources(pdf), [(SkillSource::Plugin, None)]);
    assert_eq!(pdf.copies[0].plugin.as_deref(), Some("docs"));
    // A plugin installed for one project is that project's, but the repository does not carry it.
    assert_eq!(sources(lint), [(SkillSource::Plugin, Some(ids[1]))]);
    assert!(lint.repository_ids.is_empty());
    Ok(())
}
