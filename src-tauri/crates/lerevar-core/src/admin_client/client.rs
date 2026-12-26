//! One bearer-authenticated HTTP client against a host's `/admin` routes.
//!
//! The address is resolved by `crate::sync_client::base_url`, the one
//! rule the desktop app's connection form and the sync client already use, so
//! a bare `myhost` plus `--port`, `https://mw.example.org` behind a reverse
//! proxy, and `https://example.org/lerevar` under a path prefix all mean here
//! exactly what they mean there.
//!
//! Two failures are told apart on purpose. A request that never reached a
//! server names the base URL it tried, because a wrong host or port is the
//! common mistake and the message is the only clue. A request the host
//! answered with a non-2xx carries the host's own `error` string, because the
//! host knows why far better than its caller does.
//!
//! The token goes in a header and nowhere else: not in a URL, not in a log
//! line, not in an error. It goes to the address it was given for and to no
//! other, so a redirect is reported and not followed.
//!
//! What a host sends is untrusted. A reply has a size limit, and its words
//! are cleaned before they are repeated to anybody.

use std::time::Duration;

use futures_util::StreamExt as _;
use reqwest::StatusCode;
use serde::de::DeserializeOwned;

use super::host_text::host_words;
use super::problem::{AdminProblem, AdminProblemKind};
use crate::admin::{APPLY_ID_HEADER, EXPECTED_APPLY_HEADER, EXPECTED_REVISION_HEADER};
use crate::sync_client::{base_url, root_cause};

/// Longer than the load order of any mod list, and short enough to hold.
const MAX_REPLY_BYTES: usize = 8 * 1024 * 1024;

const CONNECT_TIME_LIMIT: Duration = Duration::from_secs(15);

/// How long the host may take for something, by the limits that it sets itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    /// It answers from what it has at hand. A host from before uploads ran beside other
    /// changes answers only when one is over.
    Moments,
    /// It reads its copies of script sources with a few calls of `git`, each up to 20 seconds.
    Reading,
    /// It starts a game server. A trial of scripts is over in 170 seconds at most, and a
    /// restart in 22, with a copy of the world before it if there are other scripts.
    AStart,
    /// It copies and reads mods, for which it has no limit, and so nobody gives up on it.
    Copying,
}

impl Takes {
    fn at_most(self) -> Option<Duration> {
        let seconds = match self {
            Self::Moments => 45,
            Self::Reading => 90,
            Self::AStart => 180,
            Self::Copying => return None,
        };
        Some(Duration::from_secs(seconds))
    }
}

/// How often a question is asked again that a busy host has put off.
const MOST_TRIES_AGAIN: usize = 3;
/// A host says how long to wait. It does not say that for ever.
const LONGEST_PAUSE: Duration = Duration::from_secs(20);

/// A host's `/admin` routes, and the token to reach them with.
pub struct AdminClient {
    base: String,
    token: String,
    http: reqwest::Client,
    has_time_limits: bool,
    expected_apply: Option<String>,
}

/// One answer from the host: what it said, and how it said it.
#[derive(Debug)]
pub struct Response {
    pub status: StatusCode,
    /// The body verbatim, which is what `--json` prints.
    pub body: String,
    /// When a busy host wants to be asked again.
    pub ask_again_after: Option<Duration>,
}

impl Response {
    /// The body as JSON, or an error naming what came back instead.
    pub fn json(&self) -> Result<serde_json::Value, String> {
        if self.body.trim().is_empty() {
            return Ok(serde_json::Value::Null);
        }
        serde_json::from_str(&self.body)
            .map_err(|error| format!("The host's reply was not JSON ({error}): {}", self.body))
    }

    /// The body as what the route is documented to answer with.
    pub fn parse<T: DeserializeOwned>(&self) -> Result<T, AdminProblem> {
        serde_json::from_str(&self.body).map_err(|error| {
            AdminProblem::new(
                AdminProblemKind::Unsupported,
                // A piece of the reply can be in there.
                format!(
                    "The host's reply was not understood ({}).",
                    host_words(&error.to_string())
                ),
            )
        })
    }

