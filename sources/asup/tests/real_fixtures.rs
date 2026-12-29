//! End-to-end checks against real responses captured from the source.
//!
//! These are the regression net for the scraper: if the site changes its template
//! or Blogger changes its feed shape, one of these fails while the hand-written
//! unit tests in `src/` keep passing. They need no network, so they run in CI and
//! on a plane.
//!
//! `fixtures/post_goblin.html` is a real series page, `fixtures/feed.json` is the
//! matching `feeds/posts/default` reply for its label.

use std::path::PathBuf;

use adp_asup::blob;
use adp_asup::html;

fn fixture(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

#[test]
fn real_post_yields_episodes_with_dub_and_speed_windows() {
    let page = fixture("post_goblin.html");
    let parsed = blob::parse(&page).expect("post has an [id] payload");

    assert_eq!(
        parsed.groups.len(),
        1,
        "only the Thuyết Minh group survives"
    );
    let group = &parsed.groups[0];
    assert_eq!(group.label, "Thuyết Minh");
    assert_eq!(group.provider.as_deref(), Some("Ani-One"));

    // Episodes 01..06 are playable; 07..12 are placeholders.
    assert_eq!(parsed.playable_count(), 6);
    assert_eq!(
        group.episodes.iter().map(|e| e.index).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5, 6]
    );

    let first = &group.episodes[0].sources[0];
    assert_eq!(first.mode(), api::PlaybackMode::Youtube);
    assert_eq!(first.video_id.as_deref(), Some("P2hfW_eHh7A"));
    assert!(first.dub.is_some(), "episode 1 has a dub track");
}

#[test]
fn real_post_metadata_is_readable() {
    let page = fixture("post_goblin.html");

    let genres = html::meta_block(&page, "theloai").expect("theloai block");
    assert!(genres.contains("Fantasy"), "got {genres}");

    assert_eq!(
        html::meta_block(&page, "quocgia").as_deref(),
        Some("Nhật bản")
    );
    // The template writes `???` for unknown fields; those must not survive.
    assert_eq!(html::meta_block(&page, "time"), None);

    let synopsis = html::meta_block(&page, "noidung").expect("noidung block");
    let cleaned = html::synopsis_from_block(&synopsis);
    assert!(!cleaned.is_empty());
    assert!(
        !cleaned.contains("Anime Thuyết Minh, Hhtm"),
        "keyword tail must be trimmed: {cleaned}"
    );

    // Poster comes from the body and is upgraded from a thumbnail.
    let poster = html::poster_from_content(&page).expect("poster image");
    assert!(
        poster.contains("blogger.googleusercontent.com"),
        "got {poster}"
    );
}

#[test]
fn real_feed_entries_become_cards() {
    let body = fixture("feed.json");
    let cards = parse_cards(&body);
    assert!(!cards.is_empty(), "feed should contain entries");

    let first = &cards[0];
    assert!(!first.title.is_empty());
    assert!(first.url.starts_with("http"));
    assert!(
        !first.titles.is_empty(),
        "language-tagged alternate titles expected: {first:?}"
    );
    assert!(first.poster.is_some(), "poster from entry body");
}

/// Mirrors the private helper in `lib.rs` so the parse is exercised end to end.
fn parse_cards(body: &str) -> Vec<api::MediaCard> {
    let value: serde_json::Value = serde_json::from_str(body).expect("valid json");
    value
        .pointer("/feed/entry")
        .and_then(serde_json::Value::as_array)
        .map(|entries| {
            entries
                .iter()
                .filter_map(|entry| {
                    let title = entry.pointer("/title/$t")?.as_str()?;
                    // The feed's first entry is Blogger's empty admin bootstrap.
                    if title.trim().is_empty() {
                        return None;
                    }
                    let url = entry
                        .get("link")?
                        .as_array()?
                        .iter()
                        .find(|l| l.get("rel").and_then(|r| r.as_str()) == Some("alternate"))?
                        .get("href")?
                        .as_str()?;
                    let content = entry
                        .pointer("/content/$t")
                        .and_then(|c| c.as_str())
                        .unwrap_or_default();
                    Some(html::card_from_feed_entry(title, url, content, None))
                })
                .collect()
        })
        .unwrap_or_default()
}
