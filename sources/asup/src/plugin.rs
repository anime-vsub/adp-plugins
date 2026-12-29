//! Guest-side glue for building `adp_asup` as a `.adp` wasm plugin.
//!
//! Native tests inject a fake [`api::HttpTransport`]; in wasm the same
//! provider speaks to the app through the SDK's controlled host imports.

use sdk::prelude::*;

use crate::AsupProvider;

struct HostTransport;

impl HttpTransport for HostTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        sdk::host::send(&request)
    }
}

impl Default for AsupProvider {
    fn default() -> Self {
        Self::new(Box::new(HostTransport))
    }
}

register_source!(AsupProvider);
