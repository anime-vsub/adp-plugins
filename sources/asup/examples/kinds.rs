//! Manual scan: which stream kinds does the live source actually hand out?
//!
//! `cargo run -p adp_asup --example kinds` — walks the home feed, resolves
//! the first episode of every series and prints the source kinds. Used to check
//! that the native player path has real data behind it, not just YouTube.

use std::collections::BTreeMap;

use adp_asup::AsupProvider;
use api::{MediaRef, SourcePlugin};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let provider = AsupProvider::with_native_transport();
    let home = provider.get_home()?;

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut native_samples = Vec::new();
    let mut total = 0usize;

    'sections: for section in &home.sections {
        for card in section.items.iter().take(6) {
            let detail = match provider.get_update_detail(
                MediaRef {
                    id: card.id.clone(),
                    url: card.url.clone(),
                },
                true,
                true,
            ) {
                Ok(detail) => detail,
                Err(error) => {
                    println!("skip {}: {error}", card.title);
                    continue;
                }
            };
            if detail.groups.is_empty() {
                continue;
            }
            for group in &detail.groups {
                for episode in &group.episodes {
                    for source in &episode.sources {
                        total += 1;
                        let kind = format!("{:?}", source.kind);
                        *counts.entry(kind.clone()).or_default() += 1;
                        if kind != "Youtube" && native_samples.len() < 8 {
                            native_samples.push(format!(
                                "{} | {} ep {} | {:?} | {} | dub={}",
                                card.title,
                                group.label,
                                episode.label,
                                source.kind,
                                source.url,
                                source.dub.is_some()
                            ));
                        }
                    }
                }
            }
            if native_samples.len() >= 8 {
                break 'sections;
            }
        }
    }

    println!("resolved {total} sources");
    for (kind, count) in &counts {
        println!("  {kind}: {count}");
    }
    if native_samples.is_empty() {
        println!("no non-YouTube sources found");
    } else {
        println!("\nnative/embed samples:");
        for sample in native_samples {
            println!("  {sample}");
        }
    }
    Ok(())
}
