//! Authenticated, optional peer-to-peer transport for file data only.
//! Offers, permissions and block acknowledgments stay on the room link.
use crate::{
    files::{DATA, HEADER, MAX_FRAME, TAG},
    room::tls,
};
use anyhow::{ensure, Context, Result};
use parking_lot::RwLock;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    net::{Ipv6Addr, SocketAddrV6},
    sync::Arc,
    time::Duration,
};
use subtle::ConstantTimeEq;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::Mutex,
    task::{JoinHandle, JoinSet},
    time::timeout,
};
use tokio_rustls::{client::TlsStream, TlsAcceptor};
use uuid::Uuid;

const ALPN: &[u8] = b"bridge-file/1";
const INTRODUCTION: u8 = 3;
const MAX_CONNECTIONS: usize = crate::ROOM_CAPACITY as usize + 8;

#[derive(Clone, Debug)]
pub struct DirectEndpoint {
    pub address: SocketAddrV6,
    pub hash: [u8; 32],
}

#[derive(Default)]
enum Connection {
    #[default]
    Fresh,
    Open(Box<TlsStream<TcpStream>>),
    Relay,
}

struct Peer {
    endpoint: DirectEndpoint,
    key: [u8; 32],
    connection: Mutex<Connection>,
}

type Roster = Arc<RwLock<HashMap<Uuid, Arc<Peer>>>>;
type Receive = Arc<dyn Fn(Uuid, Vec<u8>) -> bool + Send + Sync>;

struct Server {
    endpoint: DirectEndpoint,
    peers: Roster,
    listener: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        // Cancelling the listener drops its JoinSet, including idle TLS streams.
        self.listener.abort();
    }
}

#[derive(Clone)]
pub struct DirectFiles(Arc<Server>);

impl DirectFiles {
    pub async fn start(
        local: Ipv6Addr,
        receive: impl Fn(Uuid, Vec<u8>) -> bool + Send + Sync + 'static,
    ) -> Result<Self> {
        let socket = crate::network::listen(local, 0).await?;
        let (acceptor, der) = tls::acceptor(ALPN)?;
        let endpoint = DirectEndpoint {
            address: SocketAddrV6::new(local, socket.local_addr()?.port(), 0, 0),
            hash: Sha256::digest(&der).into(),
        };
        let peers = Roster::default();
        let listener = tokio::spawn(listen(socket, acceptor, peers.clone(), Arc::new(receive)));
        Ok(Self(Arc::new(Server {
            endpoint,
            peers,
            listener,
        })))
    }

    pub fn port(&self) -> u16 {
        self.0.endpoint.address.port()
    }

    pub fn advertisement(&self) -> Vec<u8> {
        let mut ad = vec![1];
        ad.extend(self.port().to_be_bytes());
        ad.extend(self.0.endpoint.hash);
        ad
    }

    pub fn introduction(id: Uuid, endpoint: &DirectEndpoint, key: [u8; 32]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(99);
        frame.push(INTRODUCTION);
        frame.extend(id.to_bytes_le());
        frame.extend(endpoint.address.ip().octets());
        frame.extend(endpoint.address.port().to_be_bytes());
        frame.extend(endpoint.hash);
        frame.extend(key);
        frame
    }

    pub fn introduce(&self, frame: &[u8]) {
        if frame.len() != 99 || frame[0] != INTRODUCTION {
            return;
        }
        let id = Uuid::from_bytes_le(frame[1..17].try_into().unwrap());
        let ip = Ipv6Addr::from(<[u8; 16]>::try_from(&frame[17..33]).unwrap());
        let port = u16::from_be_bytes([frame[33], frame[34]]);
        let local_test = self.0.endpoint.address.ip().is_loopback() && ip.is_loopback();
        if id.is_nil() || port == 0 || (!local_test && ip.octets()[0] & 0xe0 != 0x20) {
            return;
        }
        let mut peers = self.0.peers.write();
        if peers.len() >= usize::from(crate::ROOM_CAPACITY - 1) {
            return;
        }
        peers.entry(id).or_insert_with(|| {
            Arc::new(Peer {
                endpoint: DirectEndpoint {
                    address: SocketAddrV6::new(ip, port, 0, 0),
                    hash: frame[35..67].try_into().unwrap(),
                },
                key: frame[67..].try_into().unwrap(),
                connection: Mutex::default(),
            })
        });
    }

    pub fn keep_peers(&self, allowed: &[Uuid]) {
        self.0.peers.write().retain(|id, _| allowed.contains(id));
    }

