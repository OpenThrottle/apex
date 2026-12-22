//! Where a link goes (plan 01a27bad, "Links open in OpenThrottle").
//!
//! One pure router for every link the app is handed: a link clicked in a reply or a sent prompt
//! today, and a link macOS opens once OpenThrottle is the default browser. [`classify`] says what
//! a link is, [`route`] where it goes:
//!
//! - an OT thread link (`openthrottle://chat/<uuid>`, what Copy Link puts on the clipboard) opens
//!   that thread; one to a linked machine's thread (`…?machine=<name>`) opens a screen that says
//!   where the thread is, since this app reads only its own daemon's threads;
//! - a pull request (GitHub, GitLab, Bitbucket or Azure DevOps shaped) of a repository OT knows
//!   opens the PR view, once [`LinkFeatures::pull_request_page`] says it exists, and a browser
//!   tab until then; a pull request of a repository OT does not know is a page;
//! - a prompt link (`openthrottle://prompt?text=<percent-encoded prompt>`) opens as a draft, once
//!   [`LinkFeatures::prompt_links`] says they exist, and a browser tab until then (where an
//!   `openthrottle:` address opens nothing, so the link is dropped);
//! - an `http` or `https` page opens in a browser tab, drawn by the engine
//!   [`EngineHost::engine_for`] picks (a page on this machine natively, any other streamed). With
//!   Settings › Browser's **Open links in** on the system browser ([`OpenLinksIn`]), a page (a
//!   pull request that would open as a tab too) opens in the default browser instead, or, while
//!   that is OpenThrottle, in the one before it; with that one unknown it stays a tab;
//! - any other scheme (`mailto:`, `tel:`, `zoommtg:`) goes to the browser that was the default
//!   before OpenThrottle, which knows what to do with it;
//! - anything else (a relative path, an `openthrottle:` link the app does not know) opens nothing.

use ot_client::domain::{ChatId, Repository, RepositoryId};

use crate::browser_engine::{BrowserEngine, EngineHost, is_local_host, url_host};
use crate::chat_ref::parse_linked_chat_link;
use crate::default_browser::{DefaultBrowserStatus, other_browser};
use crate::link_prefs::OpenLinksIn;

/// What a prompt link starts with: `openthrottle://prompt?text=<percent-encoded prompt>`.
pub const PROMPT_LINK_PREFIX: &str = "openthrottle://prompt";

/// The in-app destinations that exist. A kind whose destination does not exist yet opens as a
/// browser tab instead; its plan turns it on here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinkFeatures {
    /// The pull requests page exists: a PR of a known repository opens there.
    pub pull_request_page: bool,
    /// Prompt links exist: a prompt link opens as a draft.
    pub prompt_links: bool,
}

impl LinkFeatures {
    /// What this build has. Neither the PR page nor prompt links have shipped (plan 01a27bad,
    /// "Planned now, gated"; checked 2026-12-16): a PR link opens as a browser tab and a prompt
    /// link opens nothing. Turning either on, and its destination in `open_link` and
    /// `route_opened_link`, is follow-up plan 01a27eaf.
    pub const SHIPPED: Self = Self {
        pull_request_page: false,
        prompt_links: false,
    };
}

/// What [`route`] needs to know besides the link.
#[derive(Clone, Copy, Debug)]
pub struct LinkContext<'a> {
    /// The repositories OT knows, whose remotes name the pull requests that open in-app.
    pub repositories: &'a [Repository],
    pub features: LinkFeatures,
    /// Where the client runs, for the engine that draws a page.
    pub engine_host: &'a EngineHost,
    /// Where a web page opens: Settings › Browser's **Open links in**.
    pub open_links_in: OpenLinksIn,
    /// What the system says about its default browser; `None` where it cannot be asked, and
    /// OpenThrottle then cannot be the default. Read only with [`OpenLinksIn::SystemBrowser`].
    pub default_browser: Option<&'a DefaultBrowserStatus>,
}

/// The forge whose URL shape a pull request link has.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Forge {
    /// `/<owner>/<repo>/pull/<n>`: GitHub, and forges that copy its shape (Gitea, Forgejo).
    GitHub,
    /// `/<group>/…/<repo>/-/merge_requests/<n>`.
    GitLab,
    /// `/<workspace>/<repo>/pull-requests/<n>`.
    Bitbucket,
    /// `/<org>/<project>/_git/<repo>/pullrequest/<n>`.
    AzureDevOps,
}

