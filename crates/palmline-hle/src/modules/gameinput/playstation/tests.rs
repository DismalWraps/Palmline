/// A trigger that shakes a few steps under a still finger (a vibrating
/// adaptive trigger) holds its value; a real move, a release and a full
/// press pass.
#[test]
fn a_shaking_trigger_holds_its_value() {
    use super::super::PadState;
    use super::{TriggerHold, hold_band_of};
    let band = hold_band_of(6);
    let mut hold = TriggerHold::default();
    let mut read = |right: u8| {
        let mut state = PadState { right_trigger: f32::from(right) / 255.0 / 0.95, ..PadState::default() };
        hold.apply_with(&mut state, band);
        state.right_trigger
    };
    let at = read(170);
    for shake in [168u8, 172, 166, 174, 171, 169] {
        assert_eq!(read(shake), at, "step {shake}");
    }
    assert!(read(200) > at);
    assert_eq!(read(0), 0.0);
    let back = read(170);
    assert!(back > 0.0);
    assert!(read(255) >= 1.0);
}

/// A DualSense on Bluetooth while driving: R2 held at its end, and the
/// title's resistance, the engine's trigger rumble and the R2 notch push it
/// back under the finger, so the reports swing between 225 and 255 (in
/// report 0x31 and the short 0x01 alike). The title reads a steady full
/// throttle; only letting the trigger back past 80% of its travel leaves full.
#[test]
fn r2_held_full_under_trigger_effects_reads_a_steady_full_throttle() {
    use super::{Sony, TriggerHold, full_press_short_of_end, hold_band_of, parse};
    // Report 0x31 (Bluetooth, full) with R2 at byte 7, and the short 0x01
    // (Bluetooth, before the full report was asked for) with R2 at byte 9.
    let report = |full: bool, r2: u8| {
        let mut r = vec![0u8; 78];
        r[0] = if full { 0x31 } else { 0x01 };
        let (sticks, triggers, buttons) = if full { (2, 6, 9) } else { (1, 8, 5) };
        r[sticks..sticks + 4].copy_from_slice(&[128; 4]);
        r[buttons] = 0x08; // D-pad centred
        r[triggers + 1] = r2;
        r
    };
    let mut hold = TriggerHold::default();
    let mut read = |full: bool, r2: u8| {
        let mut state = parse(Sony::DualSense, &report(full, r2), true).expect("a pad report");
        full_press_short_of_end(&mut state);
        hold.apply_with(&mut state, hold_band_of(6));
        state.right_trigger
    };
    // Pulled to the end first, then the effects push it about.
    assert_eq!(read(true, 255), 1.0);
    let swings = [238u8, 226, 255, 231, 244, 225, 249, 236, 229, 255, 241, 227];
    for (n, &r2) in swings.iter().cycle().take(240).enumerate() {
        assert_eq!(read(n % 7 != 3, r2), 1.0, "report {n}: R2 at {r2}");
    }
    // Let back past 80% of the travel: the pull is passed on again.
    let eased = read(true, 190);
    assert!(eased < 0.8 && eased > 0.7, "{eased}");
    // Up to the effects' range again without reaching the end: no latch.
    assert!(read(true, 235) < 1.0);
    // At the end again: full, and held through the swings.
    assert_eq!(read(true, 252), 1.0);
    assert_eq!(read(true, 226), 1.0);
    assert_eq!(read(false, 0), 0.0);
}

/// A trigger that stops a few percent short of its end reads as fully
/// pressed, and the pull stays proportional below that.
#[test]
fn a_trigger_reads_full_a_little_before_its_end() {
    use super::super::PadState;
    use super::full_press_short_of_end;
    let read = |left: u8, right: u8| {
        let mut state = PadState {
            left_trigger: f32::from(left) / 255.0,
            right_trigger: f32::from(right) / 255.0,
            ..PadState::default()
        };
        full_press_short_of_end(&mut state);
        (state.left_trigger, state.right_trigger)
    };

    // The L2 that stalled the title's prompts (243-249 of 255), and the
    // trigger's own end.
    assert_eq!(read(243, 255), (1.0, 1.0));
    assert_eq!(read(249, 243), (1.0, 1.0));
    // Proportional below the full point, and at rest stays at rest.
    let (short, rest) = read(242, 0);
    assert!(short < 1.0 && (short - 242.0 / 255.0 / 0.95).abs() < 1e-6, "{short}");
    assert_eq!(rest, 0.0);
    let (half, _) = read(121, 0);
    assert!((half - 121.0 / 255.0 / 0.95).abs() < 1e-6, "{half}");
}

/// An effect the title keeps on one trigger leaves the other trigger
/// to `SetRumble`'s level; a trigger with an effect of its own keeps it.
#[test]
fn an_effect_on_one_trigger_leaves_the_other_to_its_level() {
    use super::{Triggers, per_trigger};
    let mut weapon = [0u8; 11];
    weapon[..4].copy_from_slice(&[0x25, 0x44, 0x00, 0x07]);
    let mut level = [0u8; 11];
    level[0] = 0x26;
    level[9] = 40;
    let built = Triggers { left: [0; 11], right: weapon };
    let levels = Triggers { left: level, right: level };
    assert_eq!(per_trigger(built, levels), Triggers { left: level, right: weapon });
    assert_eq!(per_trigger(Triggers::default(), levels), levels, "no effect: the levels");
    assert_eq!(per_trigger(built, Triggers::default()), built, "no level: the effects");
}

#[test]
fn a_playstation_pad_is_found_by_its_device_path() {
    use super::{Sony, in_path};
    let usb = r"\\?\HID#VID_054C&PID_0CE6&MI_03#8&1a2b3c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    let bluetooth = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#9&2b3c4d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    let edge = r"\\?\HID#VID_054C&PID_0DF2#7&aa&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    let ds4 = r"\\?\HID#VID_054C&PID_09CC#7&bb&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    let xbox = r"\\?\HID#VID_045E&PID_0B13&IG_00#7&cc&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    let sony_other = r"\\?\HID#VID_054C&PID_1234#7&dd&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    assert_eq!(in_path(usb), Some(Sony::DualSense));
    assert_eq!(in_path(bluetooth), Some(Sony::DualSense));
    assert_eq!(in_path(edge), Some(Sony::DualSense));
    assert_eq!(in_path(ds4), Some(Sony::DualShock4));
    assert_eq!(in_path(xbox), None);
    assert_eq!(in_path(sony_other), None);
    // Sony headphones share the vendor id: not a pad.
    let headphones = r"\\?\hid#{0000111e-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0d58#a&2&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
    assert_eq!(in_path(headphones), None);
    assert_eq!(in_path("no ids here"), None);
}

use super::*;

