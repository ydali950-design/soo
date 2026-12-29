//! Authenticated protocol boundary. Only plaintext payload crosses this boundary.
use crate::{
    Error,
    model::{Endpoint, Transport},
};
use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};

pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}
pub type BoxIo = Box<dyn Io>;

#[async_trait]
pub trait PacketReader: Send {
    /// None is orderly end of the association; an empty packet remains Some(vec![]).
    async fn read_packet(&mut self) -> Result<Option<Vec<u8>>, Error>;
}

#[async_trait]
pub trait PacketWriter: Send {
    async fn write_packet(&mut self, payload: &[u8]) -> Result<(), Error>;
    async fn shutdown(&mut self) -> Result<(), Error>;
}

pub enum Channel {
    Tcp(BoxIo),
    Udp {
        reader: Box<dyn PacketReader>,
        writer: Box<dyn PacketWriter>,
    },
}

pub struct Session {
    pub user_id: u64,
    pub destination: Endpoint,
    pub transport: Transport,
    pub channel: Channel,
}
