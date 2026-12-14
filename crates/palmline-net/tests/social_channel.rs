// SPDX-License-Identifier: GPL-3.0-or-later
//! The game's end of the Social channel against a stand-in launcher in the
//! same process: over a loopback port (every system; the Linux launcher's
//! way for a game under Wine or Proton), over a named pipe (Windows) and a
//! unix socket (unix). It drives hello, friends, an invite pushed, the
//! invite accepted and the join, then a wrong key, a connection that ends
//! and is made again, and a launcher that is signed out.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::time::{Duration, Instant};

use palmline_net::social::json::{self, Json};
use palmline_net::social::{Account, Config, Down, Event, Op, Options, Push, Social, Status, Target};

const KEY: &str = "0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c4b5a69788796a5b4c3d2e1f0";
const BUNDLE: &str = "pb1.dGhpcy1pcy10aGUtc2Vzc2lvbi10aWNrZXQ";

fn quick() -> Options {
    Options { retry: Duration::from_millis(300), hello_wait: Duration::from_secs(3), poll: Duration::from_millis(5) }
}

/// What the stand-in launcher does with one connection.
#[derive(Clone, Copy, PartialEq)]
enum Script {
    /// hello, friends, an invite pushed, its accept answered with a join, then until bye.
    Invite,
    /// A wrong key: refused.
    BadKey,
    /// hello answered, then the connection is closed.
    HelloThenClose,
    /// Signed out: the hello is answered `offline`.
    SignedOut,
}

