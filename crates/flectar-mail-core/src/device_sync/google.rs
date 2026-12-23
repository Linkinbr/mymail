//! The sign-in to Google that reaches the sync folder. It is apart from the
//! mail accounts' own: it may read and write the app's hidden folder in
//! Drive, and nothing else, and it works without a Gmail account in the app.

use super::drive;
use crate::error::{CoreError, Result};
use crate::models::{Provider, now_ms};
use crate::net::proxy::Owner;
use crate::oauth::flow::OAuthOutcome;
use crate::oauth::providers::GOOGLE;
use crate::oauth::redirect::OAuthRedirectBrokerHandle;
use crate::oauth::tokens::{RefreshedToken, is_platform_marker, refresh_google};
use serde::{Deserialize, Serialize};
use std::sync::{Mutex, PoisonError};

/// What the sign-in asks for: the hidden folder, and which account it is.
pub(super) const SCOPES: [&str; 3] = [drive::SCOPE, "openid", "email"];

/// Google's addresses, or a stand-in's in tests.
#[derive(Clone, Debug)]
pub(super) struct Endpoints {
    pub api: String,
    pub token: String,
}

impl Default for Endpoints {
    fn default() -> Self {
        Self {
            api: drive::API.to_owned(),
            token: GOOGLE.token_url.to_owned(),
        }
    }
}

/// What renews the access token, as the credential store keeps it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SignIn {
    pub refresh_token: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

impl std::fmt::Debug for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignIn").finish_non_exhaustive()
    }
}

struct Access {
    token: String,
    expires_at_ms: i64,
}

/// A Google account's sync folder, and the sign-in that opens it.
pub(super) struct Google {
    /// The account's address.
    pub account: String,
    pub folder: drive::Folder,
    pub sign_in: SignIn,
    token_url: String,
    access: Mutex<Option<Access>>,
}

impl Google {
    pub fn new(endpoints: &Endpoints, account: String, sign_in: SignIn) -> Result<Self> {
        Ok(Self {
            account,
            folder: drive::Folder::new(&endpoints.api)?,
            sign_in,
            token_url: endpoints.token.clone(),
            access: Mutex::new(None),
        })
    }

    /// The sign-in the browser just gave.
    pub fn signed_in(endpoints: &Endpoints, outcome: OAuthOutcome) -> Result<Self> {
        let refresh_token = outcome.refresh_token.ok_or(CoreError::NeedsReauth)?;
        let google = Self::new(
            endpoints,
            outcome.email,
            SignIn {
                refresh_token,
                client_id: outcome.client_id,
                client_secret: outcome.client_secret,
            },
        )?;
        google.keep(&RefreshedToken::new(
            outcome.access_token,
            outcome.expires_in,
        ));
        Ok(google)
    }

    fn keep(&self, fresh: &RefreshedToken) {
        *self.access.lock().unwrap_or_else(PoisonError::into_inner) = Some(Access {
            token: fresh.access_token.clone(),
            expires_at_ms: fresh.expires_at_ms,
        });
    }

    /// Google turned `token` down: the next one is a new one.
    pub fn forget(&self, token: &str) {
        let mut access = self.access.lock().unwrap_or_else(PoisonError::into_inner);
        if access.as_ref().is_some_and(|access| access.token == token) {
            *access = None;
        }
    }

    /// An access token for the folder. [`CoreError::NeedsReauth`] when the
    /// user has to sign in again.
    pub async fn token(&self, platform: &OAuthRedirectBrokerHandle) -> Result<String> {
        if let Some(access) = &*self.access.lock().unwrap_or_else(PoisonError::into_inner)
            && access.expires_at_ms > now_ms()
        {
            return Ok(access.token.clone());
        }
        let fresh = if is_platform_marker(&self.sign_in.refresh_token) {
            // Android signs in to Google through Play services, which renews
            // the token itself.
            let given = platform
                .authorize_platform(Provider::Gmail, &SCOPES, false)
                .await
                .ok_or(CoreError::NeedsReauth)??;
            RefreshedToken::new(given.access_token, given.expires_in)
        } else {
            refresh_google(
                Owner::App,
                &self.token_url,
                &self.sign_in.refresh_token,
                &self.sign_in.client_id,
                self.sign_in.client_secret.as_deref(),
            )
            .await?
        };
        self.keep(&fresh);
        Ok(fresh.access_token)
    }
}
