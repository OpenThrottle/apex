//! A small picture from the web: the faces an issue tracker gives as links. The app's page loads
//! nothing from the network (plan 01a2c5ba decision 10), so the app fetches them and hands the page
//! their bytes.

use std::sync::OnceLock;
use std::time::Duration;

use rustls_platform_verifier::BuilderVerifierExt as _;

/// The largest picture taken, in bytes.
const MAX_BYTES: usize = 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);

/// The types a page can draw as an image. An SVG drawn as one runs no script and loads nothing.
const TYPES: [&str; 6] = [
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/avif",
    "image/svg+xml",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    /// One of a fixed list of image types.
    pub mime: &'static str,
    pub bytes: Vec<u8>,
}

/// Why a picture could not be had.
#[derive(Debug, thiserror::Error)]
pub enum PictureError {
    #[error("could not set up TLS: {0}")]
    Tls(String),
    #[error("could not fetch the picture: {0}")]
    Http(#[from] reqwest::Error),
    #[error("it is not a picture")]
    NotAPicture,
    #[error("the picture is over 1 MiB")]
    TooLarge,
}

/// Fetches the picture at `url`. Only `https:`, redirects included, and with no cookies.
///
/// # Errors
///
/// When it cannot be fetched, is not a picture or is over 1 MiB.
pub async fn fetch_picture(url: &str) -> Result<Picture, PictureError> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    let client = match CLIENT.get() {
        Some(client) => client,
        None => {
            let made = client()?;
            CLIENT.get_or_init(|| made)
        }
    };
    fetch(client, url).await
}

fn client() -> Result<reqwest::Client, PictureError> {
    let tls = rustls::ClientConfig::builder_with_provider(crate::provider())
        .with_safe_default_protocol_versions()
        .and_then(|builder| builder.with_platform_verifier())
        .map_err(|err| PictureError::Tls(err.to_string()))?
        .with_no_client_auth();
    Ok(reqwest::Client::builder()
        .tls_backend_preconfigured(tls)
        .https_only(true)
        .timeout(TIMEOUT)
        .user_agent(concat!("OpenThrottle/", env!("CARGO_PKG_VERSION")))
        .build()?)
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Picture, PictureError> {
    let mut response = client.get(url).send().await?.error_for_status()?;
    let mime = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| {
            let value = value.split(';').next().unwrap_or_default().trim();
            TYPES
                .into_iter()
                .find(|mime| mime.eq_ignore_ascii_case(value))
        })
        .ok_or(PictureError::NotAPicture)?;
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err(PictureError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(Picture { mime, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

    /// Serves one response, and gives its URL.
    async fn serve(content_type: &str, body: Vec<u8>) -> std::io::Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/face", listener.local_addr()?);
        let head = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
            body.len()
        );
        tokio::spawn(async move {
            if let Ok((mut stream, _)) = listener.accept().await {
                let mut request = [0_u8; 2048];
                let _ = stream.read(&mut request).await;
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
            }
        });
        Ok(url)
    }

    fn plain() -> reqwest::Client {
        // Never used for TLS here, but reqwest wants a provider to build at all.
        let _ = rustls::crypto::ring::default_provider().install_default();
        reqwest::Client::new()
    }

    #[tokio::test]
    async fn a_picture_comes_with_its_type() -> Result<(), Box<dyn std::error::Error>> {
        let url = serve("image/PNG; charset=binary", vec![1, 2, 3]).await?;
        assert_eq!(
            fetch(&plain(), &url).await?,
            Picture {
                mime: "image/png",
                bytes: vec![1, 2, 3]
            }
        );
        Ok(())
    }

    #[tokio::test]
    async fn anything_else_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let url = serve("text/html", b"<p>".to_vec()).await?;
        assert!(matches!(
            fetch(&plain(), &url).await,
            Err(PictureError::NotAPicture)
        ));
        let url = serve("image/png", vec![0; MAX_BYTES + 1]).await?;
        assert!(matches!(
            fetch(&plain(), &url).await,
            Err(PictureError::TooLarge)
        ));
        // The real client speaks https only.
        let url = serve("image/png", vec![1]).await?;
        assert!(matches!(
            fetch_picture(&url).await,
            Err(PictureError::Http(_))
        ));
        Ok(())
    }
}
