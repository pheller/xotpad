//! Async WASM-specific implementation for X.25 PAD.
//!
//! This module provides a simplified async implementation for WASM environments
//! that doesn't rely on threads. It's separate from the native threaded implementation.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::JsFuture;

use bytes::{Bytes, BytesMut};
use std::cell::RefCell;
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;

use crate::stream::WsStream;
use crate::x121::X121Addr;
use crate::x25::facility::X25Facility;
use crate::x25::packet::{
    X25CallRequest, X25ClearConfirm, X25ClearRequest, X25Data, X25Packet, X25ReceiveReady,
    X25ResetConfirm,
};
use crate::x25::X25Params;
use crate::x29::X29PadMessage;
use crate::xot::XotLink;

/// Async X.25 connection for WASM environments.
#[derive(Clone)]
pub struct WasmConnection {
    link: Rc<RefCell<XotLink<WsStream>>>,
    channel: u16,
    params: X25Params,
    state: Rc<RefCell<ConnectionState>>,
    recv_buffer: Rc<RefCell<VecDeque<u8>>>,
    recv_seq: Rc<RefCell<u8>>, // P(R) - next expected receive sequence number
    send_seq: Rc<RefCell<u8>>, // P(S) - next send sequence number
    param_updates: Rc<RefCell<Option<Vec<(u8, u8)>>>>, // Pending X.29 local parameter updates (Set/SetRead)
    remote_param_updates: Rc<RefCell<Option<Vec<(u8, u8)>>>>, // Pending X.29 remote parameter indications (Indicate)
    on_packet: Rc<RefCell<Option<js_sys::Function>>>, // Packet inspection callback
}

#[derive(Debug, Clone, PartialEq)]
enum ConnectionState {
    Idle,
    Calling,
    Connected,
    Clearing,
    Closed,
}

impl WasmConnection {
    /// Creates a new WASM connection with the given link and parameters.
    pub fn new(link: XotLink<WsStream>, channel: u16, params: X25Params) -> Self {
        WasmConnection {
            link: Rc::new(RefCell::new(link)),
            channel,
            params,
            state: Rc::new(RefCell::new(ConnectionState::Idle)),
            recv_buffer: Rc::new(RefCell::new(VecDeque::new())),
            recv_seq: Rc::new(RefCell::new(0)),
            send_seq: Rc::new(RefCell::new(0)),
            param_updates: Rc::new(RefCell::new(None)),
            remote_param_updates: Rc::new(RefCell::new(None)),
            on_packet: Rc::new(RefCell::new(None)),
        }
    }

    /// Sets the callback for packet inspection.
    pub fn set_packet_callback(&self, callback: Option<js_sys::Function>) {
        *self.on_packet.borrow_mut() = callback;
    }

