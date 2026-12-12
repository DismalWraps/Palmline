// SPDX-License-Identifier: GPL-3.0-or-later
//! A router on this PC (127.0.0.1) answers the search, describes itself and
//! keeps a table of ports; nothing here reaches the real network. From sixm's
//! `portmap_tests.rs` (GPL-3.0-or-later), with tests of our HTTP reading and
//! of the keeper added.

use super::*;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

/// Outside port -> (PC, its port, description, lease).
type Ports = Arc<Mutex<HashMap<u16, (String, u16, String, u32)>>>;

/// One HTTP request, whole.
fn request(s: &mut std::net::TcpStream) -> String {
    let mut text = String::new();
    let mut b = [0u8; 4096];
    loop {
        let n = s.read(&mut b).unwrap_or(0);
        text.push_str(&String::from_utf8_lossy(&b[..n]));
        let whole = text.split_once("\r\n\r\n").is_some_and(|(h, body)| {
            let len = h.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").and_then(|v| v.trim().parse::<usize>().ok()));
            body.len() >= len.unwrap_or(0)
        });
        if n == 0 || whole {
            return text;
        }
    }
}

/// What the router says to `text`.
fn reply(text: &str, p: &mut HashMap<u16, (String, u16, String, u32)>, only_for_good: bool, outside: &str) -> (u16, String) {
    let get = |k: &str| tag(text, k).unwrap_or_default();
    let port = get("NewExternalPort").parse::<u16>().unwrap_or(0);
    let fail = |c: u32| (500, format!("<s:Fault><errorCode>{c}</errorCode><errorDescription>no</errorDescription></s:Fault>"));
    let ok = |t: String| (200, t);
    if text.starts_with("GET /root.xml") {
        return ok("<root><service><serviceType>urn:schemas-upnp-org:service:Layer3Forwarding:1</serviceType><controlURL>/no</controlURL></service>\
                   <service><serviceType>urn:schemas-upnp-org:service:WANIPConnection:1</serviceType><controlURL>/ctl/IPConn</controlURL></service></root>".into());
    }
    if text.starts_with("GET") {
        return ok("<root><service><serviceType>urn:tv:1</serviceType></service></root>".into());
    }
    if !text.starts_with("POST /ctl/IPConn") {
        return fail(404);
    }
    if text.contains("#GetExternalIPAddress") {
        ok(format!("<u:R xmlns:u=\"x\"><NewExternalIPAddress>{outside}</NewExternalIPAddress></u:R>"))
    } else if text.contains("#GetSpecificPortMappingEntry") {
        match p.get(&port) {
            None => fail(714),
            Some((c, i, d, _)) => ok(format!(
                "<NewInternalPort>{i}</NewInternalPort><NewInternalClient>{c}</NewInternalClient><NewPortMappingDescription>{d}</NewPortMappingDescription>"
            )),
        }
    } else if text.contains("#AddPortMapping") {
        let lease = get("NewLeaseDuration").parse().unwrap();
        if only_for_good && lease != 0 {
            return fail(725);
        }
        p.insert(port, (get("NewInternalClient"), get("NewInternalPort").parse().unwrap(), get("NewPortMappingDescription"), lease));
        ok("<ok/>".into())
    } else if text.contains("#DeletePortMapping") {
        p.remove(&port);
        ok("<ok/>".into())
    } else {
        fail(401)
    }
}

/// A router on this PC: answers the search, describes itself and keeps
/// ports. `chunked`: its replies come in chunks.
fn router_with(only_for_good: bool, outside: &'static str, chunked: bool) -> (SocketAddr, Ports) {
    let ports: Ports = Arc::default();
    let web = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let at = web.local_addr().unwrap();
    let ssdp = UdpSocket::bind("127.0.0.1:0").unwrap();
    let search = ssdp.local_addr().unwrap();
    std::thread::spawn(move || {
        let mut b = [0u8; 2048];
        while let Ok((_, from)) = ssdp.recv_from(&mut b) {
            // First one that points elsewhere, and one that is no router.
            for l in ["http://8.8.8.8/x.xml".to_owned(), format!("http://{at}/tv.xml"), format!("http://{at}/root.xml")] {
                let _ = ssdp.send_to(format!("HTTP/1.1 200 OK\r\nLocation: {l}\r\n\r\n").as_bytes(), from);
            }
        }
    });
    let kept = ports.clone();
    std::thread::spawn(move || {
        for s in web.incoming() {
            let mut s = s.unwrap();
            let text = request(&mut s);
            let (code, answer) = reply(&text, &mut kept.lock().unwrap(), only_for_good, outside);
            if chunked {
                let (a, b) = answer.split_at(answer.len() / 2);
                let _ = write!(
                    s,
                    "HTTP/1.1 {code} X\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{:x}\r\n{a}\r\n{:x};x=y\r\n{b}\r\n0\r\n\r\n",
                    a.len(),
                    b.len()
                );
            } else {
                let _ = write!(s, "HTTP/1.1 {code} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{answer}", answer.len());
            }
        }
    });
    (search, ports)
}

fn router(only_for_good: bool, outside: &'static str) -> (SocketAddr, Ports) {
    router_with(only_for_good, outside, false)
}

fn open_at(search: SocketAddr, port: u16) -> Result<Mapping, Problem> {
    open_via(search, &[Ipv4Addr::LOCALHOST], port)
}

#[test]
fn a_port_is_opened_renewed_and_taken_back() {
    let (search, ports) = router(false, "8.8.4.4");
    let m = open_at(search, 30120).unwrap();
    assert_eq!((m.port, m.is_outside(), m.ours()), (30120, Some(true), true));
    assert_eq!(ports.lock().unwrap()[&30120], ("127.0.0.1".into(), 30120, NAME.into(), LEASE));
    // Again (the renewal, or a start after a crash): the same port, still ours.
    let again = open_at(search, 30120).unwrap();
    assert_eq!((again.port, ports.lock().unwrap().len()), (30120, 1));
    again.close();
    assert!(ports.lock().unwrap().is_empty());
}