#[test]
fn automatic_input_prefers_the_remapper_in_any_slot_and_falls_back_to_hid() {
    let physical = PadState {
        buttons: A,
        ..PadState::default()
    };
    let remapped = PadState {
        buttons: Y,
        ..PadState::default()
    };
    let mut assigned = [None; super::super::PADS];
    let none = [None; super::super::PADS];
    let xinput = [None, None, Some(remapped), None];

    assert_eq!(
        slots(Mode::Auto, none, &mut assigned, || vec![(1, physical)])[0],
        Some(physical)
    );
    assert_eq!(
        slots(Mode::Auto, xinput, &mut assigned, || panic!(
            "HID not needed"
        )),
        xinput
    );
    assert_eq!(
        slots(Mode::Off, none, &mut assigned, || panic!("HID disabled")),
        none
    );
    assert_eq!(
        slots(Mode::Auto, none, &mut assigned, || vec![(2, physical)])[0],
        Some(physical)
    );
}

    /// Each HID pad keeps its slot while it stays connected, a slot an XInput
    /// pad has is never given to one, and a pad that is new takes the lowest
    /// free slot.
    #[test]
    fn native_hid_slots_keep_rumble_owners_when_a_lower_slot_disconnects() {
        let a = PadState { buttons: A, ..PadState::default() };
        let b = PadState { buttons: B, ..PadState::default() };
        let xinput = [true, false, false, false];
        let first = assign_native_slots([None; super::super::PADS], xinput, &[(7, a), (8, b)]);
        assert_eq!(first, [None, Some(7), Some(8), None]);
        let gone = assign_native_slots(first, xinput, &[(8, b)]);
        assert_eq!(gone, [None, None, Some(8), None]);
        let back = assign_native_slots(gone, xinput, &[(8, b), (9, a)]);
        assert_eq!(back, [None, Some(9), Some(8), None]);
        assert_eq!(assign_native_slots(back, xinput, &[(9, a), (8, b)]), back);
        // No XInput pad any more: the HID pads stay where they are.
        assert_eq!(assign_native_slots(back, [false; super::super::PADS], &[(8, b), (9, a)]), back);
    }

    /// XInput took slot 3 from a HID pad: in the same poll that pad moves to
    /// the lowest free slot, and the XInput reading reaches the title as read.
    #[test]
    fn native_xinput_takeover_delivers_the_displaced_hid_button_in_the_same_poll() {
        let pressed = PadState { buttons: A, ..PadState::default() };
        let other = PadState::default();
        let xbox = PadState { buttons: X, left_trigger: 0.5, ..PadState::default() };
        let pads = [(7, other), (8, other), (9, pressed)];
        let mut released = Vec::new();
        let xinput = read_xinput_slots(|slot| (slot == 3).then_some(xbox), |slot| released.push(slot));
        assert_eq!(released, [3]);
        let slots = assign_native_slots([None, Some(7), Some(8), Some(9)], xinput.map(|s| s.is_some()), &pads);
        assert_eq!(slots, [Some(9), Some(7), Some(8), None]);
        let readings: [Option<PadState>; super::super::PADS] = std::array::from_fn(|slot| {
            xinput[slot].or_else(|| slots[slot].and_then(|id| pads.iter().find(|pad| pad.0 == id).map(|pad| pad.1)))
        });
        assert_eq!(readings, [Some(pressed), Some(other), Some(other), Some(xbox)]);
    }

    /// The Xbox side is as before: XInput's readings pass unchanged whatever
    /// PlayStation pads there are, and a HID pad only fills a slot XInput
    /// left empty.
    #[test]
    fn xbox_pads_read_the_same_with_or_without_playstation_pads() {
        let xbox = |buttons| Some(PadState { buttons, right_trigger: 1.0, left_x: -0.25, ..PadState::default() });
        let read = [xbox(A), None, xbox(B), None];
        let sony = PadState { buttons: Y, ..PadState::default() };
        for hid in [Vec::new(), vec![(5, sony)], vec![(5, sony), (6, sony), (7, sony)]] {
            let xinput = read_xinput_slots(|slot| read[slot], |_| {});
            assert_eq!(xinput, read);
            let present = xinput.map(|s| s.is_some());
            let slots = assign_native_slots([None; super::super::PADS], present, &hid);
            let readings: [Option<PadState>; super::super::PADS] = std::array::from_fn(|slot| {
                xinput[slot].or_else(|| slots[slot].and_then(|id| hid.iter().find(|pad| pad.0 == id).map(|pad| pad.1)))
            });
            assert_eq!(readings[0], read[0]);
            assert_eq!(readings[2], read[2]);
            assert_eq!(slots[0], None);
            assert_eq!(slots[2], None);
            let filled = hid.len().min(2);
            assert_eq!(readings.iter().filter(|r| **r == Some(sony)).count(), filled);
            if hid.is_empty() {
                assert_eq!(readings, read);
            }
        }
    }

    /// Pads keep their slot through another pad's reconnect.
    #[test]
    fn native_pads_share_slots_and_keep_their_slot() {
        let sony = |id| (id, PadState::default());
        let initial = assign_native_slots([None; super::super::PADS], [true, false, false, false], &[sony(1), sony(2)]);
        assert_eq!(initial, [None, Some(1), Some(2), None]);
        let reconnected = assign_native_slots(initial, [true, false, false, false], &[sony(2), sony(3)]);
        assert_eq!(reconnected, [None, Some(3), Some(2), None]);
        assert_eq!(
            assign_native_slots(reconnected, [false; super::super::PADS], &[sony(2), sony(3)]),
            reconnected
        );
    }

#[test]
fn a_surviving_hid_pad_keeps_its_slot_through_disconnect_and_reconnect() {
    let a = PadState {
        buttons: A,
        ..PadState::default()
    };
    let b = PadState {
        buttons: B,
        ..PadState::default()
    };
    let x = PadState {
        buttons: X,
        ..PadState::default()
    };
    let xinput = [None, Some(x), None, None];
    let mut assigned = [None; super::super::PADS];
    assert_eq!(
        slots(Mode::Both, xinput, &mut assigned, || vec![(7, a), (8, b)]),
        [Some(a), Some(x), Some(b), None]
    );
    assert_eq!(
        slots(Mode::Both, xinput, &mut assigned, || vec![(8, b)]),
        [None, Some(x), Some(b), None]
    );
    assert_eq!(
        slots(Mode::Both, xinput, &mut assigned, || vec![(8, b), (9, a)]),
        [Some(a), Some(x), Some(b), None]
    );
}

#[test]
fn the_pairing_report_holds_the_address() {
    let mut pairing = [0u8; 20];
    pairing[0] = 0x09;
    pairing[1..7].copy_from_slice(&[1, 2, 3, 4, 5, 6]);
    assert_eq!(mac(&pairing), Some([1, 2, 3, 4, 5, 6]));
    // a pad that answered with nothing cannot be told apart
    assert_eq!(mac(&[0x09; 1]), None);
    assert_eq!(mac(&[0x09, 0, 0, 0, 0, 0, 0]), None);
}

