//! A person's picture that a tracker gives as a link. The page's policy blocks every image from the
//! network ([`crate::sandbox::PAGE_POLICY`]), so the app fetches it and draws it as a `data:` URL.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use dioxus::prelude::*;

/// How many pictures stay in memory.
const KEPT: usize = 200;
/// A picture that could not be had is not asked for again sooner.
const RETRY_AFTER: Duration = Duration::from_secs(60);

#[derive(Clone)]
enum Entry {
    Loaded(String),
    Failed(Instant),
}

/// The pictures by link, for every window, and the links in the order they came.
#[derive(Default)]
struct Pictures {
    entries: HashMap<String, Entry>,
    order: VecDeque<String>,
}

impl Pictures {
    fn put(&mut self, url: &str, entry: Entry) {
        if self.entries.insert(url.to_owned(), entry).is_none() {
            self.order.push_back(url.to_owned());
        }
        while self.order.len() > KEPT {
            if let Some(old) = self.order.pop_front() {
                self.entries.remove(&old);
            }
        }
    }
}

static PICTURES: Mutex<Option<Pictures>> = Mutex::new(None);
/// A lock for each link being fetched, so a person on many rows is one request.
static FETCHING: Mutex<Option<HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>> =
    Mutex::new(None);

fn known(url: &str) -> Option<Entry> {
    let pictures = PICTURES.lock().unwrap_or_else(PoisonError::into_inner);
    let entry = pictures.as_ref()?.entries.get(url)?;
    match entry {
        Entry::Failed(at) if at.elapsed() > RETRY_AFTER => None,
        entry => Some(entry.clone()),
    }
}

fn loaded(url: &str) -> Option<String> {
    match known(url)? {
        Entry::Loaded(src) => Some(src),
        Entry::Failed(_) => None,
    }
}

/// The picture as a `data:` URL, fetched once however many rows ask for it.
async fn picture(url: String) -> Option<String> {
    let lock = FETCHING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_default()
        .entry(url.clone())
        .or_default()
        .clone();
    let _one = lock.lock().await;
    if known(&url).is_none() {
        let link = url.clone();
        let fetched = crate::runtime()
            .spawn(async move { ot_client::fetch_picture(&link).await })
            .await;
        let entry = match fetched {
            Ok(Ok(picture)) => {
                use base64::Engine as _;
                let encoded = base64::engine::general_purpose::STANDARD.encode(&picture.bytes);
                Entry::Loaded(format!("data:{};base64,{encoded}", picture.mime))
            }
            _ => Entry::Failed(Instant::now()),
        };
        PICTURES
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_default()
            .put(&url, entry);
    }
    if let Some(fetching) = FETCHING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .as_mut()
    {
        fetching.remove(&url);
    }
    loaded(&url)
}

/// The picture behind `url`, or `children` while there is none.
#[component]
pub(crate) fn RemotePicture(
    url: String,
    class: String,
    #[props(default)] title: Option<String>,
    children: Element,
) -> Element {
    let mut src = use_signal(|| loaded(&url));
    use_effect(use_reactive!(|url| {
        src.set(loaded(&url));
        if src.peek().is_none() {
            spawn(async move {
                let fetched = picture(url).await;
                src.set(fetched);
            });
        }
    }));
    match src() {
        Some(src) => rsx! { img { class: "{class}", src: "{src}", alt: "", title } },
        None => children,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_oldest_pictures_go_first() {
        let mut pictures = Pictures::default();
        for n in 0..=KEPT {
            pictures.put(&n.to_string(), Entry::Loaded(String::new()));
        }
        assert_eq!(pictures.entries.len(), KEPT);
        assert!(!pictures.entries.contains_key("0"));
        assert!(pictures.entries.contains_key(&KEPT.to_string()));
    }
}