    /// Emits packet information to the JavaScript callback.
    #[cfg(target_arch = "wasm32")]
    fn emit_packet_info(&self, direction: &str, packet_bytes: &[u8]) {
        if let Some(callback) = self.on_packet.borrow().as_ref() {
            // Convert packet bytes to JavaScript Uint8Array
            let bytes_array = js_sys::Uint8Array::new_with_length(packet_bytes.len() as u32);
            bytes_array.copy_from(packet_bytes);

            // Extract GFI and channel from header (first 2 bytes)
            let gfi = if packet_bytes.len() >= 1 {
                (packet_bytes[0] & 0xf0) >> 4
            } else {
                0
            };
            let channel = if packet_bytes.len() >= 2 {
                ((u16::from(packet_bytes[0]) & 0x0f) << 8) | u16::from(packet_bytes[1])
            } else {
                0
            };

            // Decode packet to get type and details
            let (packet_type, details) = match X25Packet::decode(Bytes::copy_from_slice(packet_bytes)) {
                Ok(X25Packet::CallRequest(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"called".into(), &p.called_addr.to_string().into()).unwrap();
                    js_sys::Reflect::set(&obj, &"calling".into(), &p.calling_addr.to_string().into()).unwrap();

                    // Format facilities as a string
                    let facilities_str = if p.facilities.is_empty() {
                        "None".to_string()
                    } else {
                        format!("{} facilities", p.facilities.len())
                    };
                    js_sys::Reflect::set(&obj, &"facilities".into(), &facilities_str.into()).unwrap();

                    // Call user data
                    let cud_len = p.call_user_data.len();
                    js_sys::Reflect::set(&obj, &"call_user_data_len".into(), &(cud_len as u32).into()).unwrap();

                    ("CallRequest", obj)
                }
                Ok(X25Packet::CallAccept(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"called".into(), &p.called_addr.to_string().into()).unwrap();
                    js_sys::Reflect::set(&obj, &"calling".into(), &p.calling_addr.to_string().into()).unwrap();

                    // Format facilities as a string
                    let facilities_str = if p.facilities.is_empty() {
                        "None".to_string()
                    } else {
                        format!("{} facilities", p.facilities.len())
                    };
                    js_sys::Reflect::set(&obj, &"facilities".into(), &facilities_str.into()).unwrap();

                    ("CallAccept", obj)
                }
                Ok(X25Packet::ClearRequest(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"cause".into(), &(p.cause_code as u32).into()).unwrap();
                    js_sys::Reflect::set(&obj, &"diag".into(), &(p.diagnostic_code as u32).into()).unwrap();
                    ("ClearRequest", obj)
                }
                Ok(X25Packet::ClearConfirm(_)) => ("ClearConfirm", js_sys::Object::new()),
                Ok(X25Packet::Data(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"PS".into(), &(p.send_seq as u32).into()).unwrap();
                    js_sys::Reflect::set(&obj, &"PR".into(), &(p.recv_seq as u32).into()).unwrap();
                    js_sys::Reflect::set(&obj, &"Q".into(), &p.qualifier.into()).unwrap();
                    js_sys::Reflect::set(&obj, &"D".into(), &p.delivery.into()).unwrap();
                    js_sys::Reflect::set(&obj, &"M".into(), &p.more.into()).unwrap();
                    js_sys::Reflect::set(&obj, &"len".into(), &(p.user_data.len() as u32).into()).unwrap();

                    // If Q-bit is set, try to parse as X.29 PAD message
                    if p.qualifier {
                        match X29PadMessage::decode(p.user_data.clone()) {
                            Ok(X29PadMessage::Set(params)) => {
                                js_sys::Reflect::set(&obj, &"x29_type".into(), &"Set".into()).unwrap();
                                js_sys::Reflect::set(&obj, &"x29_params".into(), &(params.len() as u32).into()).unwrap();
                            }
                            Ok(X29PadMessage::Read(params)) => {
                                js_sys::Reflect::set(&obj, &"x29_type".into(), &"Read".into()).unwrap();
                                js_sys::Reflect::set(&obj, &"x29_params".into(), &(params.len() as u32).into()).unwrap();
                            }
                            Ok(X29PadMessage::SetRead(params)) => {
                                js_sys::Reflect::set(&obj, &"x29_type".into(), &"SetRead".into()).unwrap();
                                js_sys::Reflect::set(&obj, &"x29_params".into(), &(params.len() as u32).into()).unwrap();
                            }
                            Ok(X29PadMessage::Indicate(params)) => {
                                js_sys::Reflect::set(&obj, &"x29_type".into(), &"Indicate".into()).unwrap();
                                js_sys::Reflect::set(&obj, &"x29_params".into(), &(params.len() as u32).into()).unwrap();
                            }
                            Ok(X29PadMessage::ClearInvitation) => {
                                js_sys::Reflect::set(&obj, &"x29_type".into(), &"ClearInvitation".into()).unwrap();
                            }
                            Err(_) => {
                                // Not a valid X.29 message
                            }
                        }
                    }

                    ("Data", obj)
                }
                Ok(X25Packet::ReceiveReady(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"PR".into(), &(p.recv_seq as u32).into()).unwrap();
                    ("RR", obj)
                }
                Ok(X25Packet::ReceiveNotReady(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"PR".into(), &(p.recv_seq as u32).into()).unwrap();
                    ("RNR", obj)
                }
                Ok(X25Packet::ResetRequest(ref p)) => {
                    let obj = js_sys::Object::new();
                    js_sys::Reflect::set(&obj, &"cause".into(), &(p.cause_code as u32).into()).unwrap();
                    js_sys::Reflect::set(&obj, &"diag".into(), &(p.diagnostic_code as u32).into()).unwrap();
                    ("ResetRequest", obj)
                }
                Ok(X25Packet::ResetConfirm(_)) => ("ResetConfirm", js_sys::Object::new()),
                _ => ("Unknown", js_sys::Object::new()),
            };

            // Create packet info object
            let info = js_sys::Object::new();
            js_sys::Reflect::set(&info, &"direction".into(), &direction.into()).unwrap();
            js_sys::Reflect::set(&info, &"timestamp".into(), &js_sys::Date::now().into()).unwrap();
            js_sys::Reflect::set(&info, &"type".into(), &packet_type.into()).unwrap();
            js_sys::Reflect::set(&info, &"gfi".into(), &(gfi as u32).into()).unwrap();
            js_sys::Reflect::set(&info, &"channel".into(), &(channel as u32).into()).unwrap();
            js_sys::Reflect::set(&info, &"details".into(), &details).unwrap();
            js_sys::Reflect::set(&info, &"size".into(), &(packet_bytes.len() as u32).into()).unwrap();
            js_sys::Reflect::set(&info, &"bytes".into(), &bytes_array).unwrap();

            // Call the callback
            let _ = callback.call1(&wasm_bindgen::JsValue::NULL, &info);
        }
    }