#[test]
fn a_usb_report_reads_as_a_pad() {
    let mut report = [0u8; 64];
    report[0] = 0x01;
    report[1..5].copy_from_slice(&[0, 255, 128, 128]); // left stick: left, down
    report[5] = 255; // L2
    report[8] = 0x20 | 2; // cross, D-pad right
    report[9] = 0x20 | 0x01; // options, L1
    let pad = parse(Sony::DualSense, &report, false).unwrap();
    assert_eq!(pad.buttons, A | RIGHT | MENU | LEFT_SHOULDER);
    assert_eq!(
        (pad.left_x, pad.left_y, pad.left_trigger),
        (-1.0, -1.0, 1.0)
    );
    assert_eq!((pad.right_x, pad.right_y), (0.0, 0.0));
}

#[test]
fn bluetooth_reports_read_one_byte_further_in() {
    let mut report = [0u8; 78];
    report[0] = 0x31;
    report[2..6].copy_from_slice(&[128, 0, 255, 128]); // left up, right right
    report[7] = 255; // R2
    report[9] = 0x80 | 8; // triangle, D-pad centred
    let pad = parse(Sony::DualSense, &report, true).unwrap();
    assert_eq!(pad.buttons, Y);
    assert_eq!(
        (pad.left_y, pad.right_x, pad.right_trigger),
        (1.0, 1.0, 1.0)
    );
    // the same bytes over USB are not a pad report
    assert_eq!(parse(Sony::DualSense, &report, false), None);
}

#[test]
fn the_short_bluetooth_report_reads_too() {
    let mut report = [0u8; 78];
    report[0] = 0x01;
    report[1..5].copy_from_slice(&[128; 4]);
    report[5] = 0x40 | 4; // circle, D-pad down
    report[7] = 0x02; // touchpad click
    report[8] = 128; // L2 halfway
    let pad = parse(Sony::DualSense, &report, true).unwrap();
    assert_eq!(pad.buttons, B | DOWN | VIEW);
    assert!((pad.left_trigger - 0.5).abs() < 0.01);
}

#[test]
fn a_centred_stick_reads_exactly_zero_and_the_ends_reach_one() {
    assert_eq!(stick_axis(128), 0.0);
    assert_eq!((stick_axis(0), stick_axis(255)), (-1.0, 1.0));
    assert_eq!((stick_axis(64), stick_axis(192)), (-0.5, 64.0 / 127.0));
    assert_eq!((stick_axis(127), stick_axis(129)), (-1.0 / 128.0, 1.0 / 127.0));
    // Every byte: inside the range, the exact step from the centre on
    // its side, strictly rising, and of the sign of its side.
    for v in 0..=255u8 {
        let a = stick_axis(v);
        assert!((-1.0..=1.0).contains(&a), "{v}");
        let expected = (f32::from(v) - 128.0) / if v < 128 { 128.0 } else { 127.0 };
        assert_eq!(a, expected, "{v}");
        assert_eq!(a < 0.0, v < 128, "{v}");
        assert_eq!(a > 0.0, v > 128, "{v}");
        if v < 255 {
            assert!(a < stick_axis(v + 1), "{v}");
        }
    }
}

#[test]
fn every_stick_byte_reads_the_same_on_both_sticks_and_transports() {
    // Y is inverted (down on the pad is positive); X is not. Each
    // report form carries the sticks at its own offset.
    for v in 0..=255u8 {
        let a = stick_axis(v);
        let mut usb = vec![0u8; 64];
        usb[0] = 0x01;
        usb[1..5].copy_from_slice(&[v, v, v, v]);
        let mut bt_full = vec![0u8; 78];
        bt_full[0] = 0x31;
        bt_full[2..6].copy_from_slice(&[v, v, v, v]);
        let mut bt_short = vec![0u8; 10];
        bt_short[0] = 0x01;
        bt_short[1..5].copy_from_slice(&[v, v, v, v]);
        let mut ds4_bt = vec![0u8; 547];
        ds4_bt[0] = 0x11;
        ds4_bt[3..7].copy_from_slice(&[v, v, v, v]);
        let pads = [
            parse(Sony::DualSense, &usb, false),
            parse(Sony::DualSense, &bt_full, true),
            parse(Sony::DualSense, &bt_short, true),
            parse(Sony::DualShock4, &usb, false),
            parse(Sony::DualShock4, &bt_short, true),
            parse(Sony::DualShock4, &ds4_bt, true),
        ];
        for pad in pads {
            let pad = pad.unwrap();
            assert_eq!((pad.left_x, pad.right_x), (a, a), "{v}");
            assert_eq!((pad.left_y, pad.right_y), (-a, -a), "{v}");
        }
    }
    // Both sticks independently: left at rest, right at its ends.
    let mut usb = vec![0u8; 64];
    usb[0] = 0x01;
    usb[1..5].copy_from_slice(&[128, 128, 0, 255]);
    let pad = parse(Sony::DualSense, &usb, false).unwrap();
    assert_eq!((pad.left_x, pad.left_y, pad.right_x, pad.right_y), (0.0, 0.0, -1.0, -1.0));
}

// Ported from VIscosity's hid.rs tests (commit d8db7a0), adapted to
// this reader: sticks centre at 128 here, which reads as exactly 0.

/// A DualSense USB report: sticks, triggers, counter, three button
/// bytes, the rest zero.
fn dualsense_usb(sticks: [u8; 4], triggers: [u8; 2], buttons: [u8; 3]) -> Vec<u8> {
    let mut r = vec![0u8; 64];
    r[0] = 0x01;
    r[1..5].copy_from_slice(&sticks);
    r[5..7].copy_from_slice(&triggers);
    r[8..11].copy_from_slice(&buttons);
    r
}

fn at_rest(v: f32) -> bool {
    v == 0.0
}

#[test]
fn a_dualsense_on_usb_reads_as_a_console_pad() {
    // Cross, R1, Options, D-pad down-left; left stick fully up and
    // left, right stick at rest, L2 full.
    let r = dualsense_usb([0, 0, 128, 128], [255, 0], [0x20 | 5, 0x02 | 0x20, 0]);
    let pad = parse(Sony::DualSense, &r, false).unwrap();
    assert_eq!(pad.buttons, A | RIGHT_SHOULDER | MENU | DOWN | LEFT);
    assert_eq!((pad.left_x, pad.left_y), (-1.0, 1.0));
    assert!(at_rest(pad.right_x) && at_rest(pad.right_y));
    assert_eq!((pad.left_trigger, pad.right_trigger), (1.0, 0.0));
}

#[test]
fn a_dualsense_on_bluetooth_reads_in_both_report_forms() {
    // The full report: the USB layout one byte later.
    let usb = dualsense_usb([255, 255, 0, 255], [0, 128], [0x80 | 8, 0x40, 0x02]);
    let mut full = vec![0x31, 0x00];
    full.extend(&usb[1..]);
    full.resize(78, 0);
    let pad = parse(Sony::DualSense, &full, true).unwrap();
    assert_eq!(pad, parse(Sony::DualSense, &usb, false).unwrap());
    assert_eq!(pad.buttons, Y | LEFT_STICK | VIEW);
    assert_eq!(
        (pad.left_x, pad.left_y, pad.right_x, pad.right_y),
        (1.0, -1.0, -1.0, -1.0)
    );
    // The short report before the full ones are asked for: buttons
    // before triggers.
    let short = [0x01, 128, 128, 128, 128, 0x10, 0x01, 0, 0, 255];
    let pad = parse(Sony::DualSense, &short, true).unwrap();
    assert_eq!(pad.buttons, X | UP | LEFT_SHOULDER);
    assert_eq!(pad.right_trigger, 1.0);
}

