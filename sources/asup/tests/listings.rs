//! Home components and dynamic listings built from the captured feed fixture.

use std::sync::{Arc, Mutex};

use adp_asup::AsupProvider;
use api::{
    layout, HttpRequest, HttpResponse, HttpTransport, Listing, ListingKind, PagedRequest, Result,
    SourcePlugin,
};

struct FeedTransport {
    feed: String,
    requested: Mutex<Vec<String>>,
}

impl HttpTransport for FeedTransport {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        self.requested.lock().unwrap().push(request.url.clone());
        Ok(HttpResponse {
            status: 200,
            headers: Vec::new(),
            body: self.feed.clone(),
            final_url: request.url,
        })
    }
}

struct Shared(Arc<FeedTransport>);

impl HttpTransport for Shared {
    fn send(&self, request: HttpRequest) -> Result<HttpResponse> {
        self.0.send(request)
    }
}

fn provider() -> (AsupProvider, Arc<FeedTransport>) {
    let feed = std::fs::read_to_string(format!(
        "{}/tests/fixtures/feed.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let transport = Arc::new(FeedTransport {
        feed,
        requested: Mutex::new(Vec::new()),
    });
    (
        AsupProvider::new(Box::new(Shared(transport.clone()))),
        transport,
    )
}

#[test]
fn home_sections_use_scroller_layout_and_rich_cards() {
    let (provider, _) = provider();
    let feed = provider.get_home().expect("home");
    assert!(!feed.sections.is_empty());
    assert!(feed
        .sections
        .iter()
        .all(|section| section.layout.as_deref() == Some(layout::SCROLLER)));
    let first_card = &feed.sections[0].items[0];
    assert!(first_card.source_id.is_some());
    assert!(first_card.id != "series-1");
}

#[test]
fn listings_are_exposed_and_paginated_through_feed() {
    let (provider, transport) = provider();
    let listings = provider.get_listings().expect("listings");
    assert_eq!(listings.len(), 4);
    assert!(listings
        .iter()
        .all(|listing| listing.kind == ListingKind::Default));
    assert_eq!(listings[0].id, "anime-moi");

    let first = provider
        .get_listing(
            Listing {
                id: "anime-moi".into(),
                name: "Anime mới nhất".into(),
                kind: ListingKind::Default,
            },
            PagedRequest {
                page: 2,
                per_page: 10,
            },
        )
        .expect("listing page");
    assert_eq!(first.query, "Anime mới nhất");
    assert!(!first.items.is_empty());
    let urls = transport.requested.lock().unwrap();
    let url = urls.last().expect("feed request");
    assert!(url.contains("/feeds/posts/default/-/anime-moi"));
    assert!(url.contains("max-results=10"));
    assert!(url.contains("start-index=11"));
}