    /// Initiates a call to the specified X.121 address.
    ///
    /// Returns a Future that resolves when the call is accepted or rejects on error.
    #[cfg(target_arch = "wasm32")]
    pub async fn call(&self, addr: &X121Addr, call_user_data: &[u8]) -> Result<(), JsValue> {
        *self.state.borrow_mut() = ConnectionState::Calling;

        // Build and send Call Request packet
        let call_request = self.build_call_request(addr, call_user_data);
        let mut buf = BytesMut::new();
        call_request.encode(&mut buf)
            .map_err(|e| JsValue::from_str(&format!("Failed to encode call request: {}", e)))?;

        self.send_packet(&buf)
            .await
            .map_err(|e| JsValue::from_str(&format!("Failed to send call request: {}", e)))?;

        // Wait for Call Accept
        let response = self
            .recv_packet()
            .await
            .map_err(|e| JsValue::from_str(&format!("Failed to receive response: {}", e)))?;

        match X25Packet::decode(response) {
            Ok(X25Packet::CallAccept(accept)) => {
                // Extract negotiated parameters from facilities
                let mut params = self.params.clone();
                for facility in &accept.facilities {
                    match facility {
                        X25Facility::PacketSize { from_called, from_calling } => {
                            params.recv_packet_size = *from_calling;
                            params.send_packet_size = *from_called;
                        }
                        X25Facility::WindowSize { from_called, from_calling } => {
                            params.recv_window_size = *from_calling;
                            params.send_window_size = *from_called;
                        }
                        _ => {} // Ignore other facilities
                    }
                }

                *self.state.borrow_mut() = ConnectionState::Connected;
                Ok(())
            }
            Ok(X25Packet::ClearRequest(clear)) => {
                *self.state.borrow_mut() = ConnectionState::Closed;
                Err(JsValue::from_str(&format!(
                    "Call rejected: cause={}, diag={}",
                    clear.cause_code, clear.diagnostic_code
                )))
            }
            Ok(other) => Err(JsValue::from_str(&format!(
                "Unexpected packet type: {:?}",
                other
            ))),
            Err(e) => Err(JsValue::from_str(&format!("Failed to decode packet: {}", e))),
        }
    }

    /// Sends data to the remote host.
    #[cfg(target_arch = "wasm32")]
    pub async fn send(&self, data: &[u8]) -> Result<(), JsValue> {
        if *self.state.borrow() != ConnectionState::Connected {
            return Err(JsValue::from_str("Not connected"));
        }

        // Fragment data into X.25 packets if needed
        let max_data_size = self.params.send_packet_size as usize - 3; // Account for X.25 header

        for chunk in data.chunks(max_data_size) {
            let more = chunk.len() == max_data_size && !chunk.is_empty();

            // Get current send sequence and increment it
            let current_send_seq = *self.send_seq.borrow();
            let next_send_seq = (current_send_seq + 1) % 8;
            *self.send_seq.borrow_mut() = next_send_seq;

            let data_packet = X25Data {
                channel: self.channel,
                qualifier: false,
                delivery: false,
                modulo: self.params.modulo,
                send_seq: current_send_seq,
                recv_seq: *self.recv_seq.borrow(),
                user_data: Bytes::copy_from_slice(chunk),
                more,
            };

            let mut buf = BytesMut::new();
            data_packet.encode(&mut buf)
                .map_err(|e| JsValue::from_str(&format!("Failed to encode data packet: {}", e)))?;
            self.send_packet(&buf)
                .await
                .map_err(|e| JsValue::from_str(&format!("Failed to send data: {}", e)))?;
        }

        Ok(())
    }

