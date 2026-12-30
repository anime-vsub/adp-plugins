//! Manual smoke test against the live source.
//!
//! `cargo run -p adp_asup --example smoke` — hits the real site once per
//! step, prints what the UI would render, and fails loudly if the contract
//! breaks. Never part of `cargo test`, because it needs the network.

use adp_asup::AsupProvider;
use api::{MediaRef, PagedRequest, SearchQuery, SourcePlugin, StreamRequest};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let provider = AsupProvider::with_native_transport();
    println!(
        "source: {} v{}",
        adp_asup::SOURCE_ID,
        env!("CARGO_PKG_VERSION")
    );

    println!("\n== home");
    let home = provider.get_home()?;
    for section in &home.sections {
        println!("- {} ({} items)", section.title, section.items.len());
        if let Some(card) = section.items.first() {
            println!(
                "    {}\n    poster={:?}\n    badges={:?} ep={:?}",
                card.title, card.poster, card.badges, card.latest_episode
            );
        }
    }

    println!("\n== search: goblin");
    let page = provider.search(SearchQuery {
        text: "goblin".into(),
        page: PagedRequest {
            page: 1,
            per_page: 10,
        },
        filters: Vec::new(),
    })?;
    println!("{} hits, has_more={}", page.items.len(), page.has_more);
    let target = page.items.first().ok_or("no search result")?.clone();
    println!("first: {}\n  {}", target.title, target.url);

    println!("\n== detail");
    let detail = provider.get_update_detail(
        MediaRef {
            id: target.id.clone(),
            url: target.url.clone(),
        },
        true,
        true,
    )?;
    println!("title: {}", detail.card.title);
    println!("genres: {:?}", detail.genres);
    println!("country: {:?}", detail.country);
    println!("status: {:?}", detail.status);
    println!("playable episodes: {}", detail.playable_episode_count);
    for group in &detail.groups {
        println!(
            "  group {} -> {} episodes",
            group.display_name(),
            group.episodes.len()
        );
    }

    let first_group = detail.groups.first().ok_or("no groups")?;
    if let Some(episode) = first_group.episodes.first() {
        println!("\n== resolve {}", episode.label);
        let resolved = provider.resolve_stream(StreamRequest {
            media: detail.into_ref(),
            season: None,
            group_index: 0,
            episode_index: 0,
        })?;
        println!("mode: {:?}", resolved.source.mode());
        println!("url: {}", resolved.source.url);
        println!("video_id: {:?}", resolved.source.video_id);
        if let Some(dub) = &resolved.source.dub {
            println!(
                "dub: {} (offset {} ms, mute_video={})",
                dub.url, dub.offset_ms, dub.mute_video
            );
        }
        println!("dub fallback: {:?}", resolved.source.dub_fallback_url);
        println!("speed segments: {:?}", resolved.source.hint.speed_segments);
    }

    Ok(())
}
