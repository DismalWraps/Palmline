// SPDX-License-Identifier: GPL-3.0-or-later
//! The SDK against its mock host.

use super::*;
use crate::mock::MockHost;
use std::cell::Cell;
use std::rc::Rc;

thread_local! {
    static UNLOADED: Cell<u32> = const { Cell::new(0) };
}

unsafe extern "C" fn counter_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
    // SAFETY: passed on as the host gave them.
    unsafe {
        __private::entry(table, this, "counter", "1.2.3", |m| {
            let ticks = Rc::new(Cell::new(0u64));
            let seen = ticks.clone();
            m.on_tick(move |game, tick| {
                seen.set(seen.get() + 1);
                if tick.frame % 10 == 0 {
                    game.info(&format!("frame {}", tick.frame));
                }
            })?;
            m.action("count", "Count", move |game| {
                let n = game.store_get("count").ok().flatten().map_or(0, |b| b[0]) + 1;
                game.store_put("count", &[n]).unwrap();
                game.info(&format!("count {n}, ticks {}", ticks.get()));
            })?;
            m.action("lift", "Lift the player", |game| {
                let me = game.player_ped().unwrap();
                let mut at = game.position(me).unwrap();
                at.z += 5.0;
                game.set_position(me, at).unwrap();
            })?;
            m.on_unload(|host| {
                host.info("unloading");
                UNLOADED.with(|u| u.set(u.get() + 1));
            });
            Ok(())
        })
    }
}

unsafe extern "C" fn panicky_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
    // SAFETY: passed on as the host gave them.
    unsafe {
        __private::entry(table, this, "panicky", "0.1.0", |m| {
            m.action("boom", "Boom", |_| panic!("the action blew up"))?;
            m.on_tick(|game, _| game.info("tick"))?;
            m.on_unload(|_| UNLOADED.with(|u| u.set(u.get() + 100)));
            Ok(())
        })
    }
}

unsafe extern "C" fn declining_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
    // SAFETY: passed on as the host gave them.
    unsafe {
        __private::entry(table, this, "declining", "0.1.0", |m| {
            m.action("never", "Never", |_| {})?;
            Err(Error::Unsupported)
        })
    }
}

unsafe extern "C" fn queue_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
    // SAFETY: passed on as the host gave them.
    unsafe {
        __private::entry(table, this, "queue", "0.1.0", |m| {
            let host = m.host();
            // From another thread: the task runs at the next tick.
            std::thread::spawn(move || {
                host.queue(|game| game.info(&format!("queued, player {:?}", game.player_ped()))).unwrap();
            })
            .join()
            .unwrap();
            Ok(())
        })
    }
}

#[test]
fn a_mod_loads_registers_and_says_who_it_is() {
    let mut host = MockHost::new();
    let info = host.load(counter_mod).unwrap();
    assert_eq!(info.id, "counter");
    assert_eq!(info.version, "1.2.3");
    assert_eq!((info.abi_major, info.abi_minor), (abi::ABI_MAJOR, abi::ABI_MINOR));
    assert_eq!(
        host.actions(),
        vec![("count".to_owned(), "Count".to_owned()), ("lift".to_owned(), "Lift the player".to_owned())]
    );
}

#[test]
fn ticks_actions_and_storage_reach_the_mod() {
    let mut host = MockHost::new();
    host.load(counter_mod).unwrap();
    host.ticks(20, 1.0 / 60.0);
    host.run_action("count").unwrap();
    host.run_action("count").unwrap();
    assert_eq!(host.stored("count"), Some(vec![2]));
    let text = host.log_text();
    assert!(text.contains("frame 10\n") && text.contains("frame 20\n"), "{text}");
    assert!(text.contains("count 2, ticks 20"), "{text}");
}

#[test]
fn game_calls_work_inside_a_callback() {
    let mut host = MockHost::new();
    host.load(counter_mod).unwrap();
    host.place(1, [10.0, 20.0, 30.0]);
    host.run_action("lift").unwrap();
    assert_eq!(host.position(1), Some([10.0, 20.0, 35.0]));
}

#[test]
fn unload_runs_the_handler_once() {
    UNLOADED.with(|u| u.set(0));
    let mut host = MockHost::new();
    host.load(counter_mod).unwrap();
    host.unload();
    host.unload();
    assert_eq!(UNLOADED.with(Cell::get), 1);
    assert!(host.log_text().contains("unloading"));
    assert!(host.run_action("count").is_err());
}