    /// Receives data from the remote host.
    ///
    /// Returns None if no data is available yet.
    #[cfg(target_arch = "wasm32")]
    pub async fn recv(&self) -> Result<Option<Bytes>, JsValue> {
        let state = self.state.borrow().clone();

        // Allow receiving packets while Connected or Clearing (to receive ClearConfirm)
        if state != ConnectionState::Connected && state != ConnectionState::Clearing {
            return Ok(None);
        }

        // Check if we have buffered data
        {
            let mut buffer = self.recv_buffer.borrow_mut();
            if !buffer.is_empty() {
                let data: Vec<u8> = buffer.drain(..).collect();
                return Ok(Some(Bytes::from(data)));
            }
        }

        // Try to receive a packet (non-blocking)
        match self.try_recv_packet().await {
            Ok(Some(packet_bytes)) => {
                // Log packet reception for debugging
                web_sys::console::log_1(&JsValue::from_str(&format!(
                    "Received packet ({} bytes)",
                    packet_bytes.len()
                )));

                match X25Packet::decode(packet_bytes) {
                    Ok(X25Packet::Data(data)) => {
                        // Increment recv_seq and send RR
                        let new_seq = (*self.recv_seq.borrow() + 1) % 8;
                        *self.recv_seq.borrow_mut() = new_seq;
                        self.send_rr().await
                            .map_err(|e| JsValue::from_str(&format!("Failed to send RR: {}", e)))?;

                        // Check if this is an X.29 message (Q bit set)
                        if data.qualifier {
                            self.handle_x29_message(&data.user_data).await?;
                            Ok(None) // X.29 messages don't produce user data
                        } else {
                            // Regular data
                            self.recv_buffer.borrow_mut().extend(&data.user_data);

                            // Return the data
                            let mut buffer = self.recv_buffer.borrow_mut();
                            let data: Vec<u8> = buffer.drain(..).collect();
                            Ok(Some(Bytes::from(data)))
                        }
                    }
                    Ok(X25Packet::ClearRequest(clear)) => {
                        web_sys::console::log_1(&JsValue::from_str(&format!(
                            "Received ClearRequest: cause={}, diag={}",
                            clear.cause_code, clear.diagnostic_code
                        )));

                        // Send ClearConfirm
                        self.send_clear_confirm().await
                            .map_err(|e| JsValue::from_str(&format!("Failed to send ClearConfirm: {}", e)))?;

                        *self.state.borrow_mut() = ConnectionState::Closed;

                        // Return X.28 format clear status with cause and diagnostic codes
                        Err(JsValue::from_str(&format!("CLR REMOTE C:{} D:{}", clear.cause_code, clear.diagnostic_code)))
                    }
                    Ok(X25Packet::ReceiveReady(_)) | Ok(X25Packet::ReceiveNotReady(_)) => {
                        // Acknowledgment, no data
                        Ok(None)
                    }
                    Ok(X25Packet::ResetRequest(reset)) => {
                        // Remote is requesting to reset the VC - acknowledge it
                        web_sys::console::log_1(&JsValue::from_str(&format!(
                            "Received ResetRequest: cause={}, diag={}",
                            reset.cause_code, reset.diagnostic_code
                        )));
                        self.send_reset_confirm().await
                            .map_err(|e| JsValue::from_str(&format!("Failed to send ResetConfirm: {}", e)))?;
                        // Reset both send and receive sequence numbers
                        *self.recv_seq.borrow_mut() = 0;
                        *self.send_seq.borrow_mut() = 0;
                        Ok(None)
                    }
                    Ok(X25Packet::ClearConfirm(_)) => {
                        // Remote has confirmed our Clear Request
                        web_sys::console::log_1(&JsValue::from_str("Received ClearConfirm"));

                        *self.state.borrow_mut() = ConnectionState::Closed;

                        // Return X.28 format clear confirmation
                        Err(JsValue::from_str("CLR CONF"))
                    }
                    Ok(other) => {
                        // Other packet types - ignore for now
                        web_sys::console::log_1(&JsValue::from_str(&format!(
                            "Ignoring packet type: {:?}",
                            other
                        )));
                        Ok(None)
                    }
                    Err(e) => Err(JsValue::from_str(&format!("Failed to decode packet: {}", e))),
                }
            }
            Ok(None) => Ok(None),
            Err(e) => Err(JsValue::from_str(&format!("Failed to receive packet: {}", e))),
        }
    }