#[test]
fn a_dualshock_4_reads_on_usb_and_bluetooth() {
    let mut usb = vec![0u8; 64];
    usb[0] = 0x01;
    usb[1..5].copy_from_slice(&[128, 128, 255, 0]);
    usb[5] = 0x40 | 2; // circle, D-pad right
    usb[6] = 0x10 | 0x80; // share, R3
    usb[7] = 0x02; // touchpad click
    usb[8] = 0;
    usb[9] = 255;
    let pad = parse(Sony::DualShock4, &usb, false).unwrap();
    assert_eq!(pad.buttons, B | RIGHT | VIEW | RIGHT_STICK);
    assert_eq!(
        (pad.right_x, pad.right_y, pad.right_trigger),
        (1.0, 1.0, 1.0)
    );
    assert!(at_rest(pad.left_x) && at_rest(pad.left_y) && pad.left_trigger == 0.0);
    // The same 0x01 report on Bluetooth, before the full ones: the 10
    // bytes the pad sends then.
    assert_eq!(parse(Sony::DualShock4, &usb[..10], true), Some(pad));
    // The full Bluetooth report: two bytes further in.
    let mut bt = vec![0x11, 0xC0, 0x00];
    bt.extend(&usb[1..]);
    bt.resize(547, 0);
    assert_eq!(parse(Sony::DualShock4, &bt, true), Some(pad));
    // Reports that are not input state, or too short.
    assert_eq!(parse(Sony::DualShock4, &[0x05, 0, 0], false), None);
    assert_eq!(parse(Sony::DualShock4, &usb[..9], false), None);
    assert_eq!(parse(Sony::DualSense, &[], false), None);
    // A DualShock 4 report is not a DualSense's, nor the other way.
    assert_eq!(parse(Sony::DualSense, &bt, true), None);
    assert_eq!(parse(Sony::DualShock4, &[0x31; 78], true), None);
}

#[test]
fn the_adapter_without_a_pad_reads_as_no_pad() {
    let mut report = [0u8; 64];
    report[0] = 0x01;
    assert!(!dongle_empty(&report));
    report[31] = 0x04;
    assert!(dongle_empty(&report));
    // only the 64-byte USB report says so
    assert!(!dongle_empty(&report[..32]));
}

#[test]
fn a_bluetooth_serial_number_holds_the_address_last_byte_first() {
    let pairing = Some([0x56, 0x34, 0x12, 0xEF, 0xCD, 0xAB]);
    assert_eq!(serial_mac("abcdef123456"), pairing);
    assert_eq!(serial_mac("AB:CD:EF:12:34:56"), pairing);
    assert_eq!(serial_mac("ab-cd-ef-12-34-56"), pairing);
    assert_eq!(serial_mac("000000000000"), None);
    assert_eq!(serial_mac("abcdef12345"), None);
    assert_eq!(serial_mac("abcdef1234567"), None);
    assert_eq!(serial_mac("Wireless Controller"), None);
    assert_eq!(serial_mac(""), None);
}

#[test]
fn the_crc_is_ieee_crc_32() {
    assert_eq!(crc32(&[b"1234", b"56789"]), 0xCBF4_3926);
}

#[test]
fn rumble_reports_put_the_motors_where_sony_reads_them() {
    let r = rumble_report(Sony::DualSense, false, 48, 0xFF00, 0x8000, Triggers::default());
    assert_eq!(r.len(), 48);
    assert_eq!(&r[..5], &[0x02, 0x03, 0x00, 0x80, 0xFF]);
    let r = rumble_report(Sony::DualShock4, false, 32, 0x1000, 0x2000, Triggers::default());
    assert_eq!(r.len(), 32);
    assert_eq!(&r[..6], &[0x05, 0x01, 0x00, 0x00, 0x20, 0x10]);
    // Over Bluetooth the CRC ends the 78-byte report however long the
    // write is.
    for pad in [Sony::DualSense, Sony::DualShock4] {
        for length in [78, 547] {
            let r = rumble_report(pad, true, length, 0xFFFF, 0, Triggers::default());
            assert_eq!(r.len(), length);
            let crc = crc32(&[&[0xA2], &r[..74]]);
            assert_eq!(&r[74..78], &crc.to_le_bytes());
            assert!(r[78..].iter().all(|&b| b == 0));
        }
    }
    let r = rumble_report(Sony::DualSense, true, 547, 0xFFFF, 0, Triggers::default());
    assert_eq!(&r[..7], &[0x31, 0x00, 0x10, 0x03, 0x00, 0x00, 0xFF]);
    let r = rumble_report(Sony::DualShock4, true, 547, 0xFFFF, 0, Triggers::default());
    assert_eq!(&r[..8], &[0x11, 0xC0, 0x00, 0x01, 0x00, 0x00, 0x00, 0xFF]);
}