#[test]
fn a_panic_is_caught_reported_and_turns_the_mod_off() {
    UNLOADED.with(|u| u.set(0));
    let mut host = MockHost::new();
    host.load(panicky_mod).unwrap();
    host.tick(0.016);
    host.run_action("boom").unwrap();
    assert!(host.is_disabled());
    let faults = host.faults();
    assert_eq!(faults.len(), 1);
    assert!(faults[0].contains("action boom") && faults[0].contains("the action blew up"), "{faults:?}");
    // Nothing of it runs again, its unload handler included.
    let before = host.logs().len();
    host.ticks(3, 0.016);
    assert_eq!(host.logs().len(), before);
    host.unload();
    assert_eq!(UNLOADED.with(Cell::get), 0);
}

#[test]
fn a_mod_that_declines_leaves_nothing_registered() {
    let mut host = MockHost::new();
    assert!(host.load(declining_mod).is_err());
    assert!(host.actions().is_empty());
    assert!(host.log_text().contains("declining 0.1.0 declined to start"));
}

#[test]
fn a_host_of_another_major_version_is_declined() {
    let mut host = MockHost::new().with_abi(2, 0);
    assert!(host.load(counter_mod).is_err());
}

unsafe extern "C" fn key_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
    // SAFETY: passed on as the host gave them.
    unsafe {
        __private::entry(table, this, "keys", "0.1.0", |m| {
            m.action("key", "Key", |game| game.info(&format!("key {:?}", game.key_down(0x41))))?;
            Ok(())
        })
    }
}

#[test]
fn entries_an_older_host_lacks_give_unsupported() {
    // A table that ends before `key_down`, as a host of an older minor would.
    let mut old = MockHost::new().with_table_size(abi::HOST_V1_0_SIZE - size_of::<usize>());
    old.load(key_mod).unwrap();
    old.press(0x41);
    old.run_action("key").unwrap();
    assert!(old.log_text().contains("key Err(Unsupported)"), "{}", old.log_text());

    let mut new = MockHost::new();
    new.load(key_mod).unwrap();
    new.press(0x41);
    new.run_action("key").unwrap();
    assert!(new.log_text().contains("key Ok(true)"), "{}", new.log_text());
}

unsafe extern "C" fn phone_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
    // SAFETY: passed on as the host gave them.
    unsafe {
        __private::entry(table, this, "phone", "0.1.0", |m| {
            let host = m.host();
            m.action("send", "Send", move |game| {
                game.info(&format!("sent {:?}", host.phone_message("Ana", "Ride?", Some(0x45A6_A00E_796D_D897))));
            })?;
            Ok(())
        })
    }
}

#[test]
fn phone_messages_reach_a_1_1_host_and_a_1_0_host_says_unsupported() {
    let mut new = MockHost::new();
    new.load(phone_mod).unwrap();
    new.run_action("send").unwrap();
    assert!(new.log_text().contains("sent Ok(())"), "{}", new.log_text());
    assert_eq!(new.phone_messages(), vec![("Ana".to_owned(), "Ride?".to_owned(), Some(0x45A6_A00E_796D_D897))]);

    let mut old = MockHost::new().with_table_size(abi::HOST_V1_0_SIZE);
    old.load(phone_mod).unwrap();
    old.run_action("send").unwrap();
    assert!(old.log_text().contains("sent Err(Unsupported)"), "{}", old.log_text());
    assert!(old.phone_messages().is_empty());
}

#[test]
fn a_game_call_outside_the_game_thread_is_refused_by_the_host() {
    unsafe extern "C" fn early_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
        // SAFETY: passed on as the host gave them.
        unsafe {
            __private::entry(table, this, "early", "0.1.0", |m| {
                // The start runs at load time, not on the game thread. A
                // mod cannot get a `Game` here; the SDK's own test lends
                // one to see what the host says.
                let r = Game::lend(m.host(), |game| game.player_ped());
                m.host().info(&format!("at start {r:?}"));
                Ok(())
            })
        }
    }
    let mut host = MockHost::new();
    host.load(early_mod).unwrap();
    assert!(host.log_text().contains("at start Err(WrongThread)"), "{}", host.log_text());
}

#[test]
fn queued_tasks_from_other_threads_run_at_the_next_tick() {
    let mut host = MockHost::new();
    host.load(queue_mod).unwrap();
    assert!(!host.log_text().contains("queued"));
    host.tick(0.016);
    assert!(host.log_text().contains("queued, player Ok(Entity(1))"), "{}", host.log_text());
    host.tick(0.016);
    assert_eq!(host.log_text().matches("queued").count(), 1);
}

#[test]
fn without_the_game_api_game_calls_are_unsupported_and_nothing_panics() {
    unsafe extern "C" fn probe_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
        // SAFETY: passed on as the host gave them.
        unsafe {
            __private::entry(table, this, "probe", "0.1.0", |m| {
                m.action("probe", "Probe", |game| {
                    let r = game.player_ped();
                    game.info(&format!("player {r:?}, api {}", game.game_api()));
                })?;
                Ok(())
            })
        }
    }
    let mut host = MockHost::new().without_game_api();
    host.load(probe_mod).unwrap();
    host.run_action("probe").unwrap();
    assert!(host.log_text().contains("player Err(Unsupported), api false"), "{}", host.log_text());
}

