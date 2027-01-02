//! `ot worktree-deregister`: drop a removed worktree's checkout record from otd, or ask whether a
//! run still holds it (OT plan f2995bf7).
//!
//! The `ot-worktree` skill's `destroy.sh` calls it twice: with `--check` before it removes
//! anything (the active-run guard), and without it once the folder is gone. It prints one outcome
//! word on stdout, the same vocabulary v1's `deregisterWorktreeCheckout` answers with, so the
//! script treats both servers alike:
//!
//! - `PRUNED`: the record was removed.
//! - `NOT_FOUND`: otd has no checkout at that path.
//! - `SKIPPED_ACTIVE_RUN`: a run that has not settled works there; nothing was removed.
//! - `SKIPPED_PRIMARY`: the path is a primary checkout, which is never deregistered.
//! - `SKIPPED_LIVE`: `--check` only; the record exists and could be removed.
//!
//! It exits non-zero only when the daemon could not be asked, so the script can fall back.

use std::path::PathBuf;

use anyhow::Context;
use clap::Args as ClapArgs;
use ot_client::domain::{Checkout, CheckoutKind, normalize_path};
use ot_client::{ClientError, OtApiClient, codes};

use crate::daemon::{Where, call_timeout, connect};

#[derive(Debug, ClapArgs)]
pub(crate) struct Args {
    #[command(flatten)]
    at: Where,
    /// The worktree's absolute path (it may no longer exist).
    #[arg(long, value_name = "DIR")]
    path: PathBuf,
    /// Only ask: print `SKIPPED_ACTIVE_RUN` when an unsettled run works there, and remove nothing.
    #[arg(long)]
    check: bool,
}

/// What otd said about a path; printed as the word v1 uses for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Pruned,
    NotFound,
    SkippedActiveRun,
    SkippedPrimary,
    SkippedLive,
}

impl Outcome {
    fn word(self) -> &'static str {
        match self {
            Self::Pruned => "PRUNED",
            Self::NotFound => "NOT_FOUND",
            Self::SkippedActiveRun => "SKIPPED_ACTIVE_RUN",
            Self::SkippedPrimary => "SKIPPED_PRIMARY",
            Self::SkippedLive => "SKIPPED_LIVE",
        }
    }
}

/// The `--check` answer for the checkout at the path, if there is one. Never removes anything.
fn checked(checkout: Option<&Checkout>) -> Outcome {
    match checkout {
        None => Outcome::NotFound,
        Some(c) if c.kind == CheckoutKind::Primary => Outcome::SkippedPrimary,
        Some(c) if c.busy => Outcome::SkippedActiveRun,
        Some(_) => Outcome::SkippedLive,
    }
}

/// The outcome of a refused `checkout.deregister`, from the error's code and message; `None` for
/// an error that is not a refusal (the caller reports it).
fn refused(code: i32, message: &str) -> Option<Outcome> {
    if code == codes::NOT_FOUND {
        Some(Outcome::NotFound)
    } else if code != codes::INVALID {
        None
    } else if message.contains("SKIPPED_ACTIVE_RUN") {
        Some(Outcome::SkippedActiveRun)
    } else if message.contains("primary checkout") {
        Some(Outcome::SkippedPrimary)
    } else {
        None
    }
}

pub(crate) fn run(args: &Args) -> anyhow::Result<()> {
    let socket = args.at.socket()?;
    let path = std::path::absolute(&args.path).unwrap_or_else(|_| args.path.clone());
    let path = normalize_path(&path.to_string_lossy())
        .map_err(|err| anyhow::anyhow!("{err}"))
        .context("reading --path")?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let outcome = runtime.block_on(async {
        tokio::time::timeout(call_timeout(), async {
            let client = connect(&socket).await?;
            if args.check {
                let checkouts = client.checkout_list(None).await?;
                return anyhow::Ok(checked(checkouts.iter().find(|c| c.path == path)));
            }
            match client.checkout_deregister(path.clone()).await {
                Ok(_) => Ok(Outcome::Pruned),
                Err(ClientError::Call(call)) => match refused(call.code(), call.message()) {
                    Some(outcome) => Ok(outcome),
                    None => Err(anyhow::anyhow!("{}", call.message())),
                },
                Err(other) => Err(other.into()),
            }
        })
        .await
        .context("timed out asking the daemon")?
    })?;
    println!("{}", outcome.word());
    Ok(())
}

#[cfg(test)]
mod tests {
    use ot_client::domain::{CheckoutId, RepositoryId, UnixMillis};

    use super::*;

    fn checkout(kind: CheckoutKind, busy: bool) -> Checkout {
        Checkout {
            id: CheckoutId::new_v7(),
            repository_id: RepositoryId::new_v7(),
            kind,
            path: ot_platform::abs!("/work/app/.wt/feat").to_owned(),
            branch: None,
            display_name: "feat".to_owned(),
            foreign_skill_injection_enabled: false,
            managed: false,
            busy,
            missing_since: None,
            created_at: UnixMillis(0),
            updated_at: UnixMillis(0),
        }
    }

    #[test]
    fn a_check_never_reads_as_removable_while_a_run_holds_the_worktree() {
        assert_eq!(checked(None), Outcome::NotFound);
        let busy = checkout(CheckoutKind::Worktree, true);
        assert_eq!(checked(Some(&busy)), Outcome::SkippedActiveRun);
        let idle = checkout(CheckoutKind::Worktree, false);
        assert_eq!(checked(Some(&idle)), Outcome::SkippedLive);
        let primary = checkout(CheckoutKind::Primary, true);
        assert_eq!(checked(Some(&primary)), Outcome::SkippedPrimary);
    }

    #[test]
    fn refusals_map_to_v1_outcomes_and_other_errors_do_not() {
        let active =
            "invalid input: SKIPPED_ACTIVE_RUN: a run that has not settled is working in /x";
        assert_eq!(
            refused(codes::INVALID, active),
            Some(Outcome::SkippedActiveRun)
        );
        let primary = "invalid input: /x is a primary checkout and cannot be deregistered";
        assert_eq!(
            refused(codes::INVALID, primary),
            Some(Outcome::SkippedPrimary)
        );
        assert_eq!(
            refused(codes::NOT_FOUND, "checkout not found"),
            Some(Outcome::NotFound)
        );
        assert_eq!(refused(codes::INVALID, "path is not absolute"), None);
        assert_eq!(refused(-32603, "SKIPPED_ACTIVE_RUN"), None);
    }
}
