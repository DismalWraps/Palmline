// SPDX-License-Identifier: GPL-3.0-or-later
//! Asks the home router to let players in (UPnP IGD, what game consoles
//! use), so a host needs neither the router's settings page nor a tunnel. The
//! router forwards one UDP port to this PC for an hour at a time, renewed
//! while the session runs and taken back when it ends. Off unless the host
//! asks (`PALMLINE_MP_UPNP=1` beside `PALMLINE_MP=host`).
//!
//! The router is whoever answers on the local network, so it is held to that:
//! only a private address is spoken to, only the one that answered, and only
//! short replies are read. Nothing goes anywhere else: the router is told
//! this PC's own address on the home network and the port, and no address is
//! sent to any player. A mapping that was there before (made by hand, or by
//! another program) is never removed.
//!
//! Plain std: SSDP over UDP and HTTP/1.1 over TCP, both written here.
//!
//! Ported from sixm (traidy2222/sixm, `crates/larp-net/src/portmap.rs`,
//! GPL-3.0-or-later), with its own HTTP client in place of `ureq`.

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream, UdpSocket};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// The lease asked for, seconds.
const LEASE: u32 = 3600;
/// Asked again this often while it holds (well inside the lease).
const RENEW: Duration = Duration::from_secs(20 * 60);
/// Asked again this soon when the router would not (it may have restarted).
const RETRY: Duration = Duration::from_secs(60);
/// Ports tried on the router, ours first, when another PC has it.
const TRIES: u16 = 10;
const SERVICES: [&str; 3] = ["WANIPConnection:2", "WANIPConnection:1", "WANPPPConnection:1"];
/// What our entries are called in the router's list.
const NAME: &str = "Palmline session";
/// How long one request to the router may take.
const TIMEOUT: Duration = Duration::from_secs(4);
/// The most of a router's reply read (headers and body).
const REPLY_LIMIT: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Problem {
    /// No router answered: UPnP is off, or it has none.
    NoRouter,
    /// It answered, and would not.
    Refused(String),
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Problem::NoRouter => write!(f, "no router answered (UPnP off, or none on this network)"),
            Problem::Refused(why) => write!(f, "the router would not ({why})"),
        }
    }
}

/// A port open on the router.
#[derive(Clone, Debug)]
pub struct Mapping {
    /// The port players use from outside.
    pub port: u16,
    /// The router's own address outside, when it says.
    pub outside: Option<Ipv4Addr>,
    inside: (Ipv4Addr, u16),
    router: Router,
    /// It was there before us (forwarded by hand): not ours to take away.
    kept: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Router {
    control: String,
    service: String,
}

/// Opens UDP `port` of this PC to the outside. Blocks for some seconds.
pub fn open(port: u16) -> Result<Mapping, Problem> {
    let everyone = SocketAddr::from((Ipv4Addr::new(239, 255, 255, 250), 1900));
    open_via(everyone, &own_addresses(), port)
}

/// [`open`] with the search sent to `search` from `mine` (tests: a router on
/// this PC).
fn open_via(search: SocketAddr, mine: &[Ipv4Addr], port: u16) -> Result<Mapping, Problem> {
    let (router, me) = find(search, mine).ok_or(Problem::NoRouter)?;
    open_on(&router, (me, port))
}

fn open_on(router: &Router, inside: (Ipv4Addr, u16)) -> Result<Mapping, Problem> {
    let outside = router.ask("GetExternalIPAddress", &[]).ok().and_then(|t| tag(&t, "NewExternalIPAddress")?.parse().ok());
    let mut why = Problem::Refused("every port near it is taken".into());
    for port in (0..TRIES).filter_map(|i| inside.1.checked_add(i)) {
        let there = router.ask(
            "GetSpecificPortMappingEntry",
            &[("NewRemoteHost", ""), ("NewExternalPort", &port.to_string()), ("NewProtocol", "UDP")],
        );
        let mut kept = false;
        if let Ok(t) = &there {
            let to = (
                tag(t, "NewInternalClient").and_then(|c| c.parse().ok()),
                tag(t, "NewInternalPort").and_then(|p| p.parse().ok()),
            );
            if to != (Some(inside.0), Some(inside.1)) {
                // Another PC's, or another program's here.
                continue;
            }
            kept = tag(t, "NewPortMappingDescription").is_none_or(|d| d != NAME);
        }
        let m = Mapping { port, outside, inside, router: router.clone(), kept };
        if kept {
            return Ok(m);
        }
        match m.add() {
            Ok(()) => return Ok(m),
            Err(e) => why = Problem::Refused(e),
        }
    }
    Err(why)
}

impl Mapping {
    fn add(&self) -> Result<(), String> {
        let add = |lease: u32| {
            let fields = [
                ("NewRemoteHost", String::new()),
                ("NewExternalPort", self.port.to_string()),
                ("NewProtocol", "UDP".to_owned()),
                ("NewInternalPort", self.inside.1.to_string()),
                ("NewInternalClient", self.inside.0.to_string()),
                ("NewEnabled", "1".to_owned()),
                ("NewPortMappingDescription", NAME.to_owned()),
                ("NewLeaseDuration", lease.to_string()),
            ];
            let fields: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
            self.router.ask("AddPortMapping", &fields).map(drop)
        };
        match add(LEASE) {
            // Some routers only do it for good (725: only permanent
            // leases); it is taken back at the end all the same.
            Err(e) if e.starts_with("725") => add(0),
            r => r,
        }
    }

