use std::path::PathBuf;
use std::sync::Mutex;

use super::super::CommandOutput;
use super::*;
use crate::claude::ClaudeDriver;
use crate::codex::CodexDriver;

const CLAUDE_REPLY: &str = include_str!("../../../../../fixtures/limits/claude-no-five-hour.json");
const CODEX_REPLY: &str = include_str!("../../../../../fixtures/limits/codex-30-day.json");

/// 2027-01-04T04:00:00Z.
const MONDAY: UnixMillis = UnixMillis(1_799_035_200_000);

/// A machine with one signed-in CLI that answers limits with `reply`.
struct Stub {
    env: Vec<(OsString, OsString)>,
    login: &'static str,
    reply: Option<String>,
    /// The arguments and input of each conversation.
    asked: Mutex<Vec<(Vec<String>, String)>>,
}

impl Stub {
    fn new(login: &'static str, reply: Option<&str>) -> Self {
        Self {
            env: vec![("HOME".into(), "/h".into())],
            login,
            reply: reply.map(str::to_owned),
            asked: Mutex::default(),
        }
    }

    /// The conversations about limits.
    fn limits_asked(&self) -> Vec<(Vec<String>, String)> {
        let asked = self.asked.lock().expect("lock");
        asked
            .iter()
            .filter(|(_, input)| input.contains(request_id!()))
            .cloned()
            .collect()
    }
}

impl Host for Stub {
    fn env(&self) -> Vec<(OsString, OsString)> {
        self.env.clone()
    }

    fn read_to_string(&self, _: &Path) -> Option<String> {
        Some(self.login.to_owned())
    }

    async fn run(
        &self,
        _: &Path,
        _: &[&str],
        _: &[(OsString, OsString)],
        _: Duration,
    ) -> Option<CommandOutput> {
        Some(CommandOutput {
            stdout: self.login.to_owned(),
            stderr: String::new(),
        })
    }

    async fn converse(
        &self,
        _: &Path,
        args: &[&str],
        _: &[(OsString, OsString)],
        input: &str,
        until: &str,
        _: Duration,
    ) -> Option<String> {
        self.asked.lock().expect("lock").push((
            args.iter().map(|arg| (*arg).to_owned()).collect(),
            input.to_owned(),
        ));
        self.reply.clone().filter(|reply| reply.contains(until))
    }
}

const CLAUDE_LOGIN: &str =
    r#"{"loggedIn":true,"email":"dev@example.com","orgId":"org-1","subscriptionType":"pro"}"#;
const CODEX_LOGIN: &str = r#"{"auth_mode":"chatgpt","tokens":{"account_id":"acct-1"}}"#;

async fn ask(host: &Stub, driver: &dyn AgentDriver) -> LimitsAnswer {
    read(host, driver, Some(&PathBuf::from("/bin/cli"))).await
}

fn window(
    id: &str,
    label: &str,
    kind: LimitWindowKind,
    duration_minutes: Option<u32>,
    used_percent: f64,
    resets_at: Option<UnixMillis>,
) -> LimitWindow {
    LimitWindow {
        id: id.to_owned(),
        label: label.to_owned(),
        kind,
        duration_minutes,
        used_percent,
        resets_at,
    }
}

#[tokio::test]
async fn claudes_recorded_answer_gives_its_windows_and_nothing_else() {
    let host = Stub::new(CLAUDE_LOGIN, Some(CLAUDE_REPLY));
    let LimitsAnswer::Read { account, reading } = ask(&host, &ClaudeDriver::default()).await else {
        panic!("a reading");
    };
    assert_eq!(account.external_account_id, "org-1:dev@example.com");
    assert_eq!(
        reading,
        LimitsReading {
            plan: Some("max".to_owned()),
            windows: vec![
                window(
                    "seven_day",
                    "Weekly",
                    LimitWindowKind::Weekly,
                    Some(10_080),
                    25.0,
                    Some(MONDAY)
                ),
                window(
                    "model:fable",
                    "Weekly (Fable)",
                    LimitWindowKind::Weekly,
                    None,
                    0.0,
                    Some(MONDAY)
                ),
            ],
            reset_credits: None,
        }
    );
    let asked = host.limits_asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0].0.join(" "),
        "-p --input-format stream-json --output-format stream-json --verbose --setting-sources  \
         --strict-mcp-config --no-session-persistence"
    );
    for line in asked[0].1.lines() {
        assert!(
            serde_json::from_str::<serde_json::Value>(line).is_ok(),
            "{line}"
        );
    }
}

