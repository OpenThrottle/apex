//! `ot project context …` and `ot plan context` (OT plan 3ec070a7): what the real `ot` binary
//! prints, against a real `otd`.

use std::path::Path;
use std::process::{Output, Stdio};

use crate::common::{self, Daemon, Timing};
use anyhow::{Context, ensure};
use ot_client::domain::{
    CheckoutKind, NewCheckout, NewPlan, NewProject, NewRepository, PlanId, ProjectId, RepositoryId,
};
use ot_client::{Client, OtApiClient};
use serde_json::Value;
use tokio::io::AsyncWriteExt as _;

const FAST: Timing = Timing {
    lease_ms: 5_000,
    stub_step_ms: 20,
};

struct Setup {
    dir: tempfile::TempDir,
    otd: Daemon,
    client: Client,
    project: ProjectId,
}

impl Setup {
    async fn new() -> anyhow::Result<Self> {
        common::bins::ot()?;
        let dir = tempfile::tempdir()?;
        let otd = Daemon::start(dir.path(), FAST).await?;
        let client = otd.unix().await?;
        let project = client
            .project_create(NewProject {
                name: "Apex".to_owned(),
                ..NewProject::default()
            })
            .await?
            .project
            .id;
        Ok(Self {
            dir,
            otd,
            client,
            project,
        })
    }

    async fn repository(&self, name: &str) -> anyhow::Result<RepositoryId> {
        let id = self
            .client
            .repository_register(NewRepository {
                name: name.to_owned(),
                ..NewRepository::default()
            })
            .await?
            .id;
        self.client
            .project_link_repository(self.project, id)
            .await?;
        Ok(id)
    }

    async fn plan(&self) -> anyhow::Result<PlanId> {
        let plan = self
            .client
            .plan_create(NewPlan {
                title: "p".to_owned(),
                author: "tester".to_owned(),
                category: "spike".to_owned(),
                project_id: Some(self.project),
                ..NewPlan::default()
            })
            .await?;
        Ok(plan.id)
    }

    async fn ot(&self, args: &[&str], stdin: &str) -> anyhow::Result<Output> {
        ot(&self.otd.socket, self.dir.path(), args, stdin).await
    }

    /// What a command that must succeed prints.
    async fn out(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = self.ot(args, "").await?;
        ensure!(output.status.success(), "{args:?}: {output:?}");
        Ok(String::from_utf8(output.stdout)?)
    }

    /// What a command that must fail says.
    async fn err(&self, args: &[&str]) -> anyhow::Result<String> {
        let output = self.ot(args, "").await?;
        ensure!(!output.status.success(), "{args:?}: {output:?}");
        ensure!(output.stdout.is_empty(), "{args:?}: {output:?}");
        Ok(String::from_utf8(output.stderr)?)
    }

    /// Add an item by its JSON result; its id.
    async fn add(&self, args: &[&str]) -> anyhow::Result<String> {
        let mut argv = vec!["project", "context", "add", "apex", "--json"];
        argv.extend_from_slice(args);
        let item: Value = serde_json::from_str(&self.out(&argv).await?)?;
        Ok(item["id"].as_str().context("no id")?.to_owned())
    }
}

async fn ot(socket: &Path, cwd: &Path, args: &[&str], stdin: &str) -> anyhow::Result<Output> {
    let mut child = tokio::process::Command::new(common::bins::ot()?)
        .args(args)
        .arg("--socket")
        .arg(socket)
        .current_dir(cwd)
        .env_remove("OTD_SOCKET")
        .env_remove("OTD_DB")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()?;
    let mut pipe = child.stdin.take().context("no stdin")?;
    // A command that does not read its stdin may be gone already.
    let _ = pipe.write_all(stdin.as_bytes()).await;
    drop(pipe);
    Ok(child.wait_with_output().await?)
}

