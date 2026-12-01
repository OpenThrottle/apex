//! Which account a run is about to bill, behind a seam the chat and loop runners can be given a
//! stub of.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use ot_api::domain::{AgentAccount, UnattributedReason};

use crate::Drivers;

type Resolve = dyn Fn(String) -> Pin<Box<dyn Future<Output = AgentAccount> + Send>> + Send + Sync;

/// Resolves a driver id to the account its next run bills. It never fails: whatever cannot be
/// told is an [`AgentAccount::Unattributed`] with the reason, and a run goes ahead regardless.
#[derive(Clone)]
pub struct AccountResolver {
    resolve: Arc<Resolve>,
}

impl fmt::Debug for AccountResolver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("AccountResolver")
    }
}

impl AccountResolver {
    /// A resolver that asks `resolve` (a stub, in tests).
    pub fn new<F, Fut>(resolve: F) -> Self
    where
        F: Fn(String) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = AgentAccount> + Send + 'static,
    {
        Self {
            resolve: Arc::new(move |driver| Box::pin(resolve(driver))),
        }
    }

    /// The real thing: [`Drivers::account`], cached for about a minute.
    #[must_use]
    pub fn drivers(drivers: Drivers) -> Self {
        Self::new(move |driver| {
            let drivers = drivers.clone();
            async move { drivers.account(&driver).await }
        })
    }

    /// Always `account`, whatever the driver.
    #[must_use]
    pub fn fixed(account: AgentAccount) -> Self {
        Self::new(move |_| {
            let account = account.clone();
            async move { account }
        })
    }

    /// The account the driver named `driver` would bill now. An unattributed answer is logged
    /// with its reason.
    pub async fn resolve(&self, driver: &str) -> AgentAccount {
        let account = (self.resolve)(driver.to_owned()).await;
        if let AgentAccount::Unattributed { reason } = &account {
            let reason = match reason {
                UnattributedReason::NotLoggedIn => "not_logged_in",
                UnattributedReason::ProbeFailed => "probe_failed",
                UnattributedReason::Unsupported => "unsupported",
            };
            tracing::info!(driver, reason, "no agent account to attribute the run to");
        }
        account
    }
}
