//! The app's hidden folder in the user's Google Drive (`appDataFolder`):
//! only this app reads it, and the permission it takes reaches nothing else
//! in the Drive.

use crate::error::{CoreError, Result};
use crate::net::proxy::Owner;
use serde_json::{Value, json};
use std::time::Duration;
use url::Url;

pub(super) const API: &str = "https://www.googleapis.com/";
pub(super) const SCOPE: &str = "https://www.googleapis.com/auth/drive.appdata";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);
/// The largest file the app reads back. Its own stay far below.
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
const MAX_ANSWER_BYTES: usize = 4 * 1024 * 1024;
const FILE_FIELDS: &str = "id,name,md5Checksum,createdTime";

/// A file in the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct File {
    pub id: String,
    pub name: String,
    /// Changes whenever the content does.
    pub md5: String,
    pub created: String,
}

impl File {
    fn parse(value: &Value) -> Option<Self> {
        let field = |name: &str| value[name].as_str().map(str::to_owned);
        Some(Self {
            id: field("id")?,
            name: field("name")?,
            md5: field("md5Checksum").unwrap_or_default(),
            created: field("createdTime").unwrap_or_default(),
        })
    }
}

/// The folder, at `api`: Google's, or a stand-in's in tests.
#[derive(Clone, Debug)]
pub(super) struct Folder {
    http: reqwest::Client,
    api: Url,
}

fn unreachable() -> CoreError {
    CoreError::Network("could not reach Google Drive".into())
}

impl Folder {
    pub fn new(api: &str) -> Result<Self> {
        Ok(Self {
            // Through the app's proxy setting, like the app's other
            // connections.
            http: crate::net::proxy::http_builder(Owner::App)
                .connect_timeout(Duration::from_secs(15))
                .timeout(REQUEST_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|error| CoreError::Network(error.to_string()))?,
            api: Url::parse(api).map_err(|_| unreachable())?,
        })
    }

    fn url(&self, path: &str, query: &[(&str, &str)]) -> Result<Url> {
        let mut url = self.api.join(path).map_err(|_| unreachable())?;
        url.query_pairs_mut().extend_pairs(query);
        Ok(url)
    }

    /// The address of the file with id `id`, below `path`.
    fn file_url(&self, path: &str, id: &str, query: &[(&str, &str)]) -> Result<Url> {
        let mut url = self.url(path, query)?;
        url.path_segments_mut()
            .map_err(|()| unreachable())?
            .pop_if_empty()
            .push(id);
        Ok(url)
    }

    /// Google's answer, or `None` when there's no such file.
    async fn send(
        &self,
        token: &str,
        request: reqwest::RequestBuilder,
    ) -> Result<Option<reqwest::Response>> {
        let response = request.bearer_auth(token).send().await.map_err(|error| {
            if error.is_timeout() || error.is_connect() {
                CoreError::Offline
            } else {
                unreachable()
            }
        })?;
        let status = response.status().as_u16();
        match status {
            200..=299 => Ok(Some(response)),
            404 => Ok(None),
            _ => {
                let body = crate::http_body::bytes(response, MAX_ANSWER_BYTES, "Google Drive")
                    .await
                    .unwrap_or_default();
                Err(refusal(
                    status,
                    &serde_json::from_slice(&body).unwrap_or(Value::Null),
                ))
            }
        }
    }

    async fn json(&self, token: &str, request: reqwest::RequestBuilder) -> Result<Option<Value>> {
        let Some(response) = self.send(token, request).await? else {
            return Ok(None);
        };
        let body = crate::http_body::bytes(response, MAX_ANSWER_BYTES, "Google Drive").await?;
        serde_json::from_slice(&body).map(Some).map_err(|_| {
            CoreError::Network("Google Drive gave an answer that makes no sense".into())
        })
    }