    /// Whether the router itself has a real internet address. One without is
    /// behind another (often the provider's), which lets no one in.
    pub fn is_outside(&self) -> Option<bool> {
        self.outside.map(|a| {
            let o = a.octets();
            let shared = o[0] == 100 && (64..128).contains(&o[1]);
            !(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified() || shared)
        })
    }

    /// Whether this mapping was made by us (so [`Mapping::close`] removes it).
    pub fn ours(&self) -> bool {
        !self.kept
    }

    /// Takes it back (one made by hand stays).
    pub fn close(&self) {
        if !self.kept {
            let _ = self.router.ask(
                "DeletePortMapping",
                &[("NewRemoteHost", ""), ("NewExternalPort", &self.port.to_string()), ("NewProtocol", "UDP")],
            );
        }
    }
}

/// Holds a mapping for a host's UDP port on a thread of its own: asks for
/// it, renews it every 20 minutes (or tries again a minute after a refusal),
/// and takes it back when stopped or dropped. What happens is logged without
/// any address.
pub struct Keeper {
    stop: Option<mpsc::Sender<()>>,
    done: Option<mpsc::Receiver<()>>,
}

impl Keeper {
    /// Starts keeping UDP `port` open on the router. Returns at once.
    pub fn start(port: u16) -> Keeper {
        let everyone = SocketAddr::from((Ipv4Addr::new(239, 255, 255, 250), 1900));
        Keeper::start_with(port, move |port| open_via(everyone, &own_addresses(), port))
    }

    fn start_with(port: u16, open: impl Fn(u16) -> Result<Mapping, Problem> + Send + 'static) -> Keeper {
        let (stop, stopped) = mpsc::channel::<()>();
        let (finished, done) = mpsc::channel::<()>();
        let spawned = std::thread::Builder::new().name("palmline-upnp".into()).spawn(move || {
            keep(port, open, &stopped);
            let _ = finished.send(());
        });
        if let Err(e) = spawned {
            tracing::warn!("multiplayer: UPnP: no thread for the router ({e})");
            return Keeper { stop: None, done: None };
        }
        Keeper { stop: Some(stop), done: Some(done) }
    }

    /// Stops renewing and takes the mapping back, waiting up to a few
    /// seconds for the router (a slow one is left to the thread).
    pub fn stop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(done) = self.done.take() {
            let _ = done.recv_timeout(TIMEOUT + Duration::from_secs(2));
        }
    }
}

