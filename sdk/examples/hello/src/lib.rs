// SPDX-License-Identifier: GPL-3.0-or-later
//! `hello`: the smallest Palmline mod.
//!
//! - logs a line when it starts and when it is unloaded;
//! - `greet` says the `greeting` setting and counts how often, in storage;
//! - `lift` moves the player 5 m up (a game call);
//! - counts in-game frames on the tick.

use std::cell::Cell;
use std::rc::Rc;

use palmline_sdk::{Game, Host};

/// What `greet` says: the `greeting` setting, or "Hello".
fn greeting(host: &Host) -> String {
    host.setting("greeting").ok().flatten().filter(|g| !g.trim().is_empty()).unwrap_or_else(|| "Hello".to_owned())
}

/// How often `greet` ran, kept in storage across starts.
fn greet(game: &mut Game<'_>) {
    let count = game
        .store_get("greet-count")
        .ok()
        .flatten()
        .and_then(|b| <[u8; 4]>::try_from(b.as_slice()).ok())
        .map_or(0, u32::from_le_bytes)
        + 1;
    if let Err(e) = game.store_put("greet-count", &count.to_le_bytes()) {
        game.warn(&format!("could not store the count: {e}"));
    }
    game.info(&format!("{} from Palmline ({count}x)", greeting(game)));
}

fn lift(game: &mut Game<'_>) {
    let moved = game.player_ped().and_then(|me| {
        let mut at = game.position(me)?;
        at.z += 5.0;
        game.set_position(me, at)
    });
    if let Err(e) = moved {
        game.warn(&format!("lift: {e}"));
    }
}

palmline_sdk::register!(id = "hello", |m| {
    m.host().info(&format!("hello {} on Palmline {}", env!("CARGO_PKG_VERSION"), m.host().palmline_version()));
    m.action("greet", "Say hello", greet)?;
    m.action("lift", "Lift the player by 5 m", lift)?;
    let frames = Rc::new(Cell::new(0u64));
    let counted = frames.clone();
    m.on_tick(move |_, _| counted.set(counted.get() + 1))?;
    m.on_unload(move |host| host.info(&format!("hello: bye after {} frames", frames.get())));
    Ok(())
});

#[cfg(test)]
mod tests {
    use palmline_sdk::mock::MockHost;

    fn loaded() -> MockHost {
        let mut host = MockHost::new();
        let info = host.load(crate::palmline_mod_v1).expect("the mod starts");
        assert_eq!(info.id, "hello");
        host
    }

    #[test]
    fn it_registers_the_actions_its_manifest_names() {
        let host = loaded();
        let manifest = include_str!("../mod.toml");
        for (id, label) in host.actions() {
            assert!(manifest.contains(&format!("{id} = \"{label}\"")), "{id} = {label} is not in mod.toml");
        }
        assert_eq!(host.actions().len(), 2);
    }

    #[test]
    fn greet_says_the_setting_and_counts_in_storage() {
        let mut host = loaded();
        host.run_action("greet").unwrap();
        host.set_setting("greeting", "Moin");
        host.run_action("greet").unwrap();
        let log = host.log_text();
        assert!(log.contains("Hello from Palmline (1x)"), "{log}");
        assert!(log.contains("Moin from Palmline (2x)"), "{log}");
        assert_eq!(host.stored("greet-count"), Some(2u32.to_le_bytes().to_vec()));
    }

    #[test]
    fn lift_moves_the_player_up() {
        let mut host = loaded();
        host.place(1, [100.0, -50.0, 12.5]);
        host.run_action("lift").unwrap();
        assert_eq!(host.position(1), Some([100.0, -50.0, 17.5]));
    }

    #[test]
    fn lift_without_a_player_logs_and_does_not_fail() {
        let mut host = loaded();
        host.set_player(0);
        host.run_action("lift").unwrap();
        assert!(host.faults().is_empty());
        assert!(host.log_text().contains("lift: the entity no longer exists"), "{}", host.log_text());
    }

    #[test]
    fn unload_says_how_many_frames_it_saw() {
        let mut host = loaded();
        host.ticks(42, 1.0 / 60.0);
        host.unload();
        assert!(host.log_text().contains("hello: bye after 42 frames"), "{}", host.log_text());
    }
}