    /// Every file in the folder.
    pub async fn list(&self, token: &str) -> Result<Vec<File>> {
        let fields = format!("nextPageToken,files({FILE_FIELDS})");
        let mut files = Vec::new();
        let mut page: Option<String> = None;
        loop {
            let mut query = vec![
                ("spaces", "appDataFolder"),
                ("pageSize", "1000"),
                ("fields", &fields),
            ];
            if let Some(page) = &page {
                query.push(("pageToken", page));
            }
            let url = self.url("drive/v3/files", &query)?;
            let answer = self
                .json(token, self.http.get(url))
                .await?
                .ok_or_else(unreachable)?;
            files.extend(
                answer["files"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(File::parse),
            );
            page = answer["nextPageToken"].as_str().map(str::to_owned);
            if page.is_none() {
                return Ok(files);
            }
        }
    }

    /// Whether the file with id `id` is still there.
    pub async fn exists(&self, token: &str, id: &str) -> Result<bool> {
        let url = self.file_url("drive/v3/files/", id, &[("fields", "id")])?;
        Ok(self.json(token, self.http.get(url)).await?.is_some())
    }

    /// What the file with id `id` holds, or `None` when it's gone.
    pub async fn read(&self, token: &str, id: &str) -> Result<Option<Vec<u8>>> {
        let url = self.file_url("drive/v3/files/", id, &[("alt", "media")])?;
        match self.send(token, self.http.get(url)).await? {
            Some(response) => {
                crate::http_body::bytes(response, MAX_FILE_BYTES, "a sync file in Google Drive")
                    .await
                    .map(Some)
            }
            None => Ok(None),
        }
    }

    pub async fn create(&self, token: &str, name: &str, content: &[u8]) -> Result<File> {
        // Google's multipart upload: what the file is, then what it holds.
        let boundary = crate::oauth::flow::random_string(32).replace(['.', '~'], "_");
        let about = json!({"name": name, "parents": ["appDataFolder"]});
        let mut body = format!(
            "--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{about}\r\n\
             --{boundary}\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .into_bytes();
        body.extend_from_slice(content);
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let url = self.url(
            "upload/drive/v3/files",
            &[("uploadType", "multipart"), ("fields", FILE_FIELDS)],
        )?;
        let request = self
            .http
            .post(url)
            .header(
                reqwest::header::CONTENT_TYPE,
                format!("multipart/related; boundary={boundary}"),
            )
            .body(body);
        self.json(token, request)
            .await?
            .as_ref()
            .and_then(File::parse)
            .ok_or_else(|| CoreError::Network("Google Drive didn't say which file it made".into()))
    }

    /// Replaces what the file with id `id` holds. `None` when it's gone.
    pub async fn replace(&self, token: &str, id: &str, content: Vec<u8>) -> Result<Option<File>> {
        let url = self.file_url(
            "upload/drive/v3/files/",
            id,
            &[("uploadType", "media"), ("fields", FILE_FIELDS)],
        )?;
        let request = self
            .http
            .patch(url)
            .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
            .body(content);
        Ok(self
            .json(token, request)
            .await?
            .as_ref()
            .and_then(File::parse))
    }

    /// Deletes the file with id `id` for good. One already gone is fine.
    pub async fn delete(&self, token: &str, id: &str) -> Result<()> {
        let url = self.file_url("drive/v3/files/", id, &[])?;
        self.send(token, self.http.delete(url)).await?;
        Ok(())
    }
}

/// What Drive's refusal means here. [`CoreError::NeedsReauth`] asks the user
/// to sign in to Google again.
fn refusal(status: u16, body: &Value) -> CoreError {
    let error = &body["error"];
    let has_reason = |reason: &str| {
        ["errors", "details"].iter().any(|list| {
            error[*list]
                .as_array()
                .is_some_and(|errors| errors.iter().any(|error| error["reason"] == reason))
        })
    };
    if status == 401
        || has_reason("insufficientPermissions")
        || has_reason("ACCESS_TOKEN_SCOPE_INSUFFICIENT")
    {
        return CoreError::NeedsReauth;
    }
    if has_reason("accessNotConfigured") || has_reason("SERVICE_DISABLED") {
        return CoreError::Other(
            "The Google Drive API is off for this app's Google Cloud project. Turn it on there, then try again.".into(),
        );
    }
    if has_reason("domainPolicy") {
        return CoreError::Other("Your organization doesn't let apps reach Google Drive.".into());
    }
    if has_reason("storageQuotaExceeded") {
        return CoreError::Other("There's no room left in your Google Drive.".into());
    }
    let message = error["message"].as_str().map(str::trim).unwrap_or_default();
    let limited = ["rateLimitExceeded", "userRateLimitExceeded"]
        .iter()
        .any(|reason| has_reason(reason));
    if status == 429 || status >= 500 || limited {
        return CoreError::Network(format!("Google Drive is busy (HTTP {status})"));
    }
    CoreError::Other(if message.is_empty() {
        format!("Google Drive refused the request (HTTP {status})")
    } else {
        message.to_owned()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(status: u16, reason: &str) -> CoreError {
        refusal(
            status,
            &json!({"error": {"errors": [{"reason": reason}], "message": "Words"}}),
        )
    }

    #[test]
    fn refusals_say_what_to_do() {
        for error in [
            refusal(401, &Value::Null),
            refused(403, "insufficientPermissions"),
            refusal(
                403,
                &json!({"error": {"details": [{"reason": "ACCESS_TOKEN_SCOPE_INSUFFICIENT"}]}}),
            ),
        ] {
            assert!(matches!(error, CoreError::NeedsReauth), "{error}");
        }
        assert!(
            refused(403, "accessNotConfigured")
                .to_string()
                .contains("Google Drive API is off")
        );
        assert!(
            refused(403, "storageQuotaExceeded")
                .to_string()
                .contains("no room left")
        );
        // Worth another try later.
        for error in [
            refused(403, "userRateLimitExceeded"),
            refusal(503, &Value::Null),
            refusal(429, &Value::Null),
        ] {
            assert!(matches!(error, CoreError::Network(_)), "{error}");
        }
        assert_eq!(refused(400, "badRequest").to_string(), "Words");
    }
}