impl Drop for Keeper {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The keeper's thread: open, renew, close.
fn keep(port: u16, open: impl Fn(u16) -> Result<Mapping, Problem>, stopped: &mpsc::Receiver<()>) {
    let mut held: Option<Mapping> = None;
    let mut said = String::new();
    loop {
        let wait = match open(port) {
            Ok(m) => {
                if let Some(old) = held.take()
                    && old.port != m.port
                {
                    old.close();
                }
                let now = about(&m);
                if now != said {
                    tracing::info!("multiplayer: UPnP: {now}");
                    said = now;
                }
                held = Some(m);
                RENEW
            }
            Err(p) => {
                let now = format!("{p}; forward UDP port {port} to this PC on the router by hand, or use a VPN");
                if now != said {
                    tracing::warn!("multiplayer: UPnP: {now}");
                    said = now;
                }
                RETRY
            }
        };
        match stopped.recv_timeout(wait) {
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            _ => break,
        }
    }
    if let Some(m) = held {
        m.close();
        if m.ours() {
            tracing::info!("multiplayer: UPnP: the router's port {} was taken back", m.port);
        }
    }
}

/// What a mapping means for the host, without any address.
fn about(m: &Mapping) -> String {
    let by = if m.ours() { "opened for this session (1 h lease, renewed)" } else { "already forwarded to this PC (left as it is)" };
    let reach = match m.is_outside() {
        Some(true) => "the router has a real internet address",
        Some(false) => {
            "the router has no real internet address of its own (behind another router or the provider's shared \
             address): players outside will not reach it this way"
        }
        None => "the router did not say its outside address",
    };
    let port = if m.port == m.inside.1 { format!("UDP port {}", m.port) } else { format!("UDP port {} (outside) to {}", m.port, m.inside.1) };
    format!("{port} {by}; {reach}; players join with the router's outside address")
}

/// Whether `ip` is on this network: private, link-local or loopback. The
/// only addresses this module speaks to.
fn is_private(ip: IpAddr) -> bool {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback(),
    }
}

impl Router {
    /// One request; an error is `<code> <words>`.
    fn ask(&self, action: &str, args: &[(&str, &str)]) -> Result<String, String> {
        let service = format!("urn:schemas-upnp-org:service:{}", self.service);
        let fields: String = args.iter().map(|(k, v)| format!("<{k}>{v}</{k}>")).collect();
        let text = format!(
            "<?xml version=\"1.0\"?>\r\n<s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
             s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\"><s:Body>\
             <u:{action} xmlns:u=\"{service}\">{fields}</u:{action}></s:Body></s:Envelope>\r\n"
        );
        let soap_action = format!("\"{service}#{action}\"");
        let headers = [("Content-Type", "text/xml; charset=\"utf-8\""), ("SOAPAction", soap_action.as_str())];
        let (status, body) = http("POST", &self.control, &headers, text.as_bytes()).map_err(|e| format!("0 {e}"))?;
        if (200..300).contains(&status) {
            return Ok(body);
        }
        Err(format!(
            "{} {}",
            tag(&body, "errorCode").unwrap_or_else(|| status.to_string()),
            tag(&body, "errorDescription").unwrap_or_default()
        ))
    }
}

/// Where `http://a.b.c.d[:port]/path` points: the address and the path. A
/// name in place of an address is refused (only the router that answered is
/// spoken to).
fn split_url(url: &str) -> Option<(SocketAddr, String)> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], rest[i..].to_owned()),
        None => (rest, "/".to_owned()),
    };
    let at = authority
        .parse::<SocketAddr>()
        .ok()
        .or_else(|| authority.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 80)))?;
    Some((at, path))
}

/// The address in `http://1.2.3.4:5000/...`.
fn host(url: &str) -> Option<IpAddr> {
    split_url(url).map(|(a, _)| a.ip())
}