    /// Passes a 2xx through; turns anything else into the host's own `error`
    /// message, which is what every `/admin` route puts in a failure body.
    pub fn into_success(self) -> Result<Self, AdminProblem> {
        if self.status.is_success() {
            return Ok(self);
        }
        let reported = self
            .json()
            .ok()
            .and_then(|body| body.get("error")?.as_str().map(host_words));
        let kind = match self.status {
            StatusCode::UNAUTHORIZED => AdminProblemKind::TokenRefused,
            StatusCode::FORBIDDEN => AdminProblemKind::NotAllowed,
            StatusCode::CONFLICT => AdminProblemKind::Conflict,
            StatusCode::PRECONDITION_FAILED => AdminProblemKind::Changed,
            // The router's own answer to a route it does not have. A route
            // that looked for something and did not find it says what.
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED if reported.is_none() => {
                AdminProblemKind::Unsupported
            }
            StatusCode::SERVICE_UNAVAILABLE if reported.is_some() => AdminProblemKind::NotHosting,
            // The second is how Cloudflare says it.
            status if matches!(status.as_u16(), 504 | 524) => AdminProblemKind::NoAnswer,
            status if status.is_server_error() => AdminProblemKind::HostFailed,
            _ => AdminProblemKind::Refused,
        };
        let message = match reported {
            Some(message) => message,
            None if self.status == StatusCode::PAYLOAD_TOO_LARGE => {
                "The host does not take an archive this large.".to_string()
            }
            None if self.body.trim().is_empty() => {
                format!("The host answered {} with an empty body.", self.status)
            }
            None => format!(
                "The host answered {}: {}",
                self.status,
                host_words(self.body.trim())
            ),
        };
        Err(AdminProblem::new(kind, message))
    }
}

impl AdminClient {
    /// Resolves `host` (+ `port`, for a bare hostname) into the base URL every
    /// request is appended to.
    pub fn new(host: &str, port: u16, token: String) -> Result<Self, String> {
        Ok(Self {
            base: base_url(host, port)?,
            token,
            http: reqwest::Client::builder()
                .user_agent(crate::USER_AGENT)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(CONNECT_TIME_LIMIT)
                .build()
                .map_err(|error| format!("Failed to build the HTTP client: {error}"))?,
            has_time_limits: false,
            expected_apply: None,
        })
    }

    /// The same host, which refuses what this asks for once its last apply is another one than
    /// `apply`, or once there is one at all. An older host does all of it.
    pub(super) fn only_after(&self, apply: Option<String>) -> Self {
        Self {
            base: self.base.clone(),
            token: self.token.clone(),
            http: self.http.clone(),
            has_time_limits: self.has_time_limits,
            expected_apply: Some(apply.unwrap_or_default()),
        }
    }

    /// Gives up on a request when the host must be done with it, so that a page
    /// does not wait for ever.
    pub fn with_time_limits(mut self) -> Self {
        self.has_time_limits = true;
        self
    }

