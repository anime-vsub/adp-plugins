//! Guest-side glue for building `adp_anime47` as a `.adp` wasm plugin.

use std::sync::Arc;

use sdk::prelude::*;

use crate::auth::WasmAuthEnvironment;
use crate::Anime47Provider;

struct HostTransport;

impl HttpTransport for HostTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        sdk::host::send(&request)
    }
}

impl Default for Anime47Provider {
    fn default() -> Self {
        Self::new(Box::new(HostTransport), Arc::new(WasmAuthEnvironment))
    }
}

register_source!(Anime47Provider);
