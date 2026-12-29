//! Native HTTP transport used by the host application.
//!
//! Deliberately kept out of `api`: plugins only see the
//! [`api::HttpTransport`] trait; guest builds perform requests through the
//! host `adp::http_request` import instead.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use api::{HttpMethod, HttpRequest, HttpResponse, HttpTransport, PluginError, Result};
use reqwest::blocking::Client;
use reqwest::redirect::Policy;

/// Minimum spacing between two outbound requests to the same host. The source
/// rate limits aggressively and a scraper hammering it would get blocked.
const MIN_INTERVAL: Duration = Duration::from_millis(350);
const DEFAULT_TIMEOUT_MS: u64 = 20_000;
const MAX_RETRIES: u32 = 2;

/// UA the source's own gate allows through. The site swaps its player area for a
/// "download our browser" overlay unless the UA matches, but the HTML itself is
/// server-rendered either way. Sending this UA keeps the responses identical to
/// what the official client sees.
pub const APP_USER_AGENT: &str = "Mozilla/5.0 (Linux; Android 13) AppleWebKit/537.36 \
(KHTML, like Gecko) AsupnimerPC/1.0.10";

#[derive(Debug)]
pub struct NativeTransport {
    client: Client,
    last_request: Mutex<Option<Instant>>,
}

impl NativeTransport {
    pub fn new() -> Self {
        let client = Client::builder()
            .user_agent(APP_USER_AGENT)
            .timeout(Duration::from_millis(DEFAULT_TIMEOUT_MS))
            .redirect(Policy::limited(5))
            .build()
            .expect("failed to build HTTP client");
        Self {
            client,
            last_request: Mutex::new(None),
        }
    }

    fn throttle(&self) {
        let mut guard = match self.last_request.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(previous) = *guard {
            let elapsed = previous.elapsed();
            if elapsed < MIN_INTERVAL {
                std::thread::sleep(MIN_INTERVAL - elapsed);
            }
        }
        *guard = Some(Instant::now());
    }
}

impl Default for NativeTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpTransport for NativeTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        let mut attempt = 0;
        loop {
            self.throttle();
            match self.send_once(&request) {
                Ok(response) => return Ok(response),
                Err(error) if error.is_retryable() && attempt < MAX_RETRIES => {
                    attempt += 1;
                    // Exponential backoff: 400ms, then 900ms.
                    std::thread::sleep(Duration::from_millis(400 * u64::from(attempt)));
                }
                Err(error) => return Err(error),
            }
        }
    }
}

impl NativeTransport {
    fn send_once(&self, request: &HttpRequest) -> Result<HttpResponse> {
        let timeout = Duration::from_millis(request.timeout_ms.unwrap_or(DEFAULT_TIMEOUT_MS));

        let method = match request.method {
            HttpMethod::Get => reqwest::Method::GET,
            HttpMethod::Post => reqwest::Method::POST,
            HttpMethod::Head => reqwest::Method::HEAD,
            HttpMethod::Put => reqwest::Method::PUT,
            HttpMethod::Delete => reqwest::Method::DELETE,
            HttpMethod::Patch => reqwest::Method::PATCH,
            HttpMethod::Options => reqwest::Method::OPTIONS,
            HttpMethod::Connect => reqwest::Method::CONNECT,
            HttpMethod::Trace => reqwest::Method::TRACE,
        };
        let mut builder = self.client.request(method, &request.url);
        for (name, value) in &request.headers {
            builder = builder.header(name, value);
        }
        builder = builder.timeout(timeout);

        let response = if let Some(body) = &request.body {
            builder.body(body.clone())
        } else {
            builder
        }
        .send()
        .map_err(|error| {
            if error.is_timeout() {
                PluginError::Timeout(request.url.clone())
            } else {
                PluginError::Network(error.to_string())
            }
        })?;

        let status = response.status();
        let status_code = status.as_u16();
        let final_url = response.url().to_string();
        let headers = response
            .headers()
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|value| (name.as_str().to_string(), value.to_string()))
            })
            .collect();
        let body = response
            .text()
            .map_err(|error| PluginError::Network(error.to_string()))?;

        if !status.is_success() {
            return Err(if status_code == 429 {
                PluginError::RateLimited {
                    retry_after_ms: Some(2_000),
                }
            } else {
                PluginError::HttpStatus {
                    status: status_code,
                    url: request.url.clone(),
                }
            });
        }

        Ok(HttpResponse {
            status: status_code,
            headers,
            body,
            final_url,
        })
    }
}