    /// Clears the connection.
    #[cfg(target_arch = "wasm32")]
    pub async fn clear(&self) -> Result<(), JsValue> {
        if *self.state.borrow() == ConnectionState::Closed {
            return Ok(());
        }

        *self.state.borrow_mut() = ConnectionState::Clearing;

        let clear_request = X25ClearRequest {
            channel: self.channel,
            modulo: self.params.modulo,
            cause_code: 0, // DTE originated
            diagnostic_code: 0,
            called_addr: self.params.addr.clone(),
            calling_addr: self.params.addr.clone(),
            facilities: vec![],
            clear_user_data: Bytes::new(),
        };

        let mut buf = BytesMut::new();
        clear_request.encode(&mut buf)
            .map_err(|e| JsValue::from_str(&format!("Failed to encode clear request: {}", e)))?;
        self.send_packet(&buf)
            .await
            .map_err(|e| JsValue::from_str(&format!("Failed to send clear request: {}", e)))?;

        *self.state.borrow_mut() = ConnectionState::Closed;
        Ok(())
    }

    /// Sends an X.29 Clear Invitation to the remote PAD.
    #[cfg(target_arch = "wasm32")]
    pub async fn send_clear_invitation(&self) -> Result<(), JsValue> {
        let message = X29PadMessage::ClearInvitation;
        self.send_x29_message(&message).await
    }

    /// Sends an X.29 Read message to request remote PAD parameters.
    /// The response will be delivered via the onParams callback.
    #[cfg(target_arch = "wasm32")]
    pub async fn read_remote_params(&self, params: Vec<u8>) -> Result<(), JsValue> {
        let message = X29PadMessage::Read(params);
        self.send_x29_message(&message).await
    }

    /// Sends an X.29 SetRead message to set and read back remote PAD parameters.
    /// The response will be delivered via the onParams callback.
    #[cfg(target_arch = "wasm32")]
    pub async fn setread_remote_params(&self, params: Vec<(u8, u8)>) -> Result<(), JsValue> {
        let message = X29PadMessage::SetRead(params);
        self.send_x29_message(&message).await
    }

    /// Retrieves and clears any pending local PAD parameter updates from X.29 Set/SetRead messages.
    ///
    /// Returns Some(params) if parameters were updated, None otherwise.
    /// After calling this, the parameter updates are cleared.
    #[cfg(target_arch = "wasm32")]
    pub fn take_param_updates(&self) -> Option<Vec<(u8, u8)>> {
        self.param_updates.borrow_mut().take()
    }

    /// Retrieves and clears any pending remote PAD parameter indications from X.29 Indicate messages.
    ///
    /// Returns Some(params) if remote parameters were received, None otherwise.
    /// After calling this, the remote parameter updates are cleared.
    #[cfg(target_arch = "wasm32")]
    pub fn take_remote_param_updates(&self) -> Option<Vec<(u8, u8)>> {
        self.remote_param_updates.borrow_mut().take()
    }

    fn build_call_request(&self, addr: &X121Addr, call_user_data: &[u8]) -> X25CallRequest {
        let mut facilities = vec![];

        // Always add packet size facility (required for PAD calls)
        facilities.push(X25Facility::PacketSize {
            from_called: self.params.send_packet_size,
            from_calling: self.params.recv_packet_size,
        });

        // Always add window size facility (required for PAD calls)
        facilities.push(X25Facility::WindowSize {
            from_called: self.params.send_window_size,
            from_calling: self.params.recv_window_size,
        });

        X25CallRequest {
            channel: self.channel,
            modulo: self.params.modulo,
            calling_addr: self.params.addr.clone(),
            called_addr: addr.clone(),
            facilities,
            call_user_data: Bytes::copy_from_slice(call_user_data),
        }
    }