/// One HTTP/1.1 request to a private address, the connection closed after:
/// the status and the body (chunked bodies joined), at most
/// [`REPLY_LIMIT`] bytes read, within [`TIMEOUT`]. No redirects are
/// followed and no proxy is used.
fn http(method: &str, url: &str, headers: &[(&str, &str)], body: &[u8]) -> Result<(u16, String), String> {
    let (at, path) = split_url(url).ok_or("not an http:// address")?;
    if !is_private(at.ip()) {
        return Err("not an address on this network".into());
    }
    let began = Instant::now();
    let mut s = TcpStream::connect_timeout(&at, TIMEOUT).map_err(|e| e.to_string())?;
    let _ = s.set_write_timeout(Some(TIMEOUT));
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {at}\r\nConnection: close\r\n");
    for (k, v) in headers {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    if method != "GET" || !body.is_empty() {
        head.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    head.push_str("\r\n");
    s.write_all(head.as_bytes()).and_then(|()| s.write_all(body)).map_err(|e| e.to_string())?;
    let mut reply = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        let left = TIMEOUT.checked_sub(began.elapsed()).filter(|d| !d.is_zero()).ok_or("the router took too long")?;
        let _ = s.set_read_timeout(Some(left));
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                reply.extend_from_slice(&buf[..n]);
                if reply.len() > REPLY_LIMIT {
                    return Err("the reply is too long".into());
                }
                // Done once a length-delimited body is complete (a router
                // may keep the connection open regardless).
                if complete(&reply) {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    parse_reply(&reply)
}

/// Where a reply's headers end (the body's first byte).
fn headers_end(reply: &[u8]) -> Option<usize> {
    reply.windows(4).position(|w| w == b"\r\n\r\n").map(|i| i + 4)
}

/// A header's value (the first of that name), case ignored.
fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// Whether `reply` holds its whole body by its `Content-Length` or its last
/// chunk.
fn complete(reply: &[u8]) -> bool {
    let Some(end) = headers_end(reply) else { return false };
    let head = String::from_utf8_lossy(&reply[..end]);
    if header(&head, "Transfer-Encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
        return dechunk(&reply[end..]).is_some_and(|(_, whole)| whole);
    }
    header(&head, "Content-Length").and_then(|l| l.parse::<usize>().ok()).is_some_and(|l| reply.len() - end >= l)
}

/// A chunked body joined, and whether its last chunk was there.
fn dechunk(mut rest: &[u8]) -> Option<(Vec<u8>, bool)> {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = rest.windows(2).position(|w| w == b"\r\n") else { return Some((out, false)) };
        let size_text = std::str::from_utf8(&rest[..line_end]).ok()?;
        let size = usize::from_str_radix(size_text.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[line_end + 2..];
        if size == 0 {
            return Some((out, true));
        }
        if rest.len() < size {
            out.extend_from_slice(rest);
            return Some((out, false));
        }
        out.extend_from_slice(&rest[..size]);
        rest = rest.get(size + 2..).unwrap_or(&[]);
    }
}

/// The status and body of a reply.
fn parse_reply(reply: &[u8]) -> Result<(u16, String), String> {
    let end = headers_end(reply).ok_or("no reply")?;
    let head = String::from_utf8_lossy(&reply[..end]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|c| c.parse::<u16>().ok())
        .ok_or("not an HTTP reply")?;
    let raw = &reply[end..];
    let body = if header(&head, "Transfer-Encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
        dechunk(raw).map(|(b, _)| b).unwrap_or_default()
    } else {
        let len = header(&head, "Content-Length").and_then(|l| l.parse::<usize>().ok()).unwrap_or(raw.len());
        raw[..len.min(raw.len())].to_vec()
    };
    Ok((status, String::from_utf8_lossy(&body).into_owned()))
}

/// The text of the first `<name>` in `xml` (any namespace).
fn tag(xml: &str, name: &str) -> Option<String> {
    let mut rest = xml;
    loop {
        let (_, after) = rest.split_once('<')?;
        let (head, value) = after.split_once('>')?;
        let word = head.split_whitespace().next().unwrap_or("");
        if !word.starts_with('/') && word.rsplit(':').next() == Some(name) {
            let t = value.split('<').next()?.trim();
            return Some(t.chars().filter(|c| !c.is_control()).take(200).collect());
        }
        rest = value;
    }
}

/// The first router that can do it, and this PC's address on its network.
fn find(to: SocketAddr, mine: &[Ipv4Addr]) -> Option<(Router, Ipv4Addr)> {
    const TARGETS: [&str; 3] = ["device:InternetGatewayDevice:1", "device:InternetGatewayDevice:2", "service:WANIPConnection:1"];
    let sockets: Vec<(UdpSocket, Ipv4Addr)> = mine
        .iter()
        .filter_map(|a| {
            let s = UdpSocket::bind((*a, 0)).ok()?;
            s.set_nonblocking(true).ok()?;
            Some((s, *a))
        })
        .collect();
    let began = Instant::now();
    let mut asked = 0;
    let mut tried: Vec<String> = Vec::new();
    let mut buf = [0u8; 2048];
    while began.elapsed() < Duration::from_secs(3) {
        // Twice: either way a datagram may be lost.
        if asked < 2 && began.elapsed() >= Duration::from_millis(800 * asked) {
            asked += 1;
            for (s, _) in &sockets {
                for t in TARGETS {
                    let text = format!(
                        "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:{t}\r\n\r\n"
                    );
                    let _ = s.send_to(text.as_bytes(), to);
                }
            }
        }
        for (s, me) in &sockets {
            let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
            let text = String::from_utf8_lossy(&buf[..n]);
            let location = text.lines().find_map(|l| {
                l.split_once(':').filter(|(k, _)| k.trim().eq_ignore_ascii_case("location")).map(|(_, v)| v.trim().to_owned())
            });
            let Some(at) = location else { continue };
            if is_private(from.ip()) && host(&at) == Some(from.ip()) && !tried.contains(&at) {
                if let Some(r) = describe(&at) {
                    return Some((r, *me));
                }
                tried.push(at);
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    None
}

/// Reads a router's description for the service that opens ports.
fn describe(at: &str) -> Option<Router> {
    let (status, xml) = http("GET", at, &[], &[]).ok()?;
    if !(200..300).contains(&status) {
        return None;
    }
    let root = &at[..at[7..].find('/').map_or(at.len(), |i| i + 7)];
    for service in SERVICES {
        let Some(i) = xml.find(&format!("service:{service}")) else { continue };
        let part = &xml[i..];
        let part = &part[..part.find("</service>").unwrap_or(part.len())];
        let path = tag(part, "controlURL")?;
        let control = if path.starts_with("http://") { path } else { format!("{root}/{}", path.trim_start_matches('/')) };
        // Only ever the router that answered.
        if host(&control) == host(at) {
            return Some(Router { control, service: service.to_owned() });
        }
    }
    None
}

/// This PC's addresses on its home networks, the one that leads out first.
fn own_addresses() -> Vec<Ipv4Addr> {
    let mut all = interfaces();
    // No packet is sent: it only picks the way out (a documentation address).
    if let Ok(s) = UdpSocket::bind("0.0.0.0:0")
        && s.connect("192.0.2.1:9").is_ok()
        && let Ok(SocketAddr::V4(a)) = s.local_addr()
    {
        let out = *a.ip();
        match all.iter().position(|a| *a == out) {
            Some(i) => all.swap(0, i),
            None => all.insert(0, out),
        }
    }
    all.retain(|a| a.is_private());
    all
}

/// The IPv4 addresses of this PC's network interfaces.
#[cfg(windows)]
fn interfaces() -> Vec<Ipv4Addr> {
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetIpAddrTable(table: *mut u32, size: *mut u32, sorted: i32) -> u32;
    }
    // A count, then rows of six: address, interface, mask, and three unused.
    let mut table = vec![0u32; 1 + 6 * 64];
    let mut size = (table.len() * 4) as u32;
    // SAFETY: `size` is the buffer's, and no more than that is written.
    if unsafe { GetIpAddrTable(table.as_mut_ptr(), &mut size, 0) } != 0 {
        return Vec::new();
    }
    let rows = (table[0] as usize).min(64);
    table[1..].chunks_exact(6).take(rows).map(|r| Ipv4Addr::from(r[0].to_ne_bytes())).collect()
}

/// The IPv4 addresses of this PC's network interfaces: elsewhere only the
/// way out ([`own_addresses`]).
#[cfg(not(windows))]
fn interfaces() -> Vec<Ipv4Addr> {
    Vec::new()
}

#[cfg(test)]
#[path = "portmap_tests.rs"]
mod tests;