/// One connection of the stand-in launcher: the lines it got, in order.
fn serve(reader: impl Read, mut writer: impl Write, script: Script) -> Vec<Json> {
    fn send(w: &mut dyn Write, v: &str) {
        w.write_all(v.as_bytes()).unwrap();
        w.write_all(b"\n").unwrap();
        w.flush().unwrap();
    }
    let mut r = BufReader::new(reader);
    let mut got = Vec::new();
    let mut line = String::new();
    let mut n = 0;
    loop {
        line.clear();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            return got;
        }
        let v = json::parse(line.trim_end()).expect("the game writes JSON");
        let id = v.get("id").as_u64().expect("a numeric id");
        let op = v.get("op").as_str().unwrap_or("").to_owned();
        got.push(v.clone());
        match (op.as_str(), script) {
            ("hello", Script::BadKey) => {
                send(&mut writer, &format!(r#"{{"id":{id},"ok":false,"error":"bad_key","message":"wrong key"}}"#));
                return got;
            }
            ("hello", Script::SignedOut) => {
                send(&mut writer, &format!(r#"{{"id":{id},"ok":false,"error":"offline","message":"signed out"}}"#));
                return got;
            }
            ("hello", _) => {
                assert_eq!(v.get("key").as_str(), Some(KEY), "the key of this start");
                assert_eq!(v.get("proto").as_u64(), Some(1));
                send(
                    &mut writer,
                    &format!(r#"{{"id":{id},"ok":true,"data":{{"proto":1,"social":"on","account":{{"id":"P-7KX2-9QMD","name":"Sunrunner","crew_tag":"PALM"}}}}}}"#),
                );
                if script == Script::HelloThenClose {
                    return got;
                }
            }
            ("friends", _) => {
                send(
                    &mut writer,
                    &format!(
                        r#"{{"id":{id},"ok":true,"data":{{"friends":[{{"id":"P2","name":"Ana","state":"session","session":{{"name":"Night run","players":2,"max":8,"joinable":true}}}},{{"id":"P3","name":"Bo","state":"offline"}}]}}}}"#
                    ),
                );
                // An invite from the event stream, pushed unasked; and a kind not known yet.
                n += 1;
                send(
                    &mut writer,
                    &format!(
                        r#"{{"push":"invite","n":{n},"at":"2026-12-13T21:00:00Z","text":"Ana invites you to \"Night run\"","data":{{"id":"41","from":{{"id":"P2","name":"Ana"}},"session":{{"name":"Night run","lobby":"friends","players":2,"max":8}}}}}}"#
                    ),
                );
                n += 1;
                send(&mut writer, &format!(r#"{{"push":"mp_season","n":{n},"at":"2026-12-13T21:00:01Z","text":"","data":{{}}}}"#));
            }
            ("invite_accept", _) => {
                assert_eq!(v.get("invite").as_str(), Some("41"));
                send(&mut writer, &format!(r#"{{"id":{id},"ok":true,"data":{{"join":{{"session_id":"s9","bundle":"{BUNDLE}","restart":true}}}}}}"#));
                n += 1;
                send(
                    &mut writer,
                    &format!(r#"{{"push":"join","n":{n},"at":"2026-12-13T21:00:02Z","text":"Joining","data":{{"session_id":"s9","bundle":"{BUNDLE}","restart":true}}}}"#),
                );
            }
            ("bye", _) => return got,
            (other, _) => send(&mut writer, &format!(r#"{{"id":{id},"ok":false,"error":"unknown_op","message":"{other}"}}"#)),
        }
    }
}

/// Events until one `wanted` matches, within `wait`; every event seen is checked for the ticket.
fn wait_for(s: &Social, wait: Duration, mut wanted: impl FnMut(&Event) -> bool) -> Event {
    let until = Instant::now() + wait;
    while Instant::now() < until {
        if let Some(e) = s.next_event(Duration::from_millis(50)) {
            assert!(!format!("{e:?}").contains(BUNDLE), "the ticket reached the game's side: {e:?}");
            if wanted(&e) {
                return e;
            }
        }
    }
    panic!("no such event within {wait:?}");
}

/// The overlay's part of the invite script.
fn drive_invite(s: &Social) {
    let up = wait_for(s, Duration::from_secs(5), |e| matches!(e, Event::Up(_)));
    assert_eq!(up, Event::Up(Account { id: "P-7KX2-9QMD".into(), name: "Sunrunner".into(), crew_tag: "PALM".into() }));
    assert!(matches!(s.status(), Status::Up(_)));
    let id = s.request(Op::Friends).unwrap();
    let a = wait_for(s, Duration::from_secs(5), |e| matches!(e, Event::Answer { .. }));
    let Event::Answer { id: got, op, result: Ok(data) } = a else { panic!("{a:?}") };
    assert_eq!((got, op), (id, "friends"));
    let friends = data.get("friends").items();
    assert_eq!(friends.len(), 2);
    assert_eq!(friends[0].get("session").get("name").as_str(), Some("Night run"));
    let p = wait_for(s, Duration::from_secs(5), |e| matches!(e, Event::Push(_)));
    let Event::Push(Push { kind, n, data, .. }) = p else { panic!() };
    assert_eq!((kind.as_str(), n), ("invite", 1));
    let invite = data.get("id").id_text();
    assert_eq!(invite, "41");
    // The kind not known yet comes too; the overlay leaves it alone.
    wait_for(s, Duration::from_secs(5), |e| matches!(e, Event::Push(p) if p.kind == "mp_season"));
    let id = s.request(Op::InviteAccept(invite)).unwrap();
    let a = wait_for(s, Duration::from_secs(5), |e| matches!(e, Event::Answer { .. }));
    let Event::Answer { id: got, op: "invite_accept", result: Ok(data) } = a else { panic!("{a:?}") };
    assert_eq!(got, id);
    assert_eq!(data.get("join").get("session_id").as_str(), Some("s9"));
    assert_eq!(data.get("join").get("restart").as_bool(), Some(true));
    assert!(data.get("join").get("bundle").is_null(), "the ticket is not kept");
    let j = wait_for(s, Duration::from_secs(5), |e| matches!(e, Event::Push(p) if p.kind == "join"));
    let Event::Push(j) = j else { panic!() };
    assert!(j.data.get("bundle").is_null());
    // A second accept within 5 s is not even sent.
    assert_eq!(s.request(Op::InviteAccept("41".into())), Err(palmline_net::social::Refusal::RateLimited));
    s.stop();
}

fn ops(got: &[Json]) -> Vec<String> {
    got.iter().map(|v| v.get("op").text()).collect()
}

#[test]
fn hello_friends_invite_accept_join_over_a_loopback_port() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let launcher = std::thread::spawn(move || {
        let (c, _) = listener.accept().unwrap();
        serve(c.try_clone().unwrap(), c, Script::Invite)
    });
    let s = Social::start(Config::new(Target::Tcp(addr), KEY).unwrap(), "palmline test", quick()).unwrap();
    drive_invite(&s);
    let got = launcher.join().unwrap();
    assert_eq!(ops(&got), ["hello", "friends", "invite_accept", "bye"]);
    assert_eq!(got[0].get("client").as_str(), Some("palmline test"));
}

#[test]
fn a_wrong_key_is_not_tried_again() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    listener.set_nonblocking(true).unwrap();
    let launcher = std::thread::spawn(move || {
        let until = Instant::now() + Duration::from_millis(1500);
        let mut conns = 0;
        while Instant::now() < until {
            match listener.accept() {
                Ok((c, _)) => {
                    c.set_nonblocking(false).unwrap();
                    conns += 1;
                    serve(c.try_clone().unwrap(), c, Script::BadKey);
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
        conns
    });
    let s = Social::start(Config::new(Target::Tcp(addr), KEY).unwrap(), "palmline test", quick()).unwrap();
    assert_eq!(wait_for(&s, Duration::from_secs(5), |e| matches!(e, Event::Down(Down::BadKey))), Event::Down(Down::BadKey));
    assert_eq!(launcher.join().unwrap(), 1, "one try in 1.5 s, with a retry of 0.3 s");
    assert_eq!(s.status(), Status::Down(Down::BadKey));
    assert_eq!(s.request(Op::Friends), Err(palmline_net::social::Refusal::Offline));
}

#[test]
fn an_ended_connection_is_made_again_and_signed_out_is_offline() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let launcher = std::thread::spawn(move || {
        let mut hellos = Vec::new();
        for script in [Script::HelloThenClose, Script::SignedOut, Script::Invite] {
            let (c, _) = listener.accept().unwrap();
            let at = Instant::now();
            serve(c.try_clone().unwrap(), c, script);
            hellos.push(at);
        }
        hellos
    });
    let s = Social::start(Config::new(Target::Tcp(addr), KEY).unwrap(), "palmline test", quick()).unwrap();
    wait_for(&s, Duration::from_secs(5), |e| matches!(e, Event::Up(_)));
    assert_eq!(wait_for(&s, Duration::from_secs(5), |e| matches!(e, Event::Down(_))), Event::Down(Down::Closed));
    assert_eq!(s.request(Op::Friends), Err(palmline_net::social::Refusal::Offline), "offline until it is back");
    assert_eq!(wait_for(&s, Duration::from_secs(5), |e| matches!(e, Event::Down(_))), Event::Down(Down::SignedOut));
    drive_invite(&s);
    let hellos = launcher.join().unwrap();
    for pair in hellos.windows(2) {
        assert!(pair[1] - pair[0] >= Duration::from_millis(250), "tried again only after the interval: {:?}", pair[1] - pair[0]);
    }
}

#[test]
fn no_launcher_is_offline_and_tried_again() {
    // A port nobody listens on: bound, then let go.
    let addr = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
    let s = Social::start(Config::new(Target::Tcp(addr), KEY).unwrap(), "palmline test", quick()).unwrap();
    assert_eq!(wait_for(&s, Duration::from_secs(5), |e| matches!(e, Event::Down(_))), Event::Down(Down::NoLauncher));
    // Then it listens: the next try finds it.
    let listener = TcpListener::bind(addr).unwrap();
    let launcher = std::thread::spawn(move || {
        let (c, _) = listener.accept().unwrap();
        serve(c.try_clone().unwrap(), c, Script::Invite)
    });
    drive_invite(&s);
    assert_eq!(ops(&launcher.join().unwrap()), ["hello", "friends", "invite_accept", "bye"]);
}

#[cfg(unix)]
#[test]
fn hello_friends_invite_accept_join_over_a_unix_socket() {
    use std::os::unix::net::UnixListener;
    let path = std::env::temp_dir().join(format!("palmline-social-test-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    let launcher = std::thread::spawn(move || {
        let (c, _) = listener.accept().unwrap();
        serve(c.try_clone().unwrap(), c, Script::Invite)
    });
    let addr = format!("unix:{}", path.display());
    let config = Config::from_env(|n| match n {
        "PALMLINE_SOCIAL_ADDR" => Some(addr.clone()),
        "PALMLINE_SOCIAL_KEY" => Some(KEY.to_owned()),
        _ => None,
    })
    .unwrap()
    .unwrap();
    let s = Social::start(config, "palmline test", quick()).unwrap();
    drive_invite(&s);
    assert_eq!(ops(&launcher.join().unwrap()), ["hello", "friends", "invite_accept", "bye"]);
    let _ = std::fs::remove_file(&path);
}

#[cfg(windows)]
#[test]
fn hello_friends_invite_accept_join_over_a_named_pipe() {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_DUPLEX;
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE, PIPE_WAIT};

    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let name = format!(r"\\.\pipe\palmline-social-test-{}-{stamp:x}", std::process::id());
    let wide: Vec<u16> = std::ffi::OsStr::new(&name).encode_wide().chain(std::iter::once(0)).collect();
    // SAFETY: a NUL-terminated name; the default security (this user's).
    let handle = unsafe {
        CreateNamedPipeW(wide.as_ptr(), PIPE_ACCESS_DUPLEX, PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT, 1, 65536, 65536, 0, std::ptr::null())
    };
    assert!(handle != INVALID_HANDLE_VALUE, "no pipe made");
    // SAFETY: the pipe's handle, owned by the file from here on.
    let server = unsafe { std::fs::File::from_raw_handle(handle) };
    let launcher = std::thread::spawn(move || {
        use std::os::windows::io::AsRawHandle;
        // SAFETY: the open pipe's handle; no overlapped structure (a blocking wait for the game).
        let ok = unsafe { ConnectNamedPipe(server.as_raw_handle(), std::ptr::null_mut()) };
        assert!(ok != 0 || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED, "no game connected");
        serve(server.try_clone().unwrap(), server, Script::Invite)
    });
    let config = Config::from_env(|n| match n {
        "PALMLINE_SOCIAL_PIPE" => Some(name.clone()),
        "PALMLINE_SOCIAL_KEY" => Some(KEY.to_owned()),
        _ => None,
    })
    .unwrap()
    .unwrap();
    assert_eq!(config.target.kind(), "named pipe");
    let s = Social::start(config, "palmline test", quick()).unwrap();
    drive_invite(&s);
    assert_eq!(ops(&launcher.join().unwrap()), ["hello", "friends", "invite_accept", "bye"]);
}