#[tokio::test]
async fn codexs_recorded_answer_is_one_30_day_window() {
    let host = Stub::new(CODEX_LOGIN, Some(CODEX_REPLY));
    let LimitsAnswer::Read { account, reading } = ask(&host, &CodexDriver::default()).await else {
        panic!("a reading");
    };
    assert_eq!(account.external_account_id, "acct-1");
    assert_eq!(
        reading,
        LimitsReading {
            plan: Some("free".to_owned()),
            windows: vec![window(
                "codex:43200",
                "Monthly",
                LimitWindowKind::Monthly,
                Some(43_200),
                6.0,
                Some(UnixMillis(1_799_492_168_000)),
            )],
            reset_credits: Some(ResetCredits {
                available: 0,
                next_expires_at: None,
            }),
        }
    );
    let asked = host.limits_asked();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].0, ["app-server"]);
    let methods: Vec<String> = asked[0]
        .1
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|message| message["method"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "account/rateLimits/read"]
    );
}

#[test]
fn claudes_session_and_extra_usage_windows_are_read_and_held_to_100() {
    let reply = r#"{"type":"control_response","response":{"subtype":"success","request_id":"ot-limits",
        "response":{"subscription_type":"pro","new_field":{"a":[1]},"rate_limits":{
        "five_hour":{"utilization":130.5,"resets_at":"2027-01-04T04:00:00Z"},
        "seven_day":{"utilization":null,"resets_at":null},
        "model_scoped":[{"utilization":5}],
        "extra_usage":{"is_enabled":true,"utilization":12.5}}}}}"#;
    assert_eq!(
        claude_reading(reply).map(|reading| reading.windows),
        Ok(vec![
            window(
                "five_hour",
                "5-hour",
                LimitWindowKind::Session,
                Some(300),
                100.0,
                Some(MONDAY)
            ),
            window(
                "extra_usage",
                "Extra usage",
                LimitWindowKind::Monthly,
                None,
                12.5,
                None
            ),
        ])
    );
}

#[test]
fn codexs_windows_are_named_by_length_over_every_limit() {
    let reply = r#"{"id":"ot-limits","result":{"futureField":{"x":1},
        "rateLimits":{"primary":{"usedPercent":99}},
        "rateLimitsByLimitId":{
          "another":{"limitName":"Spark","primary":{"usedPercent":-4,"windowDurationMins":1440}},
          "codex":{"planType":"pro","futureField":true,
            "primary":{"usedPercent":40,"windowDurationMins":10079,"resetsAt":10},
            "secondary":{"usedPercent":20,"windowDurationMins":300}}},
        "rateLimitResetCredits":{"availableCount":2,"credits":[
          {"id":"a","status":"redeemed","expiresAt":5},
          {"id":"b","status":"available","expiresAt":30},
          {"id":"c","status":"available","expiresAt":20},
          {"id":"d","status":"available","expiresAt":null}]}}}"#;
    let reading = codex_reading(reply).expect("a reading");
    assert_eq!(reading.plan.as_deref(), Some("pro"));
    let named: Vec<_> = reading
        .windows
        .iter()
        .map(|w| (w.id.as_str(), w.label.as_str(), w.kind, w.used_percent))
        .collect();
    assert_eq!(
        named,
        [
            ("codex:300", "5-hour", LimitWindowKind::Session, 20.0),
            ("codex:10079", "Weekly", LimitWindowKind::Weekly, 40.0),
            ("another:1440", "Daily (Spark)", LimitWindowKind::Other, 0.0),
        ]
    );
    assert_eq!(
        reading.reset_credits,
        Some(ResetCredits {
            available: 2,
            next_expires_at: Some(UnixMillis(20_000)),
        })
    );
}

#[test]
fn codexs_single_limit_is_the_fallback() {
    for by_id in [
        "",
        r#""rateLimitsByLimitId":null,"#,
        r#""rateLimitsByLimitId":{},"#,
    ] {
        let reply = format!(
            r#"{{"id":"ot-limits","result":{{{by_id}"rateLimits":{{"primary":{{"usedPercent":7}}}}}}}}"#
        );
        let reading = codex_reading(&reply).expect("a reading");
        assert_eq!(
            reading.windows,
            [window(
                "codex",
                "Limit",
                LimitWindowKind::Other,
                None,
                7.0,
                None
            )]
        );
        assert_eq!(reading.reset_credits, None);
    }
}

