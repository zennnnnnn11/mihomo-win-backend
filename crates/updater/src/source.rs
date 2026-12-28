use std::{future::Future, num::NonZeroU64, sync::Once, time::Duration};

use futures_util::{StreamExt, stream::BoxStream};
use reqwest::{StatusCode, header::LOCATION};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use url::Url;

use crate::{Result, Sha256Digest, UpdateFailure as Failure, UpdateManifest};

/// Exact HTTPS origins including the effective port. No suffix or wildcard matches.
#[derive(Clone, Serialize, Deserialize)]
#[serde(try_from = "Vec<Url>")]
pub struct Origins(Vec<Url>);

fn secure(url: &Url) -> bool {
    url.scheme() == "https"
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

impl TryFrom<Vec<Url>> for Origins {
    type Error = &'static str;

    fn try_from(urls: Vec<Url>) -> std::result::Result<Self, Self::Error> {
        if urls
            .iter()
            .any(|u| !secure(u) || u.path() != "/" || u.query().is_some())
        {
            return Err("expected HTTPS origins");
        }
        Ok(Self(urls))
    }
}

impl Default for Origins {
    fn default() -> Self {
        Self(
            [
                "https://github.com",
                "https://release-assets.githubusercontent.com",
                "https://objects.githubusercontent.com",
            ]
            .into_iter()
            .filter_map(|s| Url::parse(s).ok())
            .collect(),
        )
    }
}

impl Origins {
    #[must_use]
    pub fn allows(&self, url: &Url) -> bool {
        secure(url) && self.0.iter().any(|a| a.origin() == url.origin())
    }
}

/// One hop only. Redirect destinations pass through the same gate as the initial URL.
pub enum Fetch {
    Redirect(Url),
    Body {
        length: Option<u64>,
        chunks: BoxStream<'static, Result<Vec<u8>>>,
    },
}

pub trait Fetcher: Sync {
    fn get(&self, url: &Url) -> impl Future<Output = Result<Fetch>> + Send;
}

#[derive(Clone)]
pub struct ReqwestFetcher(reqwest::Client);

impl ReqwestFetcher {
    /// # Errors
    /// Returns a download error if the TLS client cannot be constructed.
    pub fn new() -> Result<Self> {
        static TLS: Once = Once::new();
        TLS.call_once(|| {
            // Another rustls consumer may already have initialized the process.
            #[allow(deprecated, reason = "ring is the configured workspace TLS provider")]
            let _ = rustls::crypto::ring::default_provider().install_default();
        });
        reqwest::Client::builder()
            .https_only(true)
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(120))
            .build()
            .map(Self)
            .map_err(|_| Failure::Download)
    }
}

impl Fetcher for ReqwestFetcher {
    async fn get(&self, url: &Url) -> Result<Fetch> {
        let response = self
            .0
            .get(url.clone())
            .send()
            .await
            .map_err(|_| Failure::Download)?;
        match response.status() {
            StatusCode::MOVED_PERMANENTLY
            | StatusCode::FOUND
            | StatusCode::SEE_OTHER
            | StatusCode::TEMPORARY_REDIRECT
            | StatusCode::PERMANENT_REDIRECT => {
                let next = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|h| h.to_str().ok())
                    .and_then(|v| url.join(v).ok())
                    .ok_or(Failure::SourceRejected)?;
                Ok(Fetch::Redirect(next))
            }
            StatusCode::OK => Ok(Fetch::Body {
                length: response.content_length(),
                chunks: response
                    .bytes_stream()
                    .map(|chunk| chunk.map(|b| b.to_vec()).map_err(|_| Failure::Download))
                    .boxed(),
            }),
            _ => Err(Failure::Download),
        }
    }
}

/// The digest and size cover the exact HTTP body, including any ZIP container.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub url: Url,
    pub size_bytes: NonZeroU64,
    pub sha256: Sha256Digest,
}

impl Source {
    pub(super) async fn download(
        &self,
        fetcher: &impl Fetcher,
        origins: &Origins,
        cap: u64,
        out: &mut (impl AsyncWrite + Unpin),
        mut progress: impl FnMut(u64),
    ) -> Result<Sha256Digest> {
        let expected = self.size_bytes.get();
        if expected > cap {
            return Err(Failure::SizeMismatch);
        }
        let mut url = self.url.clone();
        for _ in 0..=5 {
            if !origins.allows(&url) {
                return Err(Failure::SourceRejected);
            }
            match fetcher.get(&url).await? {
                Fetch::Redirect(next) => url = next,
                Fetch::Body { length, mut chunks } => {
                    if length.is_some_and(|len| len != expected) {
                        return Err(Failure::SizeMismatch);
                    }
                    let mut digest = Sha256::new();
                    let mut received = 0_u64;
                    while let Some(chunk) = chunks.next().await {
                        let bytes = chunk?;
                        received = received
                            .checked_add(bytes.len() as u64)
                            .filter(|n| *n <= expected && *n <= cap)
                            .ok_or(Failure::SizeMismatch)?;
                        digest.update(&bytes);
                        out.write_all(&bytes).await.map_err(|_| Failure::Install)?;
                        progress(received);
                    }
                    if received != expected {
                        return Err(Failure::SizeMismatch);
                    }
                    return Ok(Sha256Digest(digest.finalize().into()));
                }
            }
        }
        Err(Failure::SourceRejected)
    }

    /// Resolve one remotely hosted, independently pinned catalog entry.
    /// # Errors
    /// Rejects oversized, unverified, malformed or disallowed manifests.
    pub async fn manifest(
        &self,
        fetcher: &impl Fetcher,
        origins: &Origins,
    ) -> Result<UpdateManifest> {
        let mut data = Vec::new();
        if self
            .download(fetcher, origins, 65536, &mut data, |_| {})
            .await?
            != self.sha256
        {
            return Err(Failure::DigestMismatch);
        }
        let manifest: UpdateManifest =
            serde_json::from_slice(&data).map_err(|_| Failure::SourceRejected)?;
        if !origins.allows(&manifest.url) {
            return Err(Failure::SourceRejected);
        }
        Ok(manifest)
    }
}