    #[cfg(target_arch = "wasm32")]
    async fn send_packet(&self, packet: &[u8]) -> io::Result<()> {
        // Emit packet info for inspection
        self.emit_packet_info("send", packet);

        let mut link = self.link.borrow_mut();
        link.send(packet)?;
        Ok(())
    }

    #[cfg(target_arch = "wasm32")]
    async fn recv_packet(&self) -> io::Result<Bytes> {
        // This is a simplified blocking recv - in a real implementation,
        // you'd want to properly integrate with the browser event loop
        loop {
            let mut link = self.link.borrow_mut();
            match link.recv() {
                Ok(packet) => return Ok(packet),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    // Drop the borrow before yielding
                    drop(link);
                    // Yield to the browser event loop
                    yield_now().await;
                }
                Err(e) => return Err(e),
            }
        }
    }

    #[cfg(target_arch = "wasm32")]
    async fn try_recv_packet(&self) -> io::Result<Option<Bytes>> {
        let mut link = self.link.borrow_mut();
        match link.recv() {
            Ok(packet) => {
                // Emit packet info for inspection
                drop(link); // Drop borrow before calling emit
                self.emit_packet_info("recv", &packet);
                Ok(Some(packet))
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Sends an RR (Receive Ready) packet to acknowledge received data.
    #[cfg(target_arch = "wasm32")]
    async fn send_rr(&self) -> io::Result<()> {
        let rr = X25ReceiveReady {
            channel: self.channel,
            modulo: self.params.modulo,
            recv_seq: *self.recv_seq.borrow(),
        };

        let mut buf = BytesMut::new();
        rr.encode(&mut buf).map_err(io::Error::other)?;
        self.send_packet(&buf).await
    }

    /// Sends a Reset Confirm in response to a Reset Request.
    #[cfg(target_arch = "wasm32")]
    async fn send_reset_confirm(&self) -> io::Result<()> {
        let reset_conf = X25ResetConfirm {
            channel: self.channel,
            modulo: self.params.modulo,
        };

        let mut buf = BytesMut::new();
        reset_conf.encode(&mut buf).map_err(io::Error::other)?;
        self.send_packet(&buf).await
    }

    /// Sends a Clear Confirm in response to a Clear Request.
    #[cfg(target_arch = "wasm32")]
    async fn send_clear_confirm(&self) -> io::Result<()> {
        let clear_conf = X25ClearConfirm {
            channel: self.channel,
            modulo: self.params.modulo,
            called_addr: self.params.addr.clone(),
            calling_addr: self.params.addr.clone(),
            facilities: vec![],
        };

        let mut buf = BytesMut::new();
        clear_conf.encode(&mut buf).map_err(io::Error::other)?;
        self.send_packet(&buf).await
    }

    /// Handles X.29 PAD messages and responds appropriately.
    #[cfg(target_arch = "wasm32")]
    async fn handle_x29_message(&self, data: &[u8]) -> Result<(), JsValue> {
        let message = X29PadMessage::decode(Bytes::copy_from_slice(data))
            .map_err(|e| JsValue::from_str(&format!("Failed to decode X.29 message: {}", e)))?;

        web_sys::console::log_1(&JsValue::from_str(&format!("X.29 message: {:?}", message)));

        match message {
            X29PadMessage::Read(_params) => {
                // Server is asking for our PAD parameters
                // Send default parameters
                self.send_pad_parameters().await?;
            }
            X29PadMessage::SetRead(params) => {
                // Server is setting parameters and asking for confirmation
                // Store the parameter updates for JavaScript to retrieve
                *self.param_updates.borrow_mut() = Some(params.clone());
                // Echo them back
                self.send_pad_parameters_values(params).await?;
            }
            X29PadMessage::Set(params) => {
                // Server is setting parameters (no response needed)
                // Store the parameter updates for JavaScript to retrieve
                *self.param_updates.borrow_mut() = Some(params);
            }
            X29PadMessage::ClearInvitation => {
                // Remote PAD is requesting we disconnect
                web_sys::console::log_1(&JsValue::from_str("Received X.29 Clear Invitation"));

                // Send Clear Request to initiate disconnect
                *self.state.borrow_mut() = ConnectionState::Clearing;

                let clear_request = X25ClearRequest {
                    channel: self.channel,
                    modulo: self.params.modulo,
                    cause_code: 0, // DTE originated
                    diagnostic_code: 0,
                    called_addr: self.params.addr.clone(),
                    calling_addr: self.params.addr.clone(),
                    facilities: vec![],
                    clear_user_data: Bytes::new(),
                };

                let mut buf = BytesMut::new();
                clear_request.encode(&mut buf)
                    .map_err(|e| JsValue::from_str(&format!("Failed to encode clear request: {}", e)))?;

                web_sys::console::log_1(&JsValue::from_str("Sending Clear Request"));

                self.send_packet(&buf)
                    .await
                    .map_err(|e| JsValue::from_str(&format!("Failed to send clear request: {}", e)))?;

                web_sys::console::log_1(&JsValue::from_str("Clear Request sent successfully"));
            }
            X29PadMessage::Indicate(params) => {
                // Response to Read or SetRead - these are REMOTE parameter values
                // Store them separately so JavaScript can display them without modifying local params
                let param_values: Vec<(u8, u8)> = params.into_iter()
                    .filter_map(|(param, result)| result.ok().map(|value| (param, value)))
                    .collect();

                if !param_values.is_empty() {
                    *self.remote_param_updates.borrow_mut() = Some(param_values);
                }
            }
        }

        Ok(())
    }

    /// Sends default PAD parameters in response to a Read message.
    #[cfg(target_arch = "wasm32")]
    async fn send_pad_parameters(&self) -> Result<(), JsValue> {
        // Send common PAD parameters
        let params = vec![
            (2, Ok(1)),   // Echo
            (3, Ok(126)), // Data forwarding (all chars)
            (4, Ok(0)),   // Idle timer disabled
            (13, Ok(0)),  // Line feed insert
            (15, Ok(0)),  // Editing
            (16, Ok(127)), // Character delete
            (17, Ok(24)),  // Line delete
            (18, Ok(18)),  // Line display
        ];

        let indication = X29PadMessage::Indicate(params);
        self.send_x29_message(&indication).await
    }

    /// Sends PAD parameter values in response to SetRead.
    #[cfg(target_arch = "wasm32")]
    async fn send_pad_parameters_values(&self, params: Vec<(u8, u8)>) -> Result<(), JsValue> {
        // Echo back the parameters as "OK"
        let response: Vec<(u8, Result<u8, _>)> = params.iter()
            .map(|(param, value)| (*param, Ok(*value)))
            .collect();

        let indication = X29PadMessage::Indicate(response);
        self.send_x29_message(&indication).await
    }

    /// Sends an X.29 PAD message with the Q bit set.
    #[cfg(target_arch = "wasm32")]
    async fn send_x29_message(&self, message: &X29PadMessage) -> Result<(), JsValue> {
        let mut user_data = BytesMut::new();
        message.encode(&mut user_data);

        // Get current send sequence and increment it
        let current_send_seq = *self.send_seq.borrow();
        let next_send_seq = (current_send_seq + 1) % 8;
        *self.send_seq.borrow_mut() = next_send_seq;

        let data_packet = X25Data {
            channel: self.channel,
            qualifier: true,  // Q bit set for X.29 messages
            delivery: false,
            modulo: self.params.modulo,
            send_seq: current_send_seq,
            recv_seq: *self.recv_seq.borrow(),
            user_data: user_data.freeze(),
            more: false,
        };

        let mut buf = BytesMut::new();
        data_packet.encode(&mut buf)
            .map_err(|e| JsValue::from_str(&format!("Failed to encode X.29 packet: {}", e)))?;
        self.send_packet(&buf)
            .await
            .map_err(|e| JsValue::from_str(&format!("Failed to send X.29 message: {}", e)))?;

        Ok(())
    }
}

/// Yields control back to the browser event loop.
#[cfg(target_arch = "wasm32")]
async fn yield_now() {
    sleep_ms(10).await;
}

/// Sleep for a specified number of milliseconds.
#[cfg(target_arch = "wasm32")]
async fn sleep_ms(ms: i32) {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;

    let promise = js_sys::Promise::new(&mut |resolve, _reject| {
        let window = web_sys::window().expect("no window");
        let closure = Closure::once(move || {
            resolve.call0(&JsValue::NULL).unwrap();
        });
        window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                closure.as_ref().unchecked_ref(),
                ms,
            )
            .unwrap();
        closure.forget();
    });

    JsFuture::from(promise).await.unwrap();
}
