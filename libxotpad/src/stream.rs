//! Stream abstraction for cross-platform networking.
//!
//! This module provides a trait-based abstraction over network streams
//! to support both native TCP sockets and WebSocket connections in WASM.

use std::io;

/// A bidirectional network stream that can send and receive bytes.
#[cfg(not(target_arch = "wasm32"))]
pub trait Stream: Send {
    /// Reads data from the stream into the provided buffer.
    ///
    /// Returns the number of bytes read, or 0 if the stream is closed.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// Writes all data from the buffer to the stream.
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;

    /// Shuts down the stream for both reading and writing.
    fn shutdown(&mut self) -> io::Result<()>;

    /// Sets the TCP_NODELAY option (no-op on non-TCP streams).
    fn set_nodelay(&self, nodelay: bool) -> io::Result<()>;
}

/// A bidirectional network stream that can send and receive bytes.
/// WASM version doesn't require Send since WASM is single-threaded.
#[cfg(target_arch = "wasm32")]
pub trait Stream {
    /// Reads data from the stream into the provided buffer.
    ///
    /// Returns the number of bytes read, or 0 if the stream is closed.
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize>;

    /// Writes all data from the buffer to the stream.
    fn write_all(&mut self, buf: &[u8]) -> io::Result<()>;

    /// Shuts down the stream for both reading and writing.
    fn shutdown(&mut self) -> io::Result<()>;

    /// Sets the TCP_NODELAY option (no-op on non-TCP streams).
    fn set_nodelay(&self, nodelay: bool) -> io::Result<()>;
}

// Native implementation using std::net::TcpStream
#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::*;
    use std::io::{Read, Write};
    use std::net::{Shutdown, TcpStream};

    impl Stream for TcpStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            Read::read(self, buf)
        }

        fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
            Write::write_all(self, buf)
        }

        fn shutdown(&mut self) -> io::Result<()> {
            TcpStream::shutdown(self, Shutdown::Both)
        }

        fn set_nodelay(&self, nodelay: bool) -> io::Result<()> {
            TcpStream::set_nodelay(self, nodelay)
        }
    }
}

// WASM implementation using WebSocket
#[cfg(target_arch = "wasm32")]
mod wasm {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wasm_bindgen::prelude::*;
    use wasm_bindgen::JsCast;
    use web_sys::{BinaryType, ErrorEvent, MessageEvent, WebSocket};

    /// WebSocket-based stream for WASM environments.
    ///
    /// This connects to a websockify-compatible server that relays
    /// TCP connections over WebSocket.
    pub struct WsStream {
        ws: WebSocket,
        recv_queue: Rc<RefCell<VecDeque<u8>>>,
        error: Rc<RefCell<Option<String>>>,
        closed: Rc<RefCell<bool>>,
    }

    impl WsStream {
        /// Creates a new WebSocket stream.
        ///
        /// The URL should point to a websockify server that will relay
        /// the TCP connection. For example: "ws://localhost:8080/tcp/gateway:1998"
        pub fn connect(url: &str) -> Result<Self, JsValue> {
            let ws = WebSocket::new(url)?;
            ws.set_binary_type(BinaryType::Arraybuffer);

            let recv_queue = Rc::new(RefCell::new(VecDeque::new()));
            let error = Rc::new(RefCell::new(None));
            let closed = Rc::new(RefCell::new(false));

            // Set up message handler
            {
                let recv_queue = Rc::clone(&recv_queue);
                let onmessage = Closure::wrap(Box::new(move |e: MessageEvent| {
                    if let Ok(arraybuf) = e.data().dyn_into::<js_sys::ArrayBuffer>() {
                        let array = js_sys::Uint8Array::new(&arraybuf);
                        let mut queue = recv_queue.borrow_mut();
                        for byte in array.to_vec() {
                            queue.push_back(byte);
                        }
                    }
                }) as Box<dyn FnMut(MessageEvent)>);
                ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
                onmessage.forget();
            }

            // Set up error handler
            {
                let error = Rc::clone(&error);
                let onerror = Closure::wrap(Box::new(move |e: ErrorEvent| {
                    *error.borrow_mut() = Some(format!("WebSocket error: {:?}", e));
                }) as Box<dyn FnMut(ErrorEvent)>);
                ws.set_onerror(Some(onerror.as_ref().unchecked_ref()));
                onerror.forget();
            }

            // Set up close handler
            {
                let closed = Rc::clone(&closed);
                let onclose = Closure::wrap(Box::new(move |_e: web_sys::CloseEvent| {
                    *closed.borrow_mut() = true;
                }) as Box<dyn FnMut(web_sys::CloseEvent)>);
                ws.set_onclose(Some(onclose.as_ref().unchecked_ref()));
                onclose.forget();
            }

            Ok(WsStream {
                ws,
                recv_queue,
                error,
                closed,
            })
        }

        /// Checks if the WebSocket is ready for communication.
        pub fn is_ready(&self) -> bool {
            self.ws.ready_state() == WebSocket::OPEN
        }

        /// Gets the WebSocket ready state.
        pub fn ready_state(&self) -> u16 {
            self.ws.ready_state()
        }
    }

    impl Stream for WsStream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            // Check for errors
            if let Some(err) = self.error.borrow_mut().take() {
                return Err(io::Error::new(io::ErrorKind::Other, err));
            }

            // Check if closed
            if *self.closed.borrow() && self.recv_queue.borrow().is_empty() {
                return Ok(0);
            }

            let mut queue = self.recv_queue.borrow_mut();
            let mut count = 0;

            for i in 0..buf.len() {
                if let Some(byte) = queue.pop_front() {
                    buf[i] = byte;
                    count += 1;
                } else {
                    break;
                }
            }

            if count == 0 && !*self.closed.borrow() {
                // No data available yet, but connection is still open
                Err(io::Error::new(io::ErrorKind::WouldBlock, "no data available"))
            } else {
                Ok(count)
            }
        }

        fn write_all(&mut self, buf: &[u8]) -> io::Result<()> {
            if let Some(err) = self.error.borrow_mut().take() {
                return Err(io::Error::new(io::ErrorKind::Other, err));
            }

            if *self.closed.borrow() {
                return Err(io::Error::new(io::ErrorKind::BrokenPipe, "connection closed"));
            }

            self.ws
                .send_with_u8_array(buf)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("{:?}", e)))
        }

        fn shutdown(&mut self) -> io::Result<()> {
            self.ws
                .close()
                .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("{:?}", e)))
        }

        fn set_nodelay(&self, _nodelay: bool) -> io::Result<()> {
            // No-op for WebSocket
            Ok(())
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use wasm::WsStream;