#[test]
fn a_window_is_named_by_its_length() {
    for (minutes, kind, label) in [
        (30, LimitWindowKind::Session, "30-minute"),
        (299, LimitWindowKind::Session, "5-hour"),
        (1440, LimitWindowKind::Other, "Daily"),
        (4320, LimitWindowKind::Other, "3-day"),
        (10_080, LimitWindowKind::Weekly, "Weekly"),
        (43_199, LimitWindowKind::Monthly, "Monthly"),
        (44_640, LimitWindowKind::Monthly, "Monthly"),
        (129_600, LimitWindowKind::Other, "90-day"),
    ] {
        assert_eq!(by_length(Some(minutes)), (kind, label.to_owned()));
    }
}

#[tokio::test]
async fn an_error_a_strange_answer_and_silence_are_failures_in_our_words() {
    let claude_error = r#"{"type":"control_response","response":{"subtype":"error","request_id":"ot-limits","error":"session secret-id"}}"#;
    let no_limits = r#"{"type":"control_response","response":{"subtype":"success","request_id":"ot-limits","response":{"rate_limits":null}}}"#;
    let codex_error = r#"{"error":{"code":-32600,"message":"secret-id"},"id":"ot-limits"}"#;
    let claude: &dyn AgentDriver = &ClaudeDriver::default();
    let codex: &dyn AgentDriver = &CodexDriver::default();
    for (driver, login, reply, says) in [
        (claude, CLAUDE_LOGIN, Some(claude_error), "could not report"),
        (claude, CLAUDE_LOGIN, Some(no_limits), "could not report"),
        (claude, CLAUDE_LOGIN, Some("ot-limits secret-id"), "a form"),
        (claude, CLAUDE_LOGIN, None, "did not answer"),
        (codex, CODEX_LOGIN, Some(codex_error), "could not report"),
        (codex, CODEX_LOGIN, None, "did not answer"),
    ] {
        let answer = ask(&Stub::new(login, reply), driver).await;
        let LimitsAnswer::Failed { account, message } = answer else {
            panic!("{answer:?}");
        };
        assert!(account.is_some());
        assert!(message.contains(says), "{message}");
        assert!(!message.contains("secret-id"), "{message}");
    }
}

#[tokio::test]
async fn a_login_without_a_subscription_is_not_asked() {
    let key = |name: &str| (OsString::from(name), OsString::from("sk"));
    let mut claude_key = Stub::new(CLAUDE_LOGIN, Some(CLAUDE_REPLY));
    claude_key.env.push(key("ANTHROPIC_API_KEY"));
    let mut codex_key = Stub::new(CODEX_LOGIN, Some(CODEX_REPLY));
    codex_key.env.push(key("OPENAI_API_KEY"));
    let claude: &dyn AgentDriver = &ClaudeDriver::default();
    let codex: &dyn AgentDriver = &CodexDriver::default();
    for (host, driver, gap) in [
        (claude_key, claude, LimitsGap::ApiKey),
        (codex_key, codex, LimitsGap::ApiKey),
        (
            Stub::new(r#"{"loggedIn":false}"#, Some(CLAUDE_REPLY)),
            claude,
            LimitsGap::NotSignedIn,
        ),
        (
            Stub::new("{}", Some(CODEX_REPLY)),
            codex,
            LimitsGap::NotSignedIn,
        ),
        (
            Stub::new("", None),
            &crate::pi::PiDriver::default(),
            LimitsGap::NotReported,
        ),
    ] {
        assert_eq!(ask(&host, driver).await, LimitsAnswer::NotAsked(gap));
        assert!(host.limits_asked().is_empty());
    }
    let host = Stub::new(CLAUDE_LOGIN, Some(CLAUDE_REPLY));
    assert_eq!(
        read(&host, claude, None).await,
        LimitsAnswer::NotAsked(LimitsGap::NotInstalled)
    );
}

#[test]
fn the_fixtures_hold_no_personal_data() {
    for text in [CLAUDE_REPLY, CODEX_REPLY] {
        let leaks = crate::record::sanitize::find_leaks(text, std::iter::empty());
        assert!(leaks.is_empty(), "{leaks:?}");
    }
}