    pub async fn try_send(&self, id: Uuid, frame: &[u8]) -> bool {
        if !valid_data(frame) || frame[1..17] != id.to_bytes_le() {
            return false;
        }
        let Some(peer) = self.0.peers.read().get(&id).cloned() else {
            return false;
        };
        let mut state = peer.connection.lock().await;
        if matches!(*state, Connection::Relay) {
            return false;
        }
        // A cancelled or failed write can leave a partial TLS record. Never
        // reuse that connection, and allow re-sending this frame via the host.
        let prior = std::mem::replace(&mut *state, Connection::Relay);
        let send = async {
            let mut stream = match prior {
                Connection::Fresh => connect(&peer).await?,
                Connection::Open(stream) => stream,
                Connection::Relay => unreachable!(),
            };
            ensure!(authorized(&self.0.peers, id, &peer));
            stream.write_u16(frame.len() as u16).await?;
            stream.write_all(frame).await?;
            stream.flush().await?;
            ensure!(stream.read_u8().await? == 1);
            Ok::<_, anyhow::Error>(stream)
        };
        if let Ok(Ok(stream)) = timeout(Duration::from_secs(2), send).await {
            *state = Connection::Open(stream);
            true
        } else {
            false
        }
    }
}

fn authorized(peers: &Roster, id: Uuid, peer: &Arc<Peer>) -> bool {
    peers
        .read()
        .get(&id)
        .is_some_and(|entry| Arc::ptr_eq(entry, peer))
}

fn valid_data(frame: &[u8]) -> bool {
    frame.len() > HEADER + 8 && frame.len() <= MAX_FRAME && frame[0] == TAG && frame[17] == DATA
}

async fn connect(peer: &Peer) -> Result<Box<TlsStream<TcpStream>>> {
    let client = crate::platform::connect(peer.endpoint.address).await?;
    client.set_nodelay(true)?;
    let mut stream = tls::connector(ALPN, Some(peer.endpoint.hash))
        .connect("bridgeroom".try_into()?, client)
        .await?;
    ensure!(stream.get_ref().1.alpn_protocol() == Some(ALPN));
    stream.write_all(&peer.key).await?;
    stream.flush().await?;
    ensure!(stream.read_u8().await? == 1);
    Ok(Box::new(stream))
}

async fn listen(socket: TcpListener, acceptor: TlsAcceptor, peers: Roster, receive: Receive) {
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            biased;
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {}
            accepted = socket.accept() => {
                let Ok((client, _)) = accepted else { break };
                if tasks.len() < MAX_CONNECTIONS {
                    tasks.spawn(handle(client, acceptor.clone(), peers.clone(), receive.clone()));
                }
            }
        }
    }
}

async fn handle(
    client: TcpStream,
    acceptor: TlsAcceptor,
    peers: Roster,
    receive: Receive,
) -> Result<()> {
    client.set_nodelay(true)?;
    let handshake = async {
        let mut stream = acceptor.accept(client).await?;
        ensure!(stream.get_ref().1.alpn_protocol() == Some(ALPN));
        let mut key = [0u8; 32];
        stream.read_exact(&mut key).await?;
        let (id, peer) = peers
            .read()
            .iter()
            .find(|(_, peer)| bool::from(peer.key.ct_eq(&key)))
            .map(|(id, peer)| (*id, peer.clone()))
            .context("直连身份无效。")?;
        stream.write_u8(1).await?;
        stream.flush().await?;
        Ok::<_, anyhow::Error>((stream, id, peer))
    };
    let (mut stream, id, peer) = timeout(Duration::from_secs(4), handshake).await??;
    loop {
        let next = async {
            let len = usize::from(stream.read_u16().await?);
            ensure!(len > HEADER + 8 && len <= MAX_FRAME);
            let mut frame = vec![0; len];
            stream.read_exact(&mut frame).await?;
            ensure!(valid_data(&frame) && authorized(&peers, id, &peer));
            // Only the key negotiated over the room TLS channel identifies the sender.
            frame[1..17].copy_from_slice(&id.to_bytes_le());
            ensure!(receive(id, frame));
            stream.write_u8(1).await?;
            stream.flush().await?;
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(180), next).await??;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn authenticated_direct_transfer_and_revocation() {
        let sender = Uuid::new_v4();
        let receiver = Uuid::new_v4();
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let a = DirectFiles::start(Ipv6Addr::LOCALHOST, |_, _| false)
            .await
            .unwrap();
        let b = DirectFiles::start(Ipv6Addr::LOCALHOST, move |from, packet| {
            tx.try_send((from, packet)).is_ok()
        })
        .await
        .unwrap();
        let key = [7; 32];
        let mut packet = vec![0; HEADER + 9];
        packet[0] = TAG;
        packet[1..17].copy_from_slice(&receiver.to_bytes_le());
        packet[17] = DATA;
        let mut forged = b.0.endpoint.clone();
        forged.hash[0] ^= 1;
        b.introduce(&DirectFiles::introduction(sender, &a.0.endpoint, key));
        a.introduce(&DirectFiles::introduction(receiver, &forged, key));
        assert!(!a.try_send(receiver, &packet).await);
        a.keep_peers(&[]);
        a.introduce(&DirectFiles::introduction(receiver, &b.0.endpoint, key));
        assert!(a.try_send(receiver, &packet).await);
        let (from, frame) = rx.try_recv().unwrap();
        assert_eq!(from, sender);
        assert_eq!(frame[1..17], sender.to_bytes_le());
        b.keep_peers(&[]);
        assert!(!a.try_send(receiver, &packet).await);
        assert!(rx.try_recv().is_err());
    }
}
