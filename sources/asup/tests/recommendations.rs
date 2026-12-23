//! Recommendation flow over a fake transport: labels from the post template
//! select feeds, and the merged row excludes the current post.

use std::sync::Arc;

use adp_asup::AsupProvider;
use api::{HttpRequest, HttpResponse, HttpTransport, Result, SourcePlugin};

struct FixtureTransport {
    post: String,
    feed: String,
    requested: std::sync::Mutex<Vec<String>>,
}

impl HttpTransport for FixtureTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        self.requested.lock().unwrap().push(request.url.clone());
        let body = if request.url.contains("/feeds/posts/default") {
            self.feed.clone()
        } else {
            self.post.clone()
        };
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body,
            final_url: request.url,
        })
    }
}

#[test]
fn recommendations_use_related_labels_and_exclude_current() {
    let root = env!("CARGO_MANIFEST_DIR");
    let post = std::fs::read_to_string(format!("{root}/tests/fixtures/post_goblin.html")).unwrap();
    let feed = std::fs::read_to_string(format!("{root}/tests/fixtures/feed.json")).unwrap();
    let transport = Arc::new(FixtureTransport {
        post,
        feed,
        requested: std::sync::Mutex::new(Vec::new()),
    });
    struct Shared(Arc<FixtureTransport>);
    impl HttpTransport for Shared {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
            self.0.send(request)
        }
    }
    let provider = AsupProvider::new(Box::new(Shared(transport.clone())));

    // Pick one of the feed entries as the current series so exclusion is real.
    let current_id = "2026/10/dark-machine-animation-season-1-2026_5";
    let current_url = "https://www.asup.autos/2026/10/dark-machine-animation-season-1-2026_5.html";
    let cards = provider
        .get_recommendations(
            api::MediaRef {
                id: current_id.to_string(),
                url: current_url.to_string(),
            },
            6,
        )
        .expect("recommendations");

    assert!(!cards.is_empty());
    assert!(cards.len() <= 6);
    assert!(cards
        .iter()
        .all(|c| c.id != current_id && c.url != current_url));
    let mut ids: Vec<&str> = cards.iter().map(|c| c.id.as_str()).collect();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), cards.len(), "no duplicates");

    let urls = transport.requested.lock().unwrap();
    // 4 related-label feeds, without the broad "2026"/"anime" labels first.
    assert_eq!(urls.len(), 5, "post fetch + 4 feeds: {urls:?}");
    assert!(urls
        .iter()
        .any(|u| u.contains("/feeds/posts/default/-/fantasy")));
    assert!(urls
        .iter()
        .any(|u| u.contains("/feeds/posts/default/-/nhat-ban")));
    assert!(!urls.iter().any(|u| u.contains("/-/zz-all-")));
}
