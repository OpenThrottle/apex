//! `ot skill-usage outcome`: it only checks its arguments, prints nothing when they are good, and
//! exits 0 whatever they are, without reaching for `otd`.
//!
//! The line it runs is `outcome_command`, the same one `ot-usage`'s
//! `the_shared_outcome_command_is_read` feeds the transcript parser, so the two cannot drift apart.

use std::process::{Command, Output};

use ot_client::domain::{SkillOutcome, outcome_command};

/// Run `ot` with `args`, with the daemon's socket pointing nowhere.
fn ot(args: &[&str]) -> Result<Output, Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    Ok(Command::new(env!("CARGO_BIN_EXE_ot"))
        .args(args)
        .env("OTD_SOCKET", dir.path().join("nobody.sock"))
        .output()?)
}

#[test]
fn the_outcome_command_runs_and_exits_zero() -> Result<(), Box<dyn std::error::Error>> {
    for outcome in SkillOutcome::ALL {
        let line = outcome_command("github-commit", outcome);
        let mut words = line.split_whitespace();
        assert_eq!(words.next(), Some("ot"), "{line}");
        let out = ot(&words.collect::<Vec<_>>())?;
        assert!(out.status.success(), "{line}: {out:?}");
        assert!(out.stdout.is_empty(), "{line}: {out:?}");
        assert!(out.stderr.is_empty(), "{line}: {out:?}");
    }
    Ok(())
}

#[test]
fn bad_arguments_warn_and_still_exit_zero() -> Result<(), Box<dyn std::error::Error>> {
    let cases: [&[&str]; 5] = [
        &[
            "skill-usage",
            "outcome",
            "--skill",
            "a",
            "--outcome",
            "done",
        ],
        &["skill-usage", "outcome", "--outcome", "success"],
        &["skill-usage", "outcome", "--skill", "a"],
        &[
            "skill-usage",
            "outcome",
            "--skill",
            "a",
            "--outcome",
            "success",
            "--extra",
        ],
        &["skill-usage", "outcome", "--skill"],
    ];
    for args in cases {
        let out = ot(args)?;
        assert!(out.status.success(), "{args:?}: {out:?}");
        assert!(out.stdout.is_empty(), "{args:?}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("not recorded"),
            "{args:?}: {out:?}"
        );
    }
    Ok(())
}
