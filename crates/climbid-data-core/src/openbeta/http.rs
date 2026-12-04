//! Live `OpenBeta` GraphQL source with retry, backoff and throttling.

use std::thread;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::json;

use super::{Area, AreaSource, OpenBetaError};

pub const DEFAULT_URL: &str = "https://api.openbeta.io/";

/// climbid's `openbeta_export.py` query plus each area's and climb's
/// Mountain Project id (`mp_id`). Responses cached or snapshotted before the
/// ids were added still parse; they just have none.
const QUERY: &str = r"
query AreaTree($uuid: ID!) {
  area(uuid: $uuid) {
    uuid
    areaName
    totalClimbs
    metadata { lat lng mp_id }
    climbs {
      uuid
      name
      grades { yds }
      type { trad sport bouldering tr aid mixed }
      safety
      content { description }
      metadata { leftRightIndex mp_id }
    }
    children { uuid }
  }
}
";

/// How hard to try, and how politely.
#[derive(Debug, Clone, Copy)]
pub struct RetryPolicy {
    /// Total tries per area, including the first.
    pub attempts: u32,
    /// Wait after the first failure; doubles after each further one.
    pub base_backoff: Duration,
    /// Upper bound on any single wait.
    pub max_backoff: Duration,
    /// Minimum gap between the starts of two requests.
    pub throttle: Duration,
    /// Per-request timeout.
    pub timeout: Duration,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        // OpenBeta's API returns intermittent 502/504s and occasionally
        // stalls; six tries with backoff up to 30 s rides those out.
        Self {
            attempts: 6,
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(30),
            throttle: Duration::from_millis(200),
            timeout: Duration::from_secs(60),
        }
    }
}

impl RetryPolicy {
    fn backoff(&self, failures: u32) -> Duration {
        let factor = 2u32.saturating_pow(failures.saturating_sub(1));
        self.base_backoff
            .saturating_mul(factor)
            .min(self.max_backoff)
    }
}

/// Callback run before each retry wait: (uuid, reason, wait).
type RetryHook = Box<dyn FnMut(&str, &str, Duration)>;

pub struct HttpSource {
    client: Client,
    url: String,
    policy: RetryPolicy,
    last_request: Option<Instant>,
    on_retry: RetryHook,
}

#[derive(Deserialize)]
struct Response {
    data: Option<Data>,
    errors: Option<Vec<GraphQlError>>,
}

#[derive(Deserialize)]
struct Data {
    area: Option<Area>,
}

#[derive(Deserialize)]
struct GraphQlError {
    message: String,
}

/// What one attempt produced: done (either way) or worth another try.
enum Attempt {
    Done(Result<Area, OpenBetaError>),
    Retry(String),
}

impl HttpSource {
    /// A source for the public API at [`DEFAULT_URL`].
    ///
    /// # Errors
    /// Returns an error if the HTTP client cannot be built.
    pub fn new(policy: RetryPolicy) -> Result<Self, reqwest::Error> {
        Self::with_url(DEFAULT_URL, policy)
    }

    /// A source for any endpoint speaking the same GraphQL schema.
    ///
    /// # Errors
    /// Returns an error if the HTTP client cannot be built.
    pub fn with_url(url: impl Into<String>, policy: RetryPolicy) -> Result<Self, reqwest::Error> {
        let client = Client::builder()
            .user_agent(concat!("climbid-data/", env!("CARGO_PKG_VERSION")))
            .timeout(policy.timeout)
            .build()?;
        Ok(Self {
            client,
            url: url.into(),
            policy,
            last_request: None,
            on_retry: Box::new(|_, _, _| {}),
        })
    }

    /// Called before each retry wait with (uuid, reason, wait).
    #[must_use]
    pub fn on_retry(mut self, f: impl FnMut(&str, &str, Duration) + 'static) -> Self {
        self.on_retry = Box::new(f);
        self
    }

    fn throttle(&mut self) {
        if let Some(wait) = self
            .last_request
            .and_then(|last| self.policy.throttle.checked_sub(last.elapsed()))
        {
            thread::sleep(wait);
        }
        self.last_request = Some(Instant::now());
    }

    fn attempt(&mut self, uuid: &str) -> Attempt {
        self.throttle();
        let body = json!({ "query": QUERY, "variables": { "uuid": uuid } });
        let resp = match self.client.post(&self.url).json(&body).send() {
            Ok(r) => r,
            // Timeouts, resets, DNS hiccups: all transient from here.
            Err(e) => return Attempt::Retry(e.to_string()),
        };
        let status = resp.status();
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Attempt::Retry(format!("HTTP {status}"));
        }
        if !status.is_success() {
            return Attempt::Done(Err(OpenBetaError::Http {
                uuid: uuid.to_owned(),
                status: status.as_u16(),
            }));
        }
        let parsed: Response = match resp.json() {
            Ok(p) => p,
            Err(e) if e.is_decode() => {
                return Attempt::Done(Err(OpenBetaError::Request {
                    uuid: uuid.to_owned(),
                    source: e,
                }));
            }
            // The body stream broke mid-read: transient.
            Err(e) => return Attempt::Retry(e.to_string()),
        };
        if let Some(errors) = parsed.errors.filter(|e| !e.is_empty()) {
            let message = errors
                .into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
                .join("; ");
            return Attempt::Done(Err(OpenBetaError::GraphQl {
                uuid: uuid.to_owned(),
                message,
            }));
        }
        Attempt::Done(
            parsed
                .data
                .and_then(|d| d.area)
                .ok_or_else(|| OpenBetaError::NotFound(uuid.to_owned())),
        )
    }
}