    /// The address requests actually go to, for the message a connection
    /// failure prints.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    pub async fn get(&self, path: &str) -> Result<Response, AdminProblem> {
        let request = self.http.get(self.url(path));
        self.send(self.limited(request, Takes::Moments)).await
    }

    /// A GET with a question about script sources after its path, each value
    /// percent-encoded. The host answers few of them at a time, so one that it puts off is
    /// asked again.
    pub async fn get_asking(
        &self,
        path: &str,
        asked: &[(&str, &str)],
    ) -> Result<Response, AdminProblem> {
        let asked: Vec<_> = asked
            .iter()
            .map(|(name, value)| format!("{name}={}", urlencoding::encode(value)))
            .collect();
        let url = format!("{}?{}", self.url(path), asked.join("&"));
        let mut tries = 0;
        loop {
            let request = self.limited(self.http.get(&url), Takes::Reading);
            let reply = self.send(request).await?;
            let Some(pause) = reply.ask_again_after.filter(|_| tries < MOST_TRIES_AGAIN) else {
                return Ok(reply);
            };
            tries += 1;
            tokio::time::sleep(pause.min(LONGEST_PAUSE)).await;
        }
    }

    /// See [`AdminClient::post`] for `revision`.
    pub async fn delete(
        &self,
        path: &str,
        revision: Option<&str>,
    ) -> Result<Response, AdminProblem> {
        let request = self.limited(self.http.delete(self.url(path)), Takes::Moments);
        self.send(expecting(request, revision)).await
    }

    /// A POST with no body. With a `revision`, the host does it only if it is
    /// still at that one.
    pub async fn post(&self, path: &str, revision: Option<&str>) -> Result<Response, AdminProblem> {
        self.post_long(path, revision, Takes::Moments).await
    }

    /// [`AdminClient::post`] for what the host does not do at once.
    pub async fn post_long(
        &self,
        path: &str,
        revision: Option<&str>,
        takes: Takes,
    ) -> Result<Response, AdminProblem> {
        let request = self.limited(self.http.post(self.url(path)), takes);
        self.send(expecting(request, revision)).await
    }

    /// Has the host apply what is staged, as the apply `id`, a UUID.
    pub async fn apply(&self, revision: Option<&str>, id: &str) -> Result<Response, AdminProblem> {
        let request = self.limited(self.http.post(self.url("/admin/apply")), Takes::Copying);
        let request = request.header(APPLY_ID_HEADER, id);
        self.send(expecting(request, revision)).await
    }

    /// See [`AdminClient::post`] for `revision`.
    pub async fn post_json(
        &self,
        path: &str,
        body: &impl serde::Serialize,
        revision: Option<&str>,
    ) -> Result<Response, AdminProblem> {
        let request = self.limited(self.http.post(self.url(path)), Takes::Moments);
        let request = request.json(body);
        self.send(expecting(request, revision)).await
    }

    /// [`AdminClient::post_json`] for what the host does not do at once.
    pub async fn post_json_long(
        &self,
        path: &str,
        body: &impl serde::Serialize,
        takes: Takes,
    ) -> Result<Response, AdminProblem> {
        let request = self.limited(self.http.post(self.url(path)), takes);
        self.send(request.json(body)).await
    }

    /// `PUT` with a file as the body, streamed off disk: a mod archive can be
    /// gigabytes, and nothing here should hold one in memory. `on_piece` is told
    /// how much will be out with the next piece, and how much there is. If it
    /// fails, that piece is not sent and the request ends there.
    pub async fn put_file(
        &self,
        path: &str,
        file: tokio::fs::File,
        mut on_piece: impl FnMut(u64, u64) -> std::io::Result<()> + Send + 'static,
    ) -> Result<Response, AdminProblem> {
        let unreadable = |error: std::io::Error| {
            AdminProblem::local(format!("Failed to read what is to be sent: {error}"))
        };
        let length = file.metadata().await.map_err(unreadable)?.len();
        let mut sent = 0;
        let pieces =
            tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024).map(move |piece| {
                let piece = piece?;
                sent += piece.len() as u64;
                on_piece(sent, length).map(|()| piece)
            });

        self.send(
            self.http
                .put(self.url(path))
                .header(reqwest::header::CONTENT_TYPE, "application/octet-stream")
                .header(reqwest::header::CONTENT_LENGTH, length)
                .body(reqwest::Body::wrap_stream(pieces)),
        )
        .await
    }

    /// `base` plus a route, with each path segment percent-encoded — a package
    /// name is a directory name and routinely holds spaces.
    fn url(&self, path: &str) -> String {
        let encoded: Vec<String> = path
            .trim_start_matches('/')
            .split('/')
            .map(|segment| urlencoding::encode(segment).into_owned())
            .collect();
        format!("{}/{}", self.base, encoded.join("/"))
    }

    fn limited(&self, request: reqwest::RequestBuilder, takes: Takes) -> reqwest::RequestBuilder {
        match takes.at_most().filter(|_| self.has_time_limits) {
            Some(limit) => request.timeout(limit),
            None => request,
        }
    }

    async fn send(&self, request: reqwest::RequestBuilder) -> Result<Response, AdminProblem> {
        let request = match &self.expected_apply {
            Some(apply) => request.header(EXPECTED_APPLY_HEADER, apply),
            None => request,
        };
        let mut reply = request
            .bearer_auth(&self.token)
            .send()
            .await
            .map_err(|error| self.transport_problem(&error))?;
        let status = reply.status();
        if status.is_redirection() {
            return Err(self.redirected(&reply));
        }

        let after = reply.headers().get(reqwest::header::RETRY_AFTER);
        let after = after.filter(|_| status == StatusCode::SERVICE_UNAVAILABLE);
        let ask_again_after = after
            .and_then(|seconds| seconds.to_str().ok()?.parse().ok())
            .map(Duration::from_secs);

        let mut body = Vec::new();
        while let Some(piece) = reply
            .chunk()
            .await
            .map_err(|error| self.transport_problem(&error))?
        {
            if body.len() + piece.len() > MAX_REPLY_BYTES {
                return Err(AdminProblem::new(
                    AdminProblemKind::HostFailed,
                    format!(
                        "The reply from {} is larger than any Lerevar host sends.",
                        self.base
                    ),
                ));
            }
            body.extend_from_slice(&piece);
        }
        Ok(Response {
            status,
            body: String::from_utf8_lossy(&body).into_owned(),
            ask_again_after,
        })
    }

    fn transport_problem(&self, error: &reqwest::Error) -> AdminProblem {
        if error.is_connect() {
            return AdminProblem::new(
                AdminProblemKind::Unreachable,
                format!(
                    "Could not reach the Lerevar host at {}: {}.",
                    self.base,
                    root_cause(error)
                ),
            );
        }
        let reason = if error.is_timeout() {
            "it took too long".to_string()
        } else {
            root_cause(error)
        };
        AdminProblem::new(
            AdminProblemKind::NoAnswer,
            format!(
                "The Lerevar host at {} did not answer: {reason}.",
                self.base
            ),
        )
    }

    fn redirected(&self, reply: &reqwest::Response) -> AdminProblem {
        let elsewhere = reply
            .headers()
            .get(reqwest::header::LOCATION)
            .map(|location| host_words(&String::from_utf8_lossy(location.as_bytes())))
            .unwrap_or_else(|| "another address".to_string());
        AdminProblem::new(
            AdminProblemKind::Redirected,
            format!(
                "{} sends its visitors on to {elsewhere}. Your token was not sent there. If that \
                 is where the host is, use its address instead.",
                self.base
            ),
        )
    }
}

