use std::{fmt, str::FromStr};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use http::HeaderValue;
use percent_encoding::percent_decode_str;
use serde::{Deserialize, Serialize};
use url::{Position, Url};

use crate::{Result, SubscriptionError};

/// Serialization and [`Self::as_str`] expose the complete secret for persistence.
/// Use [`Self::masked`] for display.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct SubscriptionUrl(Url);

pub(crate) fn http_url(input: &str) -> Option<Url> {
    // The URL parser otherwise discards tabs/newlines and repairs missing authorities.
    let (_, rest) = input.split_once("://")?;
    if input.chars().any(char::is_control) || rest.starts_with(['/', '\\', '?', '#']) {
        return None;
    }
    let url = Url::parse(input).ok()?;
    valid_target(&url).then_some(url)
}

pub(crate) fn valid_target(url: &Url) -> bool {
    matches!(url.scheme(), "http" | "https") && url.has_host()
}

impl SubscriptionUrl {
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// # Errors
    /// Rejects controls, non-HTTP schemes and missing hosts.
    pub fn parse(input: &str) -> Result<Self> {
        let mut url = http_url(input).ok_or(SubscriptionError::InvalidUrl)?;
        if url.query().is_none()
            && let Some((path, query)) = url.path().split_once('&')
        {
            let (path, query) = (path.to_owned(), query.to_owned());
            url.set_path(&path);
            url.set_query(Some(&query));
        }
        Ok(Self(url))
    }

    /// Return the request target and an optional sensitive Basic header.
    /// The target may still contain a subscription token. Never log it.
    ///
    /// # Errors
    /// Fails if credentials cannot be removed or encoded as an HTTP header.
    pub fn request_parts(&self) -> Result<(Url, Option<HeaderValue>)> {
        let mut url = self.0.clone();
        url.set_fragment(None);
        if url.username().is_empty() && url.password().is_none() {
            return Ok((url, None));
        }
        let credentials = percent_decode_str(url.username())
            .chain(std::iter::once(b':'))
            .chain(percent_decode_str(url.password().unwrap_or_default()))
            .collect::<Vec<_>>();
        let mut auth = HeaderValue::from_str(&format!("Basic {}", STANDARD.encode(credentials)))
            .map_err(|_| SubscriptionError::InvalidHeader)?;
        auth.set_sensitive(true);
        url.set_password(None)
            .map_err(|()| SubscriptionError::InvalidUrl)?;
        url.set_username("")
            .map_err(|()| SubscriptionError::InvalidUrl)?;
        Ok((url, Some(auth)))
    }

    /// Keep the origin and only well-known route labels. Even short, bare
    /// path components and query keys can be access tokens.
    #[must_use]
    pub fn masked(&self) -> String {
        let url = &self.0;
        let mut output = format!("{}://", url.scheme());
        if !url.username().is_empty() || url.password().is_some() {
            output.push_str("***@");
        }
        output.push_str(&url[Position::BeforeHost..Position::BeforePath]);
        if let Some(segments) = url.path_segments() {
            for part in segments {
                output.push('/');
                output.push_str(match part {
                    "" | "api" | "v1" | "v2" | "client" | "sub" | "subscribe" | "subscription" => {
                        part
                    }
                    _ => "***",
                });
            }
        }
        if url.query().is_some() {
            output.push_str("?***");
        }
        if url.fragment().is_some() {
            output.push_str("#***");
        }
        output
    }
}

impl TryFrom<String> for SubscriptionUrl {
    type Error = SubscriptionError;

    fn try_from(value: String) -> Result<Self> {
        Self::parse(&value)
    }
}

impl FromStr for SubscriptionUrl {
    type Err = SubscriptionError;

    fn from_str(input: &str) -> Result<Self> {
        Self::parse(input)
    }
}

impl fmt::Debug for SubscriptionUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("SubscriptionUrl")
            .field(&self.masked())
            .finish()
    }
}

/// Fail closed on malformed input, including raw strings with control characters.
#[must_use]
pub fn mask_url(input: &str) -> String {
    SubscriptionUrl::parse(input).map_or_else(|_| "***".into(), |url| url.masked())
}
