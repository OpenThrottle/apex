//! A project's picture from its repository's `.openthrottle/project.json` (plan 01a2bf50).

use std::path::PathBuf;

use ot_api::domain::{
    CheckoutKind, NewCheckout, NewProject, NewRepository, ProjectId, RepositoryId,
};
use ot_api::{Base64Bytes, OtApiServer as _};
use ot_service::{Config, Service};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\none";
const OTHER: &[u8] = b"\x89PNG\r\n\x1a\nanother";

struct Fixture {
    dir: tempfile::TempDir,
    service: Service,
    project: ProjectId,
    repository: RepositoryId,
}

impl Fixture {
    /// A project with one repository, whose file names `logo.png`.
    async fn new() -> anyhow::Result<Self> {
        let dir = tempfile::tempdir()?;
        let config = Config {
            model_dir: dir.path().join("no-model"),
            ..Config::default()
        };
        let service = Service::open(&dir.path().join("otd.db"), config).await?;
        let work = dir.path().join("repo");
        std::fs::create_dir_all(work.join(".openthrottle"))?;
        std::fs::write(
            work.join(".openthrottle/project.json"),
            r#"{ "icon": "logo.png" }"#,
        )?;
        let repository = register(&service, "app").await?;
        service
            .store()
            .register_checkout(NewCheckout {
                repository_id: repository,
                kind: CheckoutKind::Primary,
                path: work.display().to_string(),
                branch: None,
                display_name: None,
                foreign_skill_injection_enabled: false,
                managed: false,
            })
            .await?;
        let project = service
            .project_create(NewProject {
                id: None,
                name: "App".to_owned(),
                description: None,
                abbreviation: None,
                color: None,
            })
            .await?
            .project
            .id;
        service.project_link_repository(project, repository).await?;
        Ok(Self {
            dir,
            service,
            project,
            repository,
        })
    }

    fn logo(&self) -> PathBuf {
        self.dir.path().join("repo/logo.png")
    }

    /// The version `project.list` and `project.get` give, after checking that `project.avatar`
    /// serves `image` with it.
    async fn shows(&self, image: Option<&[u8]>) -> anyhow::Result<Option<u32>> {
        let listed = self.service.project_list(None).await?;
        let version = listed[0].project.avatar_version;
        let got = self.service.project_get(self.project).await?;
        assert_eq!(got.and_then(|s| s.project.avatar_version), version);
        let avatar = self.service.project_avatar(self.project).await?;
        assert_eq!(avatar.as_ref().map(|a| a.version), version);
        assert_eq!(avatar.as_ref().map(|a| a.data.0.as_slice()), image);
        Ok(version)
    }
}

async fn register(service: &Service, name: &str) -> anyhow::Result<RepositoryId> {
    Ok(service
        .store()
        .register_repository(NewRepository {
            name: name.to_owned(),
            ..NewRepository::default()
        })
        .await?
        .id)
}

#[tokio::test]
async fn an_upload_wins_and_the_file_shows_again_without_it() -> anyhow::Result<()> {
    let app = Fixture::new().await?;
    assert_eq!(app.shows(None).await?, None, "no such file yet");
    std::fs::write(app.logo(), PNG)?;
    let icon = app.shows(Some(PNG)).await?;
    assert!(icon.is_some());

    let uploaded = b"\x89PNG\r\n\x1a\nuploaded";
    let set = app
        .service
        .project_set_avatar(
            app.project,
            "image/png".to_owned(),
            Base64Bytes(uploaded.to_vec()),
        )
        .await?;
    assert_eq!(set.project.avatar_version, Some(1));
    assert!(!set.project.avatar_from_file());
    assert_eq!(app.shows(Some(uploaded)).await?, Some(1));

    app.service.project_clear_avatar(app.project).await?;
    assert_eq!(app.shows(Some(PNG)).await?, icon);

    // The file changed.
    std::fs::write(app.logo(), OTHER)?;
    let changed = app.shows(Some(OTHER)).await?;
    assert!(changed.is_some() && changed != icon);
    Ok(())
}

#[tokio::test]
async fn a_project_with_two_repositories_has_no_icon() -> anyhow::Result<()> {
    let app = Fixture::new().await?;
    std::fs::write(app.logo(), PNG)?;
    let icon = app.shows(Some(PNG)).await?;
    let second = register(&app.service, "docs").await?;
    let linked = app
        .service
        .project_link_repository(app.project, second)
        .await?;
    assert_eq!(linked.project.avatar_version, None);
    assert_eq!(app.shows(None).await?, None);
    let unlinked = app
        .service
        .project_unlink_repository(app.project, second)
        .await?;
    assert_eq!(unlinked.project.avatar_version, icon);
    assert!(unlinked.project.avatar_from_file());
    Ok(())
}

#[tokio::test]
async fn an_unusable_icon_is_a_warning_of_the_repository() -> anyhow::Result<()> {
    let app = Fixture::new().await?;
    let config = app.service.project_config_get(app.repository).await?;
    assert_eq!(config.icon, None);
    assert!(config.warnings[0].contains("does not exist"));

    std::fs::write(app.logo(), "<svg/>")?;
    assert_eq!(app.shows(None).await?, None);
    let config = app.service.project_config_get(app.repository).await?;
    assert_eq!(config.warnings.len(), 1);
    assert!(config.warnings[0].contains("is not a PNG, JPEG or WebP image"));

    std::fs::write(app.logo(), PNG)?;
    let config = app.service.project_config_get(app.repository).await?;
    assert_eq!(config.icon.as_deref(), Some("logo.png"));
    assert!(config.warnings.is_empty());
    Ok(())
}