#[test]
fn others_ports_are_left_alone() {
    let (search, ports) = router(true, "100.72.1.1");
    ports.lock().unwrap().insert(30120, ("192.168.1.9".into(), 30120, "console".into(), 0));
    ports.lock().unwrap().insert(30121, ("127.0.0.1".into(), 30120, "by hand".into(), 0));
    let m = open_at(search, 30120).unwrap();
    assert_eq!((m.port, m.is_outside(), m.ours()), (30121, Some(false), false), "forwarded by hand; a shared address");
    m.close();
    assert_eq!(ports.lock().unwrap().len(), 2, "neither is ours to remove");
    ports.lock().unwrap().remove(&30121);
    assert_eq!(open_at(search, 30120).unwrap().port, 30121);
    assert_eq!(ports.lock().unwrap()[&30121].3, 0, "a router that only opens for good");
}

#[test]
fn no_router_is_said_as_such() {
    let quiet = UdpSocket::bind("127.0.0.1:0").unwrap();
    assert_eq!(open_at(quiet.local_addr().unwrap(), 30120).unwrap_err(), Problem::NoRouter);
    assert_eq!(host("http://192.168.1.1:5000/a"), Some("192.168.1.1".parse().unwrap()));
    assert_eq!(host("http://192.168.1.1/a"), Some("192.168.1.1".parse().unwrap()));
    assert_eq!(host("http://router.example/a"), None);
}

#[test]
fn a_router_that_answers_in_chunks_is_read() {
    let (search, ports) = router_with(false, "8.8.4.4", true);
    let m = open_at(search, 30140).unwrap();
    assert_eq!((m.port, m.is_outside()), (30140, Some(true)));
    assert_eq!(ports.lock().unwrap()[&30140].2, NAME);
    m.close();
    assert!(ports.lock().unwrap().is_empty());
}

/// Only addresses on this network are spoken to.
#[test]
fn nothing_outside_this_network_is_asked() {
    for url in ["http://8.8.8.8/x.xml", "http://1.1.1.1:5000/ctl", "http://[2001:db8::1]:80/x"] {
        assert_eq!(http("GET", url, &[], &[]), Err("not an address on this network".to_owned()), "{url}");
    }
    assert!(http("GET", "http://router.example/x", &[], &[]).is_err());
    assert!(http("GET", "https://192.168.1.1/x", &[], &[]).is_err());
    for private in ["10.0.0.1", "172.16.5.4", "192.168.178.1", "169.254.1.1", "127.0.0.1"] {
        assert!(is_private(private.parse().unwrap()), "{private}");
    }
    for public in ["8.8.8.8", "100.72.1.1", "172.32.0.1"] {
        assert!(!is_private(public.parse().unwrap()), "{public}");
    }
}

#[test]
fn replies_are_read_by_length_or_chunks() {
    let plain = b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello and more";
    assert!(complete(plain));
    assert_eq!(parse_reply(plain), Ok((200, "hello".to_owned())));
    let chunked = b"HTTP/1.1 500 X\r\ntransfer-encoding: Chunked\r\n\r\n3\r\nabc\r\n2;ext\r\nde\r\n0\r\n\r\n";
    assert!(complete(chunked));
    assert_eq!(parse_reply(chunked), Ok((500, "abcde".to_owned())));
    let short = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab";
    assert!(!complete(short));
    assert!(!complete(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nabc"));
    assert!(parse_reply(b"garbage").is_err());
}

/// The keeper opens the port, says so, and takes it back when stopped; one
/// made by hand is left.
#[test]
fn the_keeper_takes_back_only_its_own() {
    let (search, ports) = router(false, "8.8.4.4");
    let mut k = Keeper::start_with(30160, move |port| open_at(search, port));
    let until = Instant::now() + Duration::from_secs(10);
    while !ports.lock().unwrap().contains_key(&30160) {
        assert!(Instant::now() < until, "the keeper did not open the port");
        std::thread::sleep(Duration::from_millis(20));
    }
    k.stop();
    assert!(ports.lock().unwrap().is_empty(), "taken back at the stop");

    ports.lock().unwrap().insert(30170, ("127.0.0.1".into(), 30170, "by hand".into(), 0));
    let opened = Arc::new(Mutex::new(0));
    let count = opened.clone();
    let k = Keeper::start_with(30170, move |port| {
        let r = open_at(search, port);
        *count.lock().unwrap() += 1;
        r
    });
    let until = Instant::now() + Duration::from_secs(10);
    while *opened.lock().unwrap() == 0 {
        assert!(Instant::now() < until, "the keeper did not ask");
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(k);
    assert_eq!(ports.lock().unwrap()[&30170].2, "by hand", "not ours to remove");
}

/// What the router in this home says, without opening anything: `cargo test
/// -p palmline-net this_homes_router -- --ignored --nocapture`. Shows no
/// address.
#[test]
#[ignore = "asks the real router"]
fn this_homes_router() {
    let everyone = SocketAddr::from((Ipv4Addr::new(239, 255, 255, 250), 1900));
    match find(everyone, &own_addresses()) {
        None => println!("no router answered"),
        Some((r, me)) => {
            let outside = r.ask("GetExternalIPAddress", &[]).ok().and_then(|t| tag(&t, "NewExternalIPAddress")?.parse().ok());
            let m = Mapping { port: 0, outside, inside: (me, 0), router: r, kept: true };
            println!("a router answered as {}; a real internet address: {:?}", m.router.service, m.is_outside());
        }
    }
}