/// What a link is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// An OT thread link.
    Thread { chat_id: ChatId },
    /// An OT thread link to a thread on the linked machine `machine`.
    ThreadElsewhere { chat_id: ChatId, machine: String },
    /// A pull request; `repository_id` is the repository OT knows it by, if any.
    PullRequest {
        forge: Forge,
        repository_id: Option<RepositoryId>,
        number: u64,
    },
    /// A prompt link and the prompt it carries.
    Prompt { text: String },
    /// An http or https page on this machine (`localhost`, a loopback address, its own name).
    LocalPage,
    /// Any other http or https page.
    PublicPage,
    /// A link in a scheme other than http, https and `openthrottle`.
    OtherScheme,
    /// Not a link the app can open: no scheme, or an `openthrottle:` link it does not know.
    Unknown,
}

/// Where a link opens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LinkDestination {
    /// The thread.
    Thread { chat_id: ChatId },
    /// A screen saying the thread is on the linked machine `machine`.
    ThreadElsewhere { chat_id: ChatId, machine: String },
    /// The PR view of a pull request of a repository OT knows.
    PullRequest {
        repository_id: RepositoryId,
        number: u64,
        url: String,
    },
    /// A new draft holding the prompt.
    Draft { text: String },
    /// An in-app browser tab, drawn by `engine`.
    BrowserTab { url: String, engine: BrowserEngine },
    /// The system's default browser, which is not OpenThrottle.
    SystemBrowser { url: String },
    /// The browser that was the default before OpenThrottle.
    PreviousBrowser { url: String },
    /// Nowhere: the link is dropped.
    Nothing,
}

/// What `url` is. Pull requests are told apart by `repositories`' remotes; a PR-shaped link on a
/// host OT knows no repository on counts only on a public forge's own host.
#[must_use]
pub fn classify(url: &str, repositories: &[Repository], own_name: Option<&str>) -> LinkKind {
    let url = url.trim();
    if url.is_empty() || url.chars().any(char::is_control) {
        return LinkKind::Unknown;
    }
    if let Some((chat_id, machine)) = parse_linked_chat_link(url) {
        return match machine {
            None => LinkKind::Thread { chat_id },
            Some(machine) => LinkKind::ThreadElsewhere { chat_id, machine },
        };
    }
    if starts_with_ignore_case(url, PROMPT_LINK_PREFIX) {
        return prompt_text(url).map_or(LinkKind::Unknown, |text| LinkKind::Prompt { text });
    }
    if starts_with_ignore_case(url, "openthrottle:") {
        return LinkKind::Unknown;
    }
    let Some(host) = url_host(url) else {
        return if has_scheme(url) && !is_web_scheme(url) {
            LinkKind::OtherScheme
        } else {
            LinkKind::Unknown
        };
    };
    if let Some(kind) = pull_request(url, host, repositories) {
        return kind;
    }
    if is_local_host(host, own_name) {
        LinkKind::LocalPage
    } else {
        LinkKind::PublicPage
    }
}

/// Where `url` opens.
#[must_use]
pub fn route(url: &str, context: &LinkContext<'_>) -> LinkDestination {
    let url = url.trim();
    let tab = || LinkDestination::BrowserTab {
        url: url.to_owned(),
        engine: context.engine_host.engine_for(url),
    };
    let page = || match (context.open_links_in, context.default_browser) {
        (OpenLinksIn::OpenThrottle, _) => tab(),
        // The system would hand the link straight back: the browser before, when known.
        (OpenLinksIn::SystemBrowser, Some(status)) if status.is_default => {
            if other_browser(status).is_some() {
                LinkDestination::PreviousBrowser {
                    url: url.to_owned(),
                }
            } else {
                tab()
            }
        }
        (OpenLinksIn::SystemBrowser, _) => LinkDestination::SystemBrowser {
            url: url.to_owned(),
        },
    };
    let own_name = context.engine_host.host_name.as_deref();
    match classify(url, context.repositories, own_name) {
        LinkKind::Thread { chat_id } => LinkDestination::Thread { chat_id },
        LinkKind::ThreadElsewhere { chat_id, machine } => {
            LinkDestination::ThreadElsewhere { chat_id, machine }
        }
        LinkKind::PullRequest {
            repository_id: Some(repository_id),
            number,
            ..
        } if context.features.pull_request_page => LinkDestination::PullRequest {
            repository_id,
            number,
            url: url.to_owned(),
        },
        LinkKind::PullRequest { .. } | LinkKind::LocalPage | LinkKind::PublicPage => page(),
        LinkKind::Prompt { text } if context.features.prompt_links => {
            LinkDestination::Draft { text }
        }
        // A browser tab cannot open an `openthrottle:` address: until prompt links exist, one
        // opens nothing.
        LinkKind::Prompt { .. } | LinkKind::Unknown => LinkDestination::Nothing,
        LinkKind::OtherScheme => LinkDestination::PreviousBrowser {
            url: url.to_owned(),
        },
    }
}