#[test]
fn dualsense_reports_carry_trigger_effects() {
    let triggers = Triggers {
        right: [0x06, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        left: [0x03, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20],
    };
    let r = rumble_report(Sony::DualSense, false, 48, 0, 0, triggers);
    assert_eq!(r[1], 0x03 | 0x04 | 0x08);
    assert_eq!(&r[11..22], &triggers.right);
    assert_eq!(&r[22..33], &triggers.left);

    // Bluetooth moves the shared part three bytes in, so the effects do
    // too.
    let r = rumble_report(Sony::DualSense, true, 547, 0, 0, triggers);
    assert_eq!(r[3], 0x03 | 0x04 | 0x08);
    assert_eq!(&r[13..24], &triggers.right);
    assert_eq!(&r[24..35], &triggers.left);

    // The DualShock 4 has no adaptive triggers; only the motors.
    let r = rumble_report(Sony::DualShock4, false, 32, 0, 0, triggers);
    assert_eq!(r[1], 0x01);
    assert!(r[2..].iter().all(|&b| b == 0));
}

#[test]
fn trigger_levels_use_the_vibration_form_and_release_cleanly() {
    let eff = vibration(1.0);
    assert_eq!(eff[0], 0x26);
    assert_eq!(&eff[1..3], &[0xFF, 0x03]);
    assert_eq!(&eff[3..7], &[0xFF, 0xFF, 0xFF, 0x3F]);
    assert_eq!(eff[9], 80);
    assert_eq!(vibration(0.0), [0u8; 11]);

    let active = Triggers {
        left: eff,
        right: [0u8; 11],
    };
    let released = resolve_trigger_transition(active, Triggers::default());
    assert_eq!(released.left, effect_off());
    assert_eq!(released.right, [0u8; 11]);
}

#[test]
fn title_presets_encode_multi_position_and_lightbar() {
    let pistol = title_presets::resistance([1, 1, 1, 1, 1, 1, 1, 1, 2, 1]);
    assert_eq!(pistol[0], 0x21);
    assert_eq!(&pistol[1..3], &[0xFF, 0x03]);
    // Zone 8 has strength 2 (encoded 1), others have strength 1 (encoded 0).
    let packed = u32::from_le_bytes(pistol[3..7].try_into().unwrap());
    assert_eq!((packed >> (3 * 8)) & 0x7, 1);
    assert_eq!((packed >> (3 * 7)) & 0x7, 0);

    let brake = title_presets::resistance(title_presets::VEH_BRAKE_HEAVY);
    assert_eq!(brake[0], 0x21);
    // Zones 0..=2 disabled (0), zones 3..=9 enabled -> 0b11_1111_1000 = 0x03F8.
    assert_eq!(&brake[1..3], &[0xF8, 0x03]);

    let usb = rumble_report_with_lightbar(
        Sony::DualSense,
        false,
        48,
        0,
        0,
        Triggers::default(),
        Some(title_presets::LIGHTBAR_MAGENTA),
    );
    assert_eq!(usb[2] & 0x04, 0x04);
    assert_eq!(&usb[45..48], &[0xF3, 0x30, 0xD9]);

    let bt = rumble_report_with_lightbar(
        Sony::DualSense,
        true,
        547,
        0,
        0,
        Triggers::default(),
        Some(title_presets::LIGHTBAR_RED),
    );
    assert_eq!(bt[4] & 0x04, 0x04);
    assert_eq!(&bt[47..50], &[0xFF, 0x00, 0x00]);
}

#[test]
fn dualshock4_lightbar_report_sets_rgb_over_usb_and_bluetooth_and_resets_on_exit() {
    // USB report 0x05: flags at [1] (0x01 rumble | 0x02 LED = 0x03), RGB at [6..9].
    let usb = rumble_report_with_lightbar(
        Sony::DualShock4,
        false,
        32,
        0x8000,
        0x4000,
        Triggers::default(),
        Some(title_presets::LIGHTBAR_MAGENTA),
    );
    assert_eq!(usb[0], 0x05);
    assert_eq!(usb[1], 0x03);
    assert_eq!((usb[4], usb[5]), (0x40, 0x80));
    assert_eq!(&usb[6..9], &title_presets::LIGHTBAR_MAGENTA);

    // Bluetooth report 0x11: flags at [3] (0x03), RGB at [8..11], valid CRC-32 at [74..78].
    let bt = rumble_report_with_lightbar(
        Sony::DualShock4,
        true,
        547,
        0x2000,
        0x1000,
        Triggers::default(),
        Some(title_presets::LIGHTBAR_RED),
    );
    assert_eq!(bt[0], 0x11);
    assert_eq!(bt[1], 0xC0);
    assert_eq!(bt[3], 0x03);
    assert_eq!((bt[6], bt[7]), (0x10, 0x20));
    assert_eq!(&bt[8..11], &title_presets::LIGHTBAR_RED);
    let crc = crc32(&[&[0xA2], &bt[..74]]);
    assert_eq!(&bt[74..78], &crc.to_le_bytes());

    // Exit release with reset_lightbar = true restores default PlayStation blue.
    let reset_usb = release_report(Sony::DualShock4, false, 32, true);
    assert_eq!(reset_usb[1], 0x03);
    assert_eq!((reset_usb[4], reset_usb[5]), (0, 0));
    assert_eq!(&reset_usb[6..9], &LIGHTBAR_DEFAULT);

    // Without a lightbar colour, LED flag stays clear (0x01).
    let no_led = rumble_report(Sony::DualShock4, false, 32, 0x8000, 0, Triggers::default());
    assert_eq!(no_led[1], 0x01);
    assert_eq!(&no_led[6..9], &[0, 0, 0]);
}

#[test]
fn sony_pads_are_known_by_vendor_and_product() {
    assert_eq!(Sony::of(0x054C, 0x0CE6), Some(Sony::DualSense));
    assert_eq!(Sony::of(0x054C, 0x0DF2), Some(Sony::DualSense));
    assert_eq!(Sony::of(0x054C, 0x05C4), Some(Sony::DualShock4));
    assert_eq!(Sony::of(0x054C, 0x09CC), Some(Sony::DualShock4));
    assert_eq!(Sony::of(0x054C, 0x0BA0), Some(Sony::DualShock4));
    assert_eq!(Sony::of(0x054C, 0x0268), None); // DualShock 3
    assert_eq!(Sony::of(0x045E, 0x0B12), None);
}

#[test]
fn env_parsers_trim_cmd_trailing_spaces() {
    // Windows cmd `set VAR=0 && ...` leaves a trailing space on the value.
    assert_eq!(parse_trigger_setting(None), TriggerSetting::Auto);
    assert_eq!(parse_trigger_setting(Some("")), TriggerSetting::Auto);
    assert_eq!(parse_trigger_setting(Some("   ")), TriggerSetting::Auto);
    assert_eq!(parse_trigger_setting(Some("0")), TriggerSetting::Off);
    assert_eq!(parse_trigger_setting(Some("0 ")), TriggerSetting::Off);
    assert_eq!(parse_trigger_setting(Some(" off ")), TriggerSetting::Off);
    assert_eq!(parse_trigger_setting(Some("FALSE")), TriggerSetting::Off);
    assert_eq!(parse_trigger_setting(Some("1 ")), TriggerSetting::ForceOn);
    assert_eq!(parse_trigger_setting(Some(" true ")), TriggerSetting::ForceOn);
    assert_eq!(parse_trigger_setting(Some("2 ")), TriggerSetting::Test);
    assert_eq!(parse_trigger_setting(Some(" 3 ")), TriggerSetting::Demo);

    assert_eq!(parse_dualsense_mode(None), Mode::Auto);
    assert_eq!(parse_dualsense_mode(Some("0 ")), Mode::Off);
    assert_eq!(parse_dualsense_mode(Some(" off ")), Mode::Off);
    assert_eq!(parse_dualsense_mode(Some("1 ")), Mode::Both);

    assert!(parse_flag(Some("1")));
    assert!(parse_flag(Some("1 ")));
    assert!(parse_flag(Some(" true ")));
    assert!(!parse_flag(Some("0 ")));
    assert!(!parse_flag(None));

    assert_eq!(parse_trigger_rumble(Some("wall")), TriggerRumble::Wall);
    assert_eq!(parse_trigger_rumble(Some("wall ")), TriggerRumble::Wall);
    assert_eq!(parse_trigger_rumble(Some(" WALL ")), TriggerRumble::Wall);
    assert_eq!(parse_trigger_rumble(Some("0 ")), TriggerRumble::Off);
    assert_eq!(parse_trigger_rumble(Some("off")), TriggerRumble::Off);
    assert_eq!(parse_trigger_rumble(Some("1")), TriggerRumble::Vibrate);
    assert_eq!(parse_trigger_rumble(None), TriggerRumble::Vibrate);

    let wall = vibration_for_mode(1.0, TriggerRumble::Wall);
    assert_eq!(wall[0], 0x21);
    assert_eq!(wall[9], 0);
    assert_eq!(vibration_for_mode(1.0, TriggerRumble::Off), [0u8; 11]);
    let vib = vibration_for_mode(1.0, TriggerRumble::Vibrate);
    assert_eq!(vib[0], 0x26);
    assert_eq!(vib[9], 80);
}

#[test]
fn exit_release_report_releases_both_triggers_and_stops_motors() {
    let usb = release_report(Sony::DualSense, false, 48, false);
    assert_eq!(usb[0], 0x02);
    assert_eq!(usb[1], 0x03 | 0x04 | 0x08);
    assert_eq!(usb[2] & 0x04, 0); // lightbar untouched
    assert_eq!((usb[3], usb[4]), (0, 0)); // motors off
    assert_eq!(&usb[11..22], &effect_off()); // R2 off (0x05)
    assert_eq!(&usb[22..33], &effect_off()); // L2 off (0x05)

    let bt = release_report(Sony::DualSense, true, 547, true);
    assert_eq!(bt[0], 0x31);
    assert_eq!(bt[3], 0x03 | 0x04 | 0x08);
    assert_eq!(bt[4] & 0x04, 0x04); // lightbar reset requested
    assert_eq!((bt[5], bt[6]), (0, 0));
    assert_eq!(&bt[13..24], &effect_off());
    assert_eq!(&bt[24..35], &effect_off());
    assert_eq!(&bt[47..50], &LIGHTBAR_DEFAULT);
    let crc = crc32(&[&[0xA2], &bt[..74]]);
    assert_eq!(&bt[74..78], &crc.to_le_bytes());

    let ds4 = release_report(Sony::DualShock4, false, 32, false);
    assert_eq!(&ds4[..6], &[0x05, 0x01, 0x00, 0x00, 0x00, 0x00]);
}

#[cfg(windows)]
fn pads() -> Vec<(u64, PadState)> {
    let mut out = Vec::new();
    pads_into(&mut out);
    out
}

/// With a pad connected: sends the fixed test effect (feedback on the
/// right trigger, a weapon stop on the left) for a few seconds. A pad that
/// takes it is easy to tell from one that does not.
#[cfg(windows)]
#[test]
#[ignore = "needs a pad: cargo test -p palmline-hle connected_playstation_triggers -- --ignored --nocapture"]
fn connected_playstation_triggers() {
    use std::time::{Duration, Instant};
        // `trigger_setting` caches `PALMLINE_DS_TRIGGERS` in a `LazyLock` for the
        // whole process, so the `2` this test needs would stay `Test` for every
        // later test of the binary: they scale their effects (7) and get the
        // fixed test effect instead (255) (#3502). Run in a process of its own,
        // as the descriptor tests of `palmline-gpu` do.
        const CHILD: &str = "PALMLINE_TEST_DS_TRIGGERS_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let out =
                std::process::Command::new(std::env::current_exe().expect("this test binary"))
                    .args([
                        "--exact",
                        "modules::gameinput::playstation::tests::connected_playstation_triggers",
                        "--ignored",
                        "--test-threads=1",
                    ])
                    .env(CHILD, "1")
                    .output()
                    .expect("the test binary started again");
            let said = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            // One test run: a name that matches none passes with 0.
            assert!(out.status.success() && said.contains("1 passed;"), "{said}");
            return;
        }
        // SAFETY: this test has the process to itself; no other thread reads the environment.
    unsafe { std::env::set_var("PALMLINE_DS_TRIGGERS", "2") };
    let found = Instant::now();
    while pads().is_empty() && found.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("sending the fixed trigger effect for 8 seconds");
    std::thread::sleep(Duration::from_secs(8));
}

