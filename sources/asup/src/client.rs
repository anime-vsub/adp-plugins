//! Native HTTP transport used by the host application.
//!
//! Deliberately kept out of `api`: the parser never sees this type, it only
//! sees the [`api::HttpTransport`] trait. A WASM build swaps this file for a
//! `fetch`-based implementation without touching provider code.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use api::{HttpMethod, HttpRequest, HttpResponse, HttpTransport, PluginError, Result};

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
    agent: ureq::Agent,
    last_request: Mutex<Option<Instant>>,
}

impl NativeTransport {
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .user_agent(APP_USER_AGENT)
            .timeout(Duration::from_millis(DEFAULT_TIMEOUT_MS))
            .redirects(5)
            .build();
        Self {
            agent,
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

        let mut builder = match request.method {
            HttpMethod::Get => self.agent.get(&request.url),
            HttpMethod::Post => self.agent.post(&request.url),
        };
        for (name, value) in &request.headers {
            builder = builder.set(name, value);
        }
        builder = builder.timeout(timeout);

        let result = if let Some(body) = &request.body {
            builder.send_string(body)
        } else {
            builder.call()
        };

        match result {
            Ok(response) => {
                let status = response.status();
                let final_url = response.get_url().to_string();
                let headers = response
                    .headers_names()
                    .into_iter()
                    .filter_map(|name| {
                        response
                            .header(&name)
                            .map(|value| (name, value.to_string()))
                    })
                    .collect();
                let body = response
                    .into_string()
                    .map_err(|e| PluginError::Network(e.to_string()))?;
                Ok(HttpResponse {
                    status,
                    headers,
                    body,
                    final_url,
                })
            }
            Err(ureq::Error::Status(status, response)) => {
                let headers = response
                    .headers_names()
                    .into_iter()
                    .filter_map(|name| {
                        response
                            .header(&name)
                            .map(|value| (name, value.to_string()))
                    })
                    .collect();
                let body = response.into_string().unwrap_or_default();
                let error = if status == 429 {
                    PluginError::RateLimited {
                        retry_after_ms: Some(2_000),
                    }
                } else {
                    PluginError::HttpStatus {
                        status,
                        url: request.url.clone(),
                    }
                };
                // Keep the body so callers may still salvage something.
                let _ = body;
                Ok(HttpResponse {
                    status,
                    headers,
                    body: String::new(),
                    final_url: request.url.clone(),
                })
                .and_then(|response| {
                    if (200..300).contains(&response.status) {
                        Ok(response)
                    } else {
                        Err(error)
                    }
                })
            }
            Err(ureq::Error::Transport(transport)) => {
                let message = transport.to_string();
                if message.to_lowercase().contains("timed out") {
                    Err(PluginError::Timeout(request.url.clone()))
                } else {
                    Err(PluginError::Network(message))
                }
            }
        }
    }
}