impl AreaSource for HttpSource {
    fn fetch_area(&mut self, uuid: &str) -> Result<Area, OpenBetaError> {
        let attempts = self.policy.attempts.max(1);
        let mut last = String::new();
        for n in 1..=attempts {
            match self.attempt(uuid) {
                Attempt::Done(result) => return result,
                Attempt::Retry(reason) => last = reason,
            }
            if n < attempts {
                let wait = self.policy.backoff(n);
                (self.on_retry)(uuid, &last, wait);
                thread::sleep(wait);
            }
        }
        Err(OpenBetaError::GaveUp {
            uuid: uuid.to_owned(),
            attempts,
            last,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::openbeta::tests::{area, climb};

    fn fast() -> RetryPolicy {
        RetryPolicy {
            attempts: 3,
            base_backoff: Duration::from_millis(1),
            max_backoff: Duration::from_millis(5),
            throttle: Duration::ZERO,
            timeout: Duration::from_secs(5),
        }
    }

    fn area_body(uuid: &str) -> String {
        json!({ "data": { "area": area(uuid, &["child"], vec![climb("c1")]) } }).to_string()
    }

    #[test]
    fn backoff_doubles_and_caps() {
        let p = RetryPolicy {
            base_backoff: Duration::from_secs(1),
            max_backoff: Duration::from_secs(10),
            ..RetryPolicy::default()
        };
        let waits: Vec<_> = (1..=6).map(|n| p.backoff(n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 10, 10]);
    }

    #[test]
    fn fetches_and_parses_an_area_sending_the_query_and_uuid() {
        let mut server = mockito::Server::new();
        let mock = server
            .mock("POST", "/")
            .match_header("content-type", "application/json")
            .match_body(mockito::Matcher::PartialJson(
                json!({ "variables": { "uuid": "abc" } }),
            ))
            .with_body(area_body("abc"))
            .create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        let a = src.fetch_area("abc").unwrap();
        assert_eq!(a.uuid, "abc");
        assert_eq!(a.children[0].uuid, "child");
        mock.assert();
    }

    #[test]
    fn retries_5xx_then_succeeds() {
        let mut server = mockito::Server::new();
        let flaky = server.mock("POST", "/").with_status(502).expect(2).create();
        let ok = server
            .mock("POST", "/")
            .with_body(area_body("abc"))
            .create();
        let retries = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let log = retries.clone();
        let mut src = HttpSource::with_url(server.url(), fast())
            .unwrap()
            .on_retry(move |_, reason, _| log.borrow_mut().push(reason.to_owned()));

        assert_eq!(src.fetch_area("abc").unwrap().uuid, "abc");
        flaky.assert();
        ok.assert();
        assert_eq!(retries.borrow().len(), 2);
        assert!(
            retries.borrow()[0].contains("502"),
            "{:?}",
            retries.borrow()
        );
    }

    #[test]
    fn retries_429() {
        let mut server = mockito::Server::new();
        let limited = server.mock("POST", "/").with_status(429).expect(1).create();
        let ok = server
            .mock("POST", "/")
            .with_body(area_body("abc"))
            .create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        assert!(src.fetch_area("abc").is_ok());
        limited.assert();
        ok.assert();
    }

    #[test]
    fn gives_up_after_the_configured_attempts() {
        let mut server = mockito::Server::new();
        let down = server.mock("POST", "/").with_status(504).expect(3).create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        let err = src.fetch_area("abc").unwrap_err();
        assert!(
            matches!(&err, OpenBetaError::GaveUp { attempts: 3, last, .. } if last.contains("504")),
            "{err}"
        );
        down.assert();
    }

    #[test]
    fn client_errors_fail_without_retrying() {
        let mut server = mockito::Server::new();
        let bad = server.mock("POST", "/").with_status(400).expect(1).create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        assert!(matches!(
            src.fetch_area("abc"),
            Err(OpenBetaError::Http { status: 400, .. })
        ));
        bad.assert();
    }

    #[test]
    fn graphql_errors_fail_without_retrying() {
        let mut server = mockito::Server::new();
        let m = server
            .mock("POST", "/")
            .with_body(r#"{"errors":[{"message":"bad uuid"},{"message":"also bad"}]}"#)
            .expect(1)
            .create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        let err = src.fetch_area("abc").unwrap_err();
        assert!(
            matches!(&err, OpenBetaError::GraphQl { message, .. } if message == "bad uuid; also bad"),
            "{err}"
        );
        m.assert();
    }

    #[test]
    fn null_area_is_not_found() {
        let mut server = mockito::Server::new();
        server
            .mock("POST", "/")
            .with_body(r#"{"data":{"area":null}}"#)
            .create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        assert!(matches!(
            src.fetch_area("abc"),
            Err(OpenBetaError::NotFound(id)) if id == "abc"
        ));
    }

    #[test]
    fn non_json_success_body_fails_without_retrying() {
        let mut server = mockito::Server::new();
        let m = server
            .mock("POST", "/")
            .with_body("<html>oops</html>")
            .expect(1)
            .create();
        let mut src = HttpSource::with_url(server.url(), fast()).unwrap();
        assert!(matches!(
            src.fetch_area("abc"),
            Err(OpenBetaError::Request { .. })
        ));
        m.assert();
    }

    #[test]
    fn throttle_spaces_out_requests() {
        let mut server = mockito::Server::new();
        server
            .mock("POST", "/")
            .with_body(area_body("abc"))
            .expect(3)
            .create();
        let policy = RetryPolicy {
            throttle: Duration::from_millis(50),
            ..fast()
        };
        let mut src = HttpSource::with_url(server.url(), policy).unwrap();
        let start = Instant::now();
        for _ in 0..3 {
            src.fetch_area("abc").unwrap();
        }
        // Two gaps of at least 50 ms between three requests.
        assert!(
            start.elapsed() >= Duration::from_millis(100),
            "{:?}",
            start.elapsed()
        );
    }
}