#[test]
fn zero_strength_vibration_releases_trigger_off() {
    // #875: mode 0x26 with strength 0 must emit effect_off (0x05), not an
    // all-zones-enabled payload with force=0 (which DualSense latches stiff).
    let zero_vib = super::super::ps5_trigger::encode(super::super::ps5_trigger::Trigger::Vibration {
        position: 0,
        amplitude: 0,
        frequency: 40,
    });
    assert_eq!(zero_vib, effect_off());
    // Sub-threshold scalar rumble rounding to force=0 must not emit mode 0x26/0x21.
    assert_eq!(vibration_for_mode(0.05, TriggerRumble::Vibrate), [0u8; 11]);
    assert_eq!(vibration_for_mode(0.05, TriggerRumble::Wall), [0u8; 11]);
    let active = Triggers {
        left: [0; 11],
        right: vibration(0.5),
    };
    let released = resolve_trigger_transition(active, Triggers::default());
    assert_eq!(released.right, effect_off());
}

#[test]
fn lightbar_color_parser_supports_off_and_named_presets() {
    assert_eq!(parse_lightbar_color("off"), Some([0, 0, 0]));
    assert_eq!(parse_lightbar_color(" OFF "), Some([0, 0, 0]));
    assert_eq!(parse_lightbar_color("blue"), Some(LIGHTBAR_DEFAULT));
    assert_eq!(parse_lightbar_color("#FF0080"), Some([0xFF, 0x00, 0x80]));
    assert_eq!(parse_lightbar_color("red "), Some(title_presets::LIGHTBAR_RED));
    assert_eq!(parse_lightbar_color("invalid"), None);
}

    /// Six bytes that are not six hex digits are no colour: a character of
    /// more than one byte is not cut in two, and no sign is read as a digit.
    #[test]
    fn lightbar_color_parser_takes_six_hex_digits_only() {
        assert_eq!(parse_lightbar_color("0a1B2c"), Some([0x0A, 0x1B, 0x2C]));
        for other in [
            "€€",
            "#a\u{e9}bcd",
            "\u{200b}fff",
            "+1+2+3",
            "#+f+f+f",
            "12345",
            "1234567",
            "#",
        ] {
            assert_eq!(parse_lightbar_color(other), None, "{other:?}");
        }
    }

static STATE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn live_lightbar_override_updates_and_returns_to_dynamic() {
    let _guard = STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            *LIVE_LIGHTBAR
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            *TITLE_LIGHTBAR
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }
    let _reset = Reset;

    set_live_lightbar(Some("off"));
    assert_eq!(lightbar(), Some([0, 0, 0]));
    set_live_lightbar(Some("magenta"));
    assert_eq!(lightbar(), Some(title_presets::LIGHTBAR_MAGENTA));
    set_live_lightbar(Some("blue"));
    assert_eq!(lightbar(), Some(LIGHTBAR_DEFAULT));
    set_live_lightbar(Some("dynamic"));
    assert_eq!(lightbar(), Some(LIGHTBAR_DEFAULT));
    *TITLE_LIGHTBAR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(title_presets::LIGHTBAR_RED);
    assert_eq!(lightbar(), Some(title_presets::LIGHTBAR_RED));
}

