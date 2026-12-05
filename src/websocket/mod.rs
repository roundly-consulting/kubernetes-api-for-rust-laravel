//! `exec` over a WebSocket speaking `v4.channel.k8s.io`: a minimal RFC 6455 frame codec,
//! the channel demultiplexer, and the connection itself.

pub(crate) mod connection;
pub mod frame;
pub mod parser;