fn expecting(request: reqwest::RequestBuilder, revision: Option<&str>) -> reqwest::RequestBuilder {
    match revision {
        Some(revision) => request.header(EXPECTED_REVISION_HEADER, revision),
        None => request,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn client(host: &str, port: u16) -> AdminClient {
        AdminClient::new(host, port, "t".to_string()).unwrap()
    }

    #[test]
    fn a_bare_host_takes_the_port_and_a_url_host_does_not() {
        assert_eq!(
            client("myhost", 25567).url("/admin/status"),
            "http://myhost:25567/admin/status"
        );
        assert_eq!(
            client("https://mw.example.org", 25567).url("/admin/status"),
            "https://mw.example.org/admin/status"
        );
        assert_eq!(
            client("https://example.org/lerevar", 25567).url("/admin/status"),
            "https://example.org/lerevar/admin/status"
        );
    }

    #[test]
    fn a_package_name_is_percent_encoded_into_the_path() {
        assert_eq!(
            client("myhost", 1).url("/admin/packages/Better Bodies"),
            "http://myhost:1/admin/packages/Better%20Bodies"
        );
        assert_eq!(
            client("myhost", 1).url("/admin/packages/Tamriel_Rebuilt-1.0"),
            "http://myhost:1/admin/packages/Tamriel_Rebuilt-1.0"
        );
    }

    #[test]
    fn a_bad_host_address_fails_before_any_request() {
        assert!(AdminClient::new("ftp://mw.example.org", 1, "t".into()).is_err());
        assert!(AdminClient::new("", 1, "t".into()).is_err());
    }

    #[test]
    fn a_non_2xx_reports_the_hosts_own_error_string() {
        let response = Response {
            status: reqwest::StatusCode::CONFLICT,
            body: r#"{"error":"Another admin change is in progress"}"#.to_string(),
            ask_again_after: None,
        };
        assert_eq!(
            response.into_success().unwrap_err().message,
            "Another admin change is in progress"
        );
    }

    /// What is wrong with an answer is said with a piece of it.
    #[test]
    fn an_answer_that_is_not_understood_does_not_write_on_the_screen() {
        let response = Response {
            status: reqwest::StatusCode::OK,
            body: r#"{"state": "\u001b[2J\u202e"}"#.to_string(),
            ask_again_after: None,
        };
        #[derive(Debug, serde::Deserialize)]
        struct Answer {
            #[serde(rename = "state")]
            _state: crate::admin::AdminScriptSourceState,
        }
        let error = response.parse::<Answer>().unwrap_err().message;
        assert!(error.contains("[2J"), "{error}");
        assert!(!error.contains(['\u{1b}', '\u{202e}']), "{error:?}");
    }

    #[test]
    fn a_non_2xx_with_no_error_field_still_says_what_happened() {
        let response = Response {
            status: reqwest::StatusCode::BAD_GATEWAY,
            body: "<html>proxy</html>".to_string(),
            ask_again_after: None,
        };
        let error = response.into_success().unwrap_err().message;
        assert!(error.contains("502"), "{error}");
        assert!(error.contains("proxy"), "{error}");
    }
}