#[cfg(windows)]
#[test]
fn live_trigger_intensity_scales_and_releases_active_effects() {
    use std::sync::atomic::Ordering;

    let _guard = STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LIVE_TRIGGER_INTENSITY.store(0xFF, Ordering::Release);
            RELEASING.store(false, Ordering::Release);
            CONNECTED_NOW.store(false, Ordering::Release);
            sync_active_hooks();
            clear_effects();
        }
    }
    let _reset = Reset;

    CONNECTED_NOW.store(true, Ordering::Release);
    let weapon = super::super::ps5_trigger::encode(super::super::ps5_trigger::Trigger::Weapon {
        start: 2,
        end: 6,
        strength: 8,
    });
    *HOOKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Triggers {
        left: [0; 11],
        right: weapon,
    };

    set_live_trigger_intensity("strong");
    assert_eq!(triggers().right[3], 7);
    set_live_trigger_intensity("medium");
    assert_eq!(triggers().right[3], 4);
    set_live_trigger_intensity("weak");
    assert_eq!(triggers().right[3], 2);
    set_live_trigger_intensity("off");
    assert_eq!(triggers(), Triggers::default());
    assert_eq!(
        resolve_trigger_transition(Triggers { left: [0; 11], right: weapon }, triggers()).right,
        effect_off()
    );
    // Switching back to strong restores the original full-strength effect immediately.
    set_live_trigger_intensity("strong");
    assert_eq!(triggers().right, weapon);
}

#[cfg(windows)]
#[test]
fn shutdown_is_idempotent_uninitialized_and_through_disconnect_with_active_trigger() {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    let _guard = STATE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            RELEASING.store(false, Ordering::Release);
            CONNECTED_NOW.store(false, Ordering::Release);
            sync_active_hooks();
            clear_effects();
            super::super::haptics::reset_for_test();
        }
    }
    let _reset = Reset;

    // 1. Repeated shutdown when the PS5 backend was never initialized:
    //    idempotent, returns false, and never spawns the haptics thread.
    super::super::shutdown();
    super::super::shutdown();
    assert!(!super::super::stop_playstation_rumble());
    assert!(!super::super::haptics::player_started_for_test());
    assert_eq!(triggers(), Triggers::default());

    // Reset releasing flag for the active-trigger disconnect & shutdown scenarios.
    RELEASING.store(false, Ordering::Release);
    super::super::haptics::reset_for_test();

    // 2. Pad connects (partial init: state = None) while an adaptive trigger
    //    and dynamic lightbar are active, then disconnects mid-effect.
    let weapon = super::super::ps5_trigger::encode(super::super::ps5_trigger::Trigger::Weapon {
        start: 2,
        end: 6,
        strength: 8,
    });
    let active = Triggers {
        left: [0; 11],
        right: weapon,
    };
    host::insert_test_pad(9001, true);
    *HOOKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = active;
    *TITLE_LIGHTBAR
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) =
        Some(title_presets::LIGHTBAR_RED);
    assert_eq!(triggers(), active);
    assert_eq!(lightbar(), Some(title_presets::LIGHTBAR_RED));

    host::on_pad_disconnected(9001);
    assert!(!CONNECTED_NOW.load(Ordering::Acquire));
    assert_eq!(triggers(), Triggers::default());
    assert_eq!(lightbar(), None);
    // Any active trigger transitions cleanly to DualSense mode 0x05 (off).
    let transition = resolve_trigger_transition(active, triggers());
    assert_eq!(transition.right, effect_off());

    // Repeated shutdown after disconnect must remain a fast no-op.
    super::super::shutdown();
    super::super::shutdown();
    assert!(!super::super::stop_playstation_rumble());

    // 3. Concurrent disconnect during shutdown while a trigger is active
    //    (e.g. host_gpu_failed + PadReleaseGuard unwinding simultaneously):
    //    first shutdown wakes promptly on disconnect, second is a no-op.
    RELEASING.store(false, Ordering::Release);
    super::super::haptics::reset_for_test();
    host::insert_test_pad(9002, true);
    *HOOKED
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = active;
    let disconnector = std::thread::spawn(|| {
            let limit = Instant::now() + Duration::from_secs(60);
            while !host::test_pad_stopped(9002) {
                assert!(Instant::now() < limit, "shutdown never stopped the pad");
                std::thread::sleep(Duration::from_millis(1));
            }
        let rel = release_report(Sony::DualSense, false, 48, true);
        assert_eq!(&rel[11..22], &effect_off());
        assert_eq!(&rel[22..33], &effect_off());
        host::on_pad_disconnected(9002);
    });
        // Long enough that a busy machine can't be taken for a wait that ran out.
        let limit = Duration::from_secs(60);
    let started = Instant::now();
        assert!(host::stop_rumble_within(limit));
    assert!(
            started.elapsed() < limit,
            "shutdown should wake when the pad finishes releasing"
    );
    disconnector.join().unwrap();
    // Second and third shutdown calls (e.g. PadReleaseGuard drop) are idempotent.
    super::super::shutdown();
    assert!(!stop_rumble());
    // Late `set_levels` during shutdown must not repopulate trigger state.
    set_levels(super::super::Feedback::current(), 1.0, 1.0);
    assert_eq!(triggers(), Triggers::default());
}

/// With a pad connected: rumbles each PlayStation pad for a second, then
/// prints every change of state for `PALMLINE_PAD_SECONDS` (default 20).
#[cfg(windows)]
#[test]
#[ignore = "needs a pad: cargo test -p palmline-hle connected_playstation_pads -- --ignored --nocapture"]
fn connected_playstation_pads() {
    use std::time::{Duration, Instant};
    let found = Instant::now();
    while pads().is_empty() && found.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let ids: Vec<u64> = pads().iter().map(|&(id, _)| id).collect();
    eprintln!("PlayStation pads: {ids:?}");
    for &id in &ids {
        rumble(id, 0xFFFF, 0x8000);
    }
    std::thread::sleep(Duration::from_secs(1));
    for &id in &ids {
        rumble(id, 0, 0);
    }
    let seconds = std::env::var("PALMLINE_PAD_SECONDS")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(20);
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut last = Vec::new();
    while Instant::now() < end {
        let now = pads();
        if now != last {
            for (id, pad) in &now {
                eprintln!(
                    "pad {id}: buttons {:#06x} lt {:.2} rt {:.2} left ({:.2}, {:.2}) right ({:.2}, {:.2})",
                    pad.buttons,
                    pad.left_trigger,
                    pad.right_trigger,
                    pad.left_x,
                    pad.left_y,
                    pad.right_x,
                    pad.right_y
                );
            }
            last = now;
        }
        std::thread::sleep(Duration::from_millis(8));
    }
}

#[test]
fn the_speaker_path_report_puts_the_sound_on_the_pad_speaker() {
    use super::{AudioPath, Sony, release_report, with_audio_path};
    let mut r = release_report(Sony::DualSense, false, 48, false);
    let before = r.clone();
    with_audio_path(&mut r, Sony::DualSense, false, AudioPath::Speaker);
    assert_eq!(r[1], before[1] | 0xa0, "may change the path and the volume");
    assert_eq!(r[2], before[2] | 0x80, "may change the preamp");
    assert_eq!((r[6], r[8], r[38]), (100, 0x30, 0x02), "volume, speaker path, preamp");
    for (i, (&now, &was)) in r.iter().zip(&before).enumerate() {
        if ![1, 2, 6, 8, 38].contains(&i) {
            assert_eq!(now, was, "byte {i} is left alone");
        }
    }
}