#[tokio::test]
async fn items_are_added_listed_shown_and_removed() -> anyhow::Result<()> {
    let s = Setup::new().await?;
    let list = ["project", "context", "list", "apex"];
    assert_eq!(s.out(&list).await?, "No context items.\n");

    std::fs::write(
        s.dir.path().join("goals.md"),
        "# Goals\n\n\u{1b}[2JShip it.\n",
    )?;
    let goals = s
        .add(&[
            "--kind",
            "spec",
            "--title",
            "Goals",
            "--body-file",
            "goals.md",
        ])
        .await?;

    // The project's only repository needs no --repo; with two it does.
    s.repository("app").await?;
    let file = [
        "--kind",
        "design",
        "--title",
        "Look",
        "--repo-file",
        "docs/look.md",
        "--no-feed",
    ];
    let look = s.add(&file).await?;
    let docs = s.repository("docs").await?;
    let mut argv = vec!["project", "context", "add", "apex"];
    argv.extend_from_slice(&file);
    let several = s.err(&argv).await?;
    assert!(several.contains("pass --repo with one of: "), "{several}");
    argv.extend_from_slice(&["--repo", "DOCS"]);
    let named = s.out(&argv).await?;
    let (second, line) = named.split_once("  ").context("no id")?;
    assert_eq!(line, "design  off    Look  (file docs/look.md)\n");
    let stored = s
        .client
        .project_context_get(second.parse()?)
        .await?
        .context("no item")?;
    assert!(matches!(
        stored.source,
        ot_client::domain::ContextSource::RepoFile { repository_id: Some(id), .. } if id == docs
    ));

    // Nothing answers there: it is added, and a refresh says why it has no text.
    let url = "http://127.0.0.1:1/a";
    let added = s
        .ot(
            &[
                "project", "context", "add", "apex", "--kind", "spec", "--title", "Page", "--url",
                url,
            ],
            "",
        )
        .await?;
    assert!(added.status.success(), "{added:?}");
    let page = String::from_utf8(added.stdout)?;
    let (page, line) = page.split_once("  ").context("no id")?;
    // The line and the warning both say why the page could not be read.
    let why = "the request failed: Connection refused";
    let expected = format!("spec    feeds  Page  ({url}, not fetched, fetch failed: {why}");
    assert!(line.starts_with(&expected), "{line}");
    let warning = String::from_utf8(added.stderr)?;
    assert!(
        warning.starts_with(&format!("warning: the page could not be read ({why}"))
            && warning.ends_with(&format!(
                "; `ot project context refresh {page}` tries again\n"
            )),
        "{warning}"
    );

    let checkout = s
        .client
        .checkout_register(NewCheckout {
            repository_id: docs,
            kind: CheckoutKind::Primary,
            path: s.dir.path().display().to_string(),
            branch: None,
            display_name: None,
            foreign_skill_injection_enabled: false,
            managed: false,
        })
        .await?;
    let chat = s
        .client
        .chat_create(None, None, None, None, None, Some(vec![checkout.id]), None)
        .await?
        .id;
    let link = format!("openthrottle://chat/{chat}");
    let talk = s
        .add(&["--kind", "thread", "--title", "Talk", "--chat", &link])
        .await?;

    let by_id = s.project.to_string();
    assert_eq!(
        s.out(&["project", "context", "list", &by_id]).await?,
        format!(
            "{goals}  spec    feeds  Goals  (markdown, 22 bytes)\n\
             {look}  design  off    Look  (file docs/look.md)\n\
             {second}  design  off    Look  (file docs/look.md)\n\
             {page}  {line}\
             {talk}  thread  feeds  Talk  (chat {chat}, no summary)\n"
        )
    );
    // The text, without what would drive the terminal.
    assert_eq!(
        s.out(&["project", "context", "show", &goals]).await?,
        format!("{goals}  spec    feeds  Goals  (markdown, 22 bytes)\n\n# Goals\n\n[2JShip it.\n")
    );
    let shown: Value = serde_json::from_str(
        &s.out(&["project", "context", "show", &goals, "--json"])
            .await?,
    )?;
    assert_eq!(shown["source"]["body"], "# Goals\n\n\u{1b}[2JShip it.\n");

    assert_eq!(
        s.out(&["project", "context", "rm", &look]).await?,
        format!("removed context item {look}\n")
    );
    let listed: Value = serde_json::from_str(
        &s.out(&["project", "context", "list", "apex", "--json"])
            .await?,
    )?;
    assert_eq!(listed.as_array().map(Vec::len), Some(4));
    for command in ["show", "rm", "refresh"] {
        let gone = s.err(&["project", "context", command, &look]).await?;
        assert!(gone.contains("context item"), "{command}: {gone}");
    }
    Ok(())
}