#[test]
fn settings_round_trip_and_large_values_are_fetched_whole() {
    unsafe extern "C" fn settings_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
        // SAFETY: passed on as the host gave them.
        unsafe {
            __private::entry(table, this, "settings", "0.1.0", |m| {
                let host = m.host();
                assert_eq!(host.setting("missing"), Ok(None));
                let long = "x".repeat(5000);
                host.set_setting("long", &long)?;
                assert_eq!(host.setting("long")?.as_deref(), Some(long.as_str()));
                assert_eq!(host.set_setting("Bad Key", "v"), Err(Error::Args));
                assert_eq!(host.store_remove("nothing"), Ok(false));
                host.store_put("blob", &[1, 2, 3])?;
                assert_eq!(host.store_remove("blob"), Ok(true));
                Ok(())
            })
        }
    }
    let mut host = MockHost::new();
    host.set_setting("greeting", "Moin");
    host.load(settings_mod).unwrap();
    assert_eq!(host.setting("long").map(|s| s.len()), Some(5000));
    assert_eq!(host.setting("greeting").as_deref(), Some("Moin"));
}

#[test]
fn commands_unknown_to_the_host_are_unsupported() {
    unsafe extern "C" fn command_mod(table: *const PlmHostV1, this: PlmModHandle) -> *const PlmModV1 {
        // SAFETY: passed on as the host gave them.
        unsafe {
            __private::entry(table, this, "commands", "0.1.0", |m| {
                m.action("call", "Call", |game| {
                    let known: Result<[u64; 2]> = game.call(Command(0xABCD), &[2, 3]);
                    let unknown: Result<[u64; 1]> = game.call(Command(0x1234), &[]);
                    let too_many: Result<[u64; 1]> = game.call(Command(0xABCD), &[0; 33]);
                    game.info(&format!("{known:?} {unknown:?} {too_many:?}"));
                })?;
                Ok(())
            })
        }
    }
    let mut host = MockHost::new();
    host.on_command(0xABCD, |args| vec![args[0] + args[1], args[0] * args[1]]);
    host.load(command_mod).unwrap();
    host.run_action("call").unwrap();
    assert!(host.log_text().contains("Ok([5, 6]) Err(Unsupported) Err(Args)"), "{}", host.log_text());
}

#[test]
fn action_ids_are_checked() {
    assert!(valid_action_id("spawn_vehicle"));
    assert!(valid_action_id("a1"));
    for bad in ["", "Spawn", "spawn-vehicle", "spawn vehicle", &"a".repeat(65)] {
        assert!(!valid_action_id(bad), "{bad:?}");
    }
}

#[test]
fn errors_round_trip_through_their_codes() {
    for e in [Error::Unsupported, Error::WrongThread, Error::Gone, Error::Busy, Error::Args, Error::TooSmall, Error::NotFound] {
        assert_eq!(Error::from_code(e.code()), Some(e));
    }
    assert_eq!(Error::from_code(0), None);
    assert_eq!(Error::from_code(-99), Some(Error::Other(-99)));
    for event in Event::ALL {
        assert_eq!(Event::from_id(event.id()), Some(event));
    }
}

#[test]
fn entities_split_into_slot_and_generation() {
    let e = Entity::from_raw(0x0000_0007_0000_0042);
    assert_eq!((e.slot(), e.generation()), (0x42, 7));
    assert!(Entity::NONE.is_none());
}

#[test]
fn natives_are_found_by_name_and_by_hash() {
    use crate::natives::{self, ALL};
    assert!(ALL.len() > 1800);
    assert!(ALL.iter().all(|n| n.command.0 != 0 && n.signature.contains(n.name)));
    let coords = natives::by_name("get_entity_coords").unwrap();
    assert_eq!(coords, natives::GET_ENTITY_COORDS);
    assert_eq!(coords, natives::entity::GET_ENTITY_COORDS);
    assert_eq!(natives::by_name("ENTITY::GET_ENTITY_COORDS"), Some(coords));
    assert_eq!(natives::by_name("PLAYER::GET_ENTITY_COORDS"), None);
    assert_eq!(natives::by_name("NO_SUCH_COMMAND"), None);
    let named = natives::named(coords).unwrap();
    assert_eq!((named.space, named.name), ("ENTITY", "GET_ENTITY_COORDS"));
    assert!(named.signature.starts_with("Vector3 GET_ENTITY_COORDS("));
}
