// SPDX-License-Identifier: GPL-3.0-or-later
//! The host's netcode end, with or without a socket of its own.
//!
//! renet's own `NetcodeServerTransport` owns a UDP socket. A session run by
//! a hub has none: the hub owns the one socket of all its sessions and
//! hands each session the datagrams of its players, by their virtual
//! addresses (`hub::peer_addr`). [`ServerTransport`] is the same glue
//! between `renetcode`'s socket-free server and `renet`, over either a
//! socket ([`ServerIo::Udp`]) or two queues ([`ServerIo::Hub`]).

use std::collections::VecDeque;
use std::io;
use std::net::{SocketAddr, UdpSocket};
use std::time::Duration;

use renet::{ClientId, RenetServer};
use renetcode::{NETCODE_MAX_PACKET_BYTES, NETCODE_USER_DATA_BYTES, NetcodeServer, ServerConfig, ServerResult};

/// Where a host's datagrams come from and go to.
pub(crate) enum ServerIo {
    /// Its own socket (direct and LAN sessions).
    Udp(UdpSocket),
    /// A hub's queues: what came for this session, what it sends.
    Hub { inbox: VecDeque<(SocketAddr, Vec<u8>)>, outbox: Vec<(SocketAddr, Vec<u8>)> },
}

fn udp_send(socket: &UdpSocket, bytes: &[u8], to: SocketAddr) {
    if let Err(e) = socket.send_to(bytes, to) {
        tracing::debug!("multiplayer host: a packet to a player was not sent: {e}");
    }
}

impl ServerIo {
    fn send(&mut self, bytes: &[u8], to: SocketAddr) {
        match self {
            ServerIo::Udp(socket) => udp_send(socket, bytes, to),
            ServerIo::Hub { outbox, .. } => outbox.push((to, bytes.to_vec())),
        }
    }
}

/// netcode's server between the datagrams and renet.
pub(crate) struct ServerTransport {
    io: ServerIo,
    netcode: NetcodeServer,
    buffer: Box<[u8; NETCODE_MAX_PACKET_BYTES]>,
}

/// Hands one result of netcode's server on: a packet out (`send`), a
/// payload to renet, a connection opened or closed.
fn handle(send: &mut dyn FnMut(&[u8], SocketAddr), result: ServerResult<'_, '_>, renet: &mut RenetServer) {
    match result {
        ServerResult::None => {}
        ServerResult::PacketToSend { payload, addr } => send(payload, addr),
        ServerResult::Payload { client_id, payload } => {
            if let Err(e) = renet.process_packet_from(payload, client_id) {
                tracing::debug!("multiplayer host: a packet of connection {client_id} was not taken: {e}");
            }
        }
        ServerResult::ClientConnected { client_id, addr, payload, .. } => {
            renet.add_connection(client_id);
            send(payload, addr);
        }
        ServerResult::ClientDisconnected { client_id, addr, payload } => {
            renet.remove_connection(client_id);
            if let Some(payload) = payload {
                send(payload, addr);
            }
        }
    }
}

impl ServerTransport {
    pub(crate) fn new(config: ServerConfig, io: ServerIo) -> io::Result<ServerTransport> {
        if let ServerIo::Udp(socket) = &io {
            socket.set_nonblocking(true)?;
        }
        Ok(ServerTransport { io, netcode: NetcodeServer::new(config), buffer: Box::new([0; NETCODE_MAX_PACKET_BYTES]) })
    }

    /// Advances netcode's clock, takes in what came, keeps the connections
    /// alive and carries out renet's disconnections.
    pub(crate) fn update(&mut self, dt: Duration, renet: &mut RenetServer) -> io::Result<()> {
        self.netcode.update(dt);
        match &mut self.io {
            ServerIo::Udp(socket) => loop {
                match socket.recv_from(&mut self.buffer[..]) {
                    Ok((len, addr)) => {
                        let result = self.netcode.process_packet(addr, &mut self.buffer[..len]);
                        let socket = &*socket;
                        handle(&mut |b, a| udp_send(socket, b, a), result, renet);
                    }
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock || e.kind() == io::ErrorKind::Interrupted => break,
                    // An ICMP "port unreachable" of an earlier send (Windows).
                    Err(e) if e.kind() == io::ErrorKind::ConnectionReset => continue,
                    Err(e) => return Err(e),
                }
            },
            ServerIo::Hub { inbox, .. } => {
                let mut taken: Vec<(SocketAddr, Vec<u8>)> = inbox.drain(..).collect();
                for (addr, bytes) in &mut taken {
                    let result = self.netcode.process_packet(*addr, bytes);
                    let io = &mut self.io;
                    handle(&mut |b, a| io.send(b, a), result, renet);
                }
            }
        }
        for client_id in self.netcode.clients_id() {
            let result = self.netcode.update_client(client_id);
            let io = &mut self.io;
            handle(&mut |b, a| io.send(b, a), result, renet);
        }
        for client_id in renet.disconnections_id() {
            self.disconnect(client_id, renet);
        }
        Ok(())
    }

    /// Sends what renet has for each connection.
    pub(crate) fn send_packets(&mut self, renet: &mut RenetServer) {
        for client_id in renet.clients_id() {
            let Ok(packets) = renet.get_packets_to_send(client_id) else { continue };
            for packet in packets {
                match self.netcode.generate_payload_packet(client_id, &packet) {
                    Ok((addr, payload)) => self.io.send(payload, addr),
                    Err(e) => {
                        tracing::debug!("multiplayer host: a packet for connection {client_id} was not made: {e}");
                        break;
                    }
                }
            }
        }
    }

    /// Ends one connection at once (its disconnect packet goes out now).
    pub(crate) fn disconnect(&mut self, client_id: ClientId, renet: &mut RenetServer) {
        let result = self.netcode.disconnect(client_id);
        let io = &mut self.io;
        handle(&mut |b, a| io.send(b, a), result, renet);
    }

    /// Ends every connection at once.
    pub(crate) fn disconnect_all(&mut self, renet: &mut RenetServer) {
        for client_id in self.netcode.clients_id() {
            self.disconnect(client_id, renet);
        }
    }

    /// The user data of a connection's connect token.
    pub(crate) fn user_data(&self, client_id: ClientId) -> Option<[u8; NETCODE_USER_DATA_BYTES]> {
        self.netcode.user_data(client_id)
    }

    /// The address netcode knows a connection by (a virtual one in hub sessions).
    pub(crate) fn client_addr(&self, client_id: ClientId) -> Option<SocketAddr> {
        self.netcode.client_addr(client_id)
    }

    /// Every connection's address.
    pub(crate) fn client_addrs(&self) -> Vec<SocketAddr> {
        self.netcode.clients_id().into_iter().filter_map(|id| self.netcode.client_addr(id)).collect()
    }

    /// A hub's datagram for this session.
    pub(crate) fn deliver(&mut self, from: SocketAddr, bytes: &[u8]) {
        if let ServerIo::Hub { inbox, .. } = &mut self.io {
            inbox.push_back((from, bytes.to_vec()));
        }
    }

    /// What this session sends, for its hub to pass on.
    pub(crate) fn take_outgoing(&mut self) -> Vec<(SocketAddr, Vec<u8>)> {
        match &mut self.io {
            ServerIo::Hub { outbox, .. } => std::mem::take(outbox),
            ServerIo::Udp(_) => Vec::new(),
        }
    }
}
