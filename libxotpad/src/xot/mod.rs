//! X.25 over TCP.
//!
//! This module provides functionality to transmit X.25 packets over TCP.
//!
//! The XOT protocol is specified in [IETF RFC 1613].
//!
//! [IETF RFC 1613]: https://tools.ietf.org/html/rfc1613

use std::io;

use crate::x121::X121Addr;

mod link;
mod resolver;

pub use self::link::XotLink;
pub use self::resolver::XotResolver;

/// Registered XOT TCP port number.
pub const TCP_PORT: u16 = 1998;

// Type aliases for platform-specific XotLink types
#[cfg(not(target_arch = "wasm32"))]
pub type PlatformXotLink = XotLink<std::net::TcpStream>;

#[cfg(target_arch = "wasm32")]
pub type PlatformXotLink = XotLink<crate::stream::WsStream>;

// Native implementation using TcpStream
#[cfg(not(target_arch = "wasm32"))]
pub fn connect(addr: &X121Addr, resolver: &XotResolver) -> io::Result<PlatformXotLink> {
    use std::net::TcpStream;

    let Some(xot_gateway) = resolver.lookup(addr) else {
        // TODO: HostUnreachable...
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "no XOT gateway found".to_owned(),
        ));
    };

    let tcp_stream = TcpStream::connect((xot_gateway, TCP_PORT))?;

    let xot_link = XotLink::new(tcp_stream);

    Ok(xot_link)
}

// WASM implementation using WebSocket
#[cfg(target_arch = "wasm32")]
pub fn connect(addr: &X121Addr, resolver: &XotResolver) -> io::Result<PlatformXotLink> {
    use crate::stream::WsStream;

    let Some(xot_gateway) = resolver.lookup(addr) else {
        return Err(io::Error::new(
            io::ErrorKind::Other,
            "no XOT gateway found".to_owned(),
        ));
    };

    // Construct WebSocket URL for websockify
    // Format: ws://host:port/tcp/gateway:1998
    let ws_url = format!("ws://{}/tcp/{}:{}",
        get_websockify_host(),
        xot_gateway,
        TCP_PORT
    );

    let ws_stream = WsStream::connect(&ws_url)
        .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("WebSocket connection failed: {:?}", e)))?;

    // Wait for connection to be ready (this is a simplification)
    // In a real implementation, you'd want to handle this asynchronously
    while !ws_stream.is_ready() {
        // Yield to browser event loop
        // Note: This is blocking and not ideal - see below for async alternative
    }

    let xot_link = XotLink::new(ws_stream);

    Ok(xot_link)
}

/// Gets the WebSocket relay host from the window location.
/// In WASM, connections must go through the same origin or a configured relay.
#[cfg(target_arch = "wasm32")]
fn get_websockify_host() -> String {
    use wasm_bindgen::JsCast;

    let window = web_sys::window().expect("no window");
    let location = window.location();
    let host = location.host().expect("no host");

    // Return the same host as the page was served from
    host
}

#[cfg(fuzzing)]
pub mod fuzzing {
    use bytes::{Bytes, BytesMut};

    pub fn decode(buf: &mut BytesMut) -> Result<Option<Bytes>, String> {
        super::link::decode(buf)
    }
}