fn starts_with_ignore_case(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(prefix))
}

/// `url` starts with a scheme (`mailto:`, `tel:`): a letter, then letters, digits, `+`, `-` or
/// `.`, then a colon.
fn has_scheme(url: &str) -> bool {
    let Some((scheme, _)) = url.split_once(':') else {
        return false;
    };
    let mut chars = scheme.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

fn is_web_scheme(url: &str) -> bool {
    starts_with_ignore_case(url, "http:") || starts_with_ignore_case(url, "https:")
}

/// The pull request `url` names, if it has a forge's PR shape and either a known repository's
/// remote or a public forge's host.
fn pull_request(url: &str, host: &str, repositories: &[Repository]) -> Option<LinkKind> {
    let path = url
        .split_once("://")
        .map_or("", |(_, rest)| rest)
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    let segments: Vec<&str> = path.split('/').skip(1).filter(|s| !s.is_empty()).collect();
    let (forge, repo_len, number) = pr_shape(&segments)?;
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let remote = format!("https://{host}/{}", segments[..repo_len].join("/"));
    let repository_id = repositories
        .iter()
        .find(|repository| {
            repository
                .remote_url
                .as_deref()
                .is_some_and(|known| known.eq_ignore_ascii_case(&remote))
        })
        .map(|repository| repository.id);
    let public_forge = match forge {
        Forge::GitHub => host == "github.com",
        Forge::GitLab => host == "gitlab.com",
        Forge::Bitbucket => host == "bitbucket.org",
        Forge::AzureDevOps => host == "dev.azure.com",
    };
    (repository_id.is_some() || public_forge).then_some(LinkKind::PullRequest {
        forge,
        repository_id,
        number,
    })
}

/// The forge, how many leading segments name the repository, and the number, when `segments`
/// (a URL path's) is a pull request's, or a page of one (`/pull/7/files`).
fn pr_shape(segments: &[&str]) -> Option<(Forge, usize, u64)> {
    let number = |at: usize| -> Option<u64> {
        let text = segments.get(at)?;
        if text.is_empty() || !text.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        text.parse().ok().filter(|n| *n > 0)
    };
    // GitLab: everything before `/-/merge_requests/<n>` is the project, at least group/project.
    if let Some(dash) = segments.iter().position(|s| *s == "-")
        && dash >= 2
        && segments.get(dash + 1) == Some(&"merge_requests")
    {
        return Some((Forge::GitLab, dash, number(dash + 2)?));
    }
    // Azure DevOps: `<org>/<project>/_git/<repo>/pullrequest/<n>`.
    if segments.len() >= 6
        && segments[2] == "_git"
        && segments[4].eq_ignore_ascii_case("pullrequest")
    {
        return Some((Forge::AzureDevOps, 4, number(5)?));
    }
    match segments.get(2).copied() {
        Some("pull") => Some((Forge::GitHub, 2, number(3)?)),
        Some("pull-requests") => Some((Forge::Bitbucket, 2, number(3)?)),
        _ => None,
    }
}

/// The prompt of a prompt link: its `text` query parameter, percent-decoded (`+` is a space).
/// `None` when it has none, or only white space.
fn prompt_text(url: &str) -> Option<String> {
    let rest = &url[PROMPT_LINK_PREFIX.len()..];
    let query = rest.strip_prefix('/').unwrap_or(rest).strip_prefix('?')?;
    let query = query.split('#').next().unwrap_or_default();
    let value = query
        .split('&')
        .find_map(|pair| pair.strip_prefix("text="))?;
    let text = percent_decode(value)?;
    (!text.trim().is_empty()).then_some(text)
}

/// `text` with `%XX` escapes decoded and `+` as a space; `None` when an escape is malformed or
/// the bytes are not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                let hex = text.get(i + 1..i + 3)?;
                if !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                out.push(u8::from_str_radix(hex, 16).ok()?);
                i += 3;
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

#[cfg(test)]
mod tests;