#[tokio::test]
async fn refresh_fetches_again_or_says_why_not() -> anyhow::Result<()> {
    let s = Setup::new().await?;
    let body = [
        "project",
        "context",
        "add",
        "apex",
        "--kind",
        "spec",
        "--title",
        "In",
        "--body-file",
        "-",
    ];
    let piped = s.ot(&body, "from stdin").await?;
    let piped = String::from_utf8(piped.stdout)?;
    let (authored, line) = piped.split_once("  ").context("no id")?;
    assert_eq!(line, "spec    feeds  In  (markdown, 10 bytes)\n");
    let no = s.err(&["project", "context", "refresh", authored]).await?;
    assert!(no.contains("authored"), "{no}");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}/", listener.local_addr()?);
    // Read once when it is added, then once per refresh.
    let served = tokio::spawn(async move {
        for status in [200, 200, 500] {
            let (mut stream, _) = listener.accept().await?;
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(tokio::io::AsyncReadExt::read_u8(&mut stream).await?);
            }
            let answer = format!(
                "HTTP/1.1 {status} X\r\ncontent-type: text/plain\r\ncontent-length: 4\r\n\
                 connection: close\r\n\r\npage"
            );
            stream.write_all(answer.as_bytes()).await?;
        }
        std::io::Result::Ok(())
    });
    let web = s
        .add(&["--kind", "spec", "--title", "Web", "--url", &url])
        .await?;
    let line = format!("{web}  spec    feeds  Web  ({url}, 4 bytes)\n");
    let refresh = ["project", "context", "refresh", &web];
    assert_eq!(s.out(&refresh).await?, line);
    let failed = s.err(&refresh).await?;
    assert!(failed.contains("500"), "{failed}");
    served.await??;
    let failed_line = format!(
        "{web}  spec    feeds  Web  ({url}, 4 bytes, fetch failed: the server answered 500 \
         Internal Server Error)\n"
    );
    assert_eq!(
        s.out(&["project", "context", "show", &web]).await?,
        format!("{failed_line}\npage\n"),
        "the copy made before is kept, and the item says why the last fetch failed"
    );
    Ok(())
}

#[tokio::test]
async fn a_plan_shows_and_overrides_its_context() -> anyhow::Result<()> {
    let s = Setup::new().await?;
    let plan = s.plan().await?.to_string();
    let show = ["plan", "context", &plan];
    assert_eq!(s.out(&show).await?, "No context.\n");

    std::fs::write(s.dir.path().join("a.md"), "a")?;
    let on = s
        .add(&["--kind", "spec", "--title", "On", "--body-file", "a.md"])
        .await?;
    let off = s
        .add(&[
            "--kind",
            "spec",
            "--title",
            "Off",
            "--body-file",
            "a.md",
            "--no-feed",
        ])
        .await?;
    let on_line = format!("{on}  spec    feeds  On  (markdown, 1 bytes)\n");
    let off_line = format!("{off}  spec    off    Off  (markdown, 1 bytes)\n");
    assert_eq!(s.out(&show).await?, on_line);

    assert_eq!(
        s.out(&[
            "plan",
            "context",
            &plan,
            "--exclude",
            &on,
            "--include",
            &off
        ])
        .await?,
        format!("{off_line}\nOverrides:\n  exclude  {on}  On\n  include  {off}  Off\n")
    );
    let json: Value = serde_json::from_str(&s.out(&["plan", "context", &plan, "--json"]).await?)?;
    assert_eq!(json["items"][0]["id"], off.as_str());
    assert_eq!(json["overrides"][0]["mode"], "exclude");
    assert_eq!(
        s.out(&["plan", "context", &plan, "--clear", &on, "--clear", &off])
            .await?,
        on_line
    );

    let twice = s
        .err(&["plan", "context", &plan, "--exclude", &on, "--clear", &on])
        .await?;
    assert!(twice.contains("name each item once"), "{twice}");
    let nowhere = s.err(&["plan", "context", &on]).await?;
    assert!(nowhere.contains("not found"), "{nowhere}");
    Ok(())
}