#[test]
fn a_report_too_short_for_the_preamp_is_left_alone() {
    use super::{AudioPath, Sony, with_audio_path};
    let mut short = [0u8; 38];
    short[0] = 0x02;
    with_audio_path(&mut short, Sony::DualSense, false, AudioPath::Speaker);
    assert_eq!(short[1..], [0u8; 37]);
    let mut least = [0u8; 39];
    least[0] = 0x02;
    with_audio_path(&mut least, Sony::DualSense, false, AudioPath::Speaker);
    assert_eq!((least[1], least[38]), (0xa0, 0x02));
}

#[test]
fn the_jack_path_report_puts_the_pad_back_to_its_default() {
    use super::{AudioPath, Sony, release_report, with_audio_path};
    let mut back = release_report(Sony::DualSense, false, 48, false);
    with_audio_path(&mut back, Sony::DualSense, false, AudioPath::Jack);
    assert_eq!(back[1] & 0x80, 0x80);
    assert_eq!(back[1] & 0x20, 0);
    assert_eq!(back[1 + 7], 0);
    assert_eq!(back[2] & 0x80, 0);
}

#[test]
fn only_a_wired_dualsense_report_gets_an_audio_path() {
    use super::{AudioPath, Sony, release_report, with_audio_path};
    for (pad, bluetooth, length) in [
        (Sony::DualSense, true, 78),
        (Sony::DualShock4, false, 32),
        (Sony::DualShock4, true, 78),
    ] {
        let before = release_report(pad, bluetooth, length, false);
        let mut r = before.clone();
        with_audio_path(&mut r, pad, bluetooth, AudioPath::Speaker);
        assert_eq!(r, before, "{pad:?} bluetooth={bluetooth}");
    }
    let mut short = vec![0x02; 32];
    with_audio_path(&mut short, Sony::DualSense, false, AudioPath::Speaker);
    assert_eq!(short, vec![0x02; 32]);
}

#[test]
fn headphones_in_the_pad_keep_its_jack() {
    use super::{AudioPath, Sony, audio_path, headphones_in};
    let mut usb = vec![0u8; 64];
    usb[0] = 0x01;
    assert!(!headphones_in(Sony::DualSense, &usb, false));
    usb[54] = 0x01;
    assert!(headphones_in(Sony::DualSense, &usb, false));
    let mut bt = vec![0u8; 78];
    bt[0] = 0x31;
    bt[55] = 0x03;
    assert!(headphones_in(Sony::DualSense, &bt, true));
    assert!(!headphones_in(Sony::DualShock4, &usb, false));
    assert!(!headphones_in(Sony::DualSense, &usb[..40], false));
    assert_eq!(audio_path(true, false), AudioPath::Speaker);
    assert_eq!(audio_path(true, true), AudioPath::Jack);
    assert_eq!(audio_path(false, false), AudioPath::Jack);
}

#[test]
fn wired_dualsense_always_sends_initial_jack_audio_path_when_speaker_is_off() {
    use super::{AudioPath, audio_path, should_send_audio_path};
    // With the speaker off (PALMLINE_DS_SPEAKER=0) the wanted path is the jack;
    // the first report still sends it, so a pad left on its speaker goes quiet.
    let wanted = audio_path(false, false);
    assert_eq!(wanted, AudioPath::Jack);
    assert!(should_send_audio_path(true, None, wanted));
    assert!(!should_send_audio_path(true, Some(AudioPath::Jack), wanted));
    assert!(should_send_audio_path(true, Some(AudioPath::Speaker), wanted));
    assert!(!should_send_audio_path(false, None, wanted));
}

#[test]
fn haptics_mode_reports_leave_rumble_emulation_and_keep_triggers_and_lightbar() {
    let triggers = Triggers {
        right: [0x26, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        left: [0x21, 9, 8, 7, 6, 5, 4, 3, 2, 1, 0],
    };
    let usb = output_report(Sony::DualSense, false, 48, None, triggers, Some([3, 5, 7]));
    assert_eq!(&usb[..5], &[0x02, 0x0C, 0x04, 0x00, 0x00]);
    assert_eq!(&usb[11..22], &triggers.right);
    assert_eq!(&usb[22..33], &triggers.left);
    assert_eq!(&usb[45..48], &[3, 5, 7]);
    let rumble = output_report(Sony::DualSense, false, 48, Some((0xFF00, 0x8000)), triggers, None);
    assert_eq!(&rumble[..5], &[0x02, 0x0F, 0x00, 0x80, 0xFF]);
    // The rumble report is the same as before for a pad that is not streaming.
    assert_eq!(rumble, rumble_report_with_lightbar(Sony::DualSense, false, 48, 0xFF00, 0x8000, triggers, None));
    let bt = output_report(Sony::DualSense, true, 547, None, Triggers::default(), None);
    assert_eq!(&bt[..7], &[0x31, 0x00, 0x10, 0x00, 0x00, 0x00, 0x00]);
    assert_eq!(&bt[74..78], &crc32(&[&[0xA2], &bt[..74]]).to_le_bytes());
    let ds4 = output_report(Sony::DualShock4, false, 32, None, Triggers::default(), None);
    assert_eq!(ds4[1], 0x01);
}

#[test]
fn the_bluetooth_haptics_report_frames_its_samples_and_crc() {
    let samples: [i8; HAPTICS_SAMPLES] = std::array::from_fn(|i| i as i8 - 32);
    let r = haptics_report(0x1A, &samples, 547);
    assert_eq!(r.len(), 547);
    assert_eq!(r[0], 0x32);
    assert_eq!(r[1], 0xA0);
    assert_eq!(&r[2..13], &[0x91, 7, 0xFE, 0, 0, 0, 0, 0xFF, 0x1A, 0x92, 64]);
    assert!(r[13..77].iter().zip(samples).all(|(&byte, sample)| byte == sample as u8));
    assert!(r[77..138].iter().all(|&b| b == 0));
    assert_eq!(&r[138..142], &crc32(&[&[0xA2], &r[..138]]).to_le_bytes());
    assert!(r[142..].iter().all(|&b| b == 0));
    assert_eq!(haptics_report(0, &samples, 0).len(), 142);
}

#[test]
fn psvr2_sense_pids_are_rejected_on_usb_and_bluetooth() {
    use super::{SONY, Sony, in_path};
    // PSVR2's Sense pads, left (0x0E45) and right (0x0E46), are no DualSense.
    assert_eq!(Sony::of(SONY, 0x0E45), None);
    assert_eq!(Sony::of(SONY, 0x0E46), None);
    for path in [
        r"\\?\HID#VID_054C&PID_0E45#8&1a2b3c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        r"\\?\HID#VID_054C&PID_0E46#8&1a2b3c&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0e45#9&2b3c4d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
        r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0e46#9&2b3c4d&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}",
    ] {
        assert_eq!(in_path(path), None, "{path}");
    }
}
