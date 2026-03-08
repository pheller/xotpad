//! WASM bindings for xotpad.
//!
//! This module provides a JavaScript-friendly interface to the PAD functionality
//! for use in web browsers with xterm.js.

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
use wasm_bindgen_futures::spawn_local;

#[cfg(target_arch = "wasm32")]
use std::str::FromStr;
#[cfg(target_arch = "wasm32")]
use libxotpad::stream::WsStream;
#[cfg(target_arch = "wasm32")]
use libxotpad::wasm_async::WasmConnection;
#[cfg(target_arch = "wasm32")]
use libxotpad::x121::X121Addr;
#[cfg(target_arch = "wasm32")]
use libxotpad::x25::{X25Modulo, X25Params};
#[cfg(target_arch = "wasm32")]
use libxotpad::xot::{self, XotLink, XotResolver};
#[cfg(target_arch = "wasm32")]
use std::cell::RefCell;
#[cfg(target_arch = "wasm32")]
use std::rc::Rc;
#[cfg(target_arch = "wasm32")]
use std::time::Duration;
#[cfg(target_arch = "wasm32")]
use web_sys::console;

/// WASM PAD instance for browser-based X.25 access.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
pub struct WasmPad {
    resolver: XotResolver,
    x25_params: X25Params,
    connection: Rc<RefCell<Option<WasmConnection>>>,
    on_data: Rc<RefCell<Option<js_sys::Function>>>,
    on_status: Rc<RefCell<Option<js_sys::Function>>>,
    on_params: Rc<RefCell<Option<js_sys::Function>>>,
    on_remote_params: Rc<RefCell<Option<js_sys::Function>>>,
    on_packet: Rc<RefCell<Option<js_sys::Function>>>,
    recv_task_running: Rc<RefCell<bool>>,
}

#[cfg(target_arch = "wasm32")]
#[wasm_bindgen]
impl WasmPad {
    /// Creates a new WASM PAD instance.
    ///
    /// # Arguments
    /// * `local_addr` - Local X.121 address (optional, can be empty string)
    /// * `xot_gateway` - XOT gateway hostname (optional, can be empty string to use x25.org DNS service)
    #[wasm_bindgen(constructor)]
    pub fn new(local_addr: &str, xot_gateway: &str) -> Result<WasmPad, JsValue> {
        // Set panic hook for better error messages
        console_error_panic_hook::set_once();

        let addr = if local_addr.is_empty() {
            // Default calling address to 999999
            X121Addr::from_str("999999").unwrap()
        } else {
            X121Addr::from_str(local_addr)
                .map_err(|e| JsValue::from_str(&format!("Invalid X.121 address: {}", e)))?
        };

        let x25_params = X25Params {
            addr,
            modulo: libxotpad::x25::X25Modulo::Normal,
            send_packet_size: 128,
            send_window_size: 2,
            recv_packet_size: 128,
            recv_window_size: 2,
            t21: Duration::from_secs(5),
            t22: Duration::from_secs(5),
            t23: Duration::from_secs(5),
        };

        let mut resolver = XotResolver::new();

        if xot_gateway.is_empty() {
            #[cfg(feature = "x25_org")]
            {
                let _ = resolver.add("^(...)(...)", "\\2.\\1.x25.org");
            }
            #[cfg(not(feature = "x25_org"))]
            {
                return Err(JsValue::from_str(
                    "No gateway specified and x25_org feature not enabled",
                ));
            }
        } else {
            let _ = resolver.add(".*", xot_gateway);
        }

        Ok(WasmPad {
            resolver,
            x25_params,
            connection: Rc::new(RefCell::new(None)),
            on_data: Rc::new(RefCell::new(None)),
            on_status: Rc::new(RefCell::new(None)),
            on_params: Rc::new(RefCell::new(None)),
            on_remote_params: Rc::new(RefCell::new(None)),
            on_packet: Rc::new(RefCell::new(None)),
            recv_task_running: Rc::new(RefCell::new(false)),
        })
    }

    /// Sets the callback for receiving data from the remote host.
    ///
    /// The callback receives a Uint8Array of data.
    #[wasm_bindgen(js_name = "onData")]
    pub fn on_data(&mut self, callback: js_sys::Function) {
        *self.on_data.borrow_mut() = Some(callback);
    }

    /// Sets the callback for status updates.
    ///
    /// The callback receives a string describing the status.
    #[wasm_bindgen(js_name = "onStatus")]
    pub fn on_status(&mut self, callback: js_sys::Function) {
        *self.on_status.borrow_mut() = Some(callback);
    }

    /// Sets the callback for local PAD parameter updates (from Set/SetRead messages).
    ///
    /// The callback receives a JavaScript object with parameter updates: {param: value, ...}
    #[wasm_bindgen(js_name = "onParams")]
    pub fn on_params(&mut self, callback: js_sys::Function) {
        *self.on_params.borrow_mut() = Some(callback);
    }

    /// Sets the callback for remote PAD parameter indications (from Indicate messages).
    ///
    /// The callback receives a JavaScript object with remote parameter values: {param: value, ...}
    #[wasm_bindgen(js_name = "onRemoteParams")]
    pub fn on_remote_params(&mut self, callback: js_sys::Function) {
        *self.on_remote_params.borrow_mut() = Some(callback);
    }

    /// Sets the callback for packet inspection.
    ///
    /// The callback receives a JavaScript object with packet details:
    /// {direction: "send"|"recv", timestamp: number, type: string, details: object}
    #[wasm_bindgen(js_name = "onPacket")]
    pub fn on_packet(&mut self, callback: js_sys::Function) {
        *self.on_packet.borrow_mut() = Some(callback);
    }

    /// Initiates a call to the specified X.121 address.
    ///
    /// Returns a promise that resolves when the call is established.
    #[wasm_bindgen]
    pub async fn call(&self, address: &str) -> Result<(), JsValue> {
        let addr = X121Addr::from_str(address)
            .map_err(|e| JsValue::from_str(&format!("Invalid X.121 address: {}", e)))?;

        self.emit_status(&format!("Resolving gateway for {}...", address))?;

        // Resolve gateway hostname
        let xot_gateway = self.resolver.lookup(&addr)
            .ok_or_else(|| JsValue::from_str("No XOT gateway found for address"))?;

        self.emit_status(&format!("Connecting to gateway {}...", xot_gateway))?;

        // Construct WebSocket URL using websockify token format via Caddy reverse proxy
        //

        let ws_protocol = web_sys::window()
            .and_then(|w| w.location().protocol().ok())
            .map(|p| if p == "https:" { "wss" } else { "ws" })
            .unwrap_or("ws");


        let ws_url = format!("{}://{}/ws/?token={}:{}",
            ws_protocol,
            get_websockify_host(),
            xot_gateway,
            xot::TCP_PORT
        );

        // Connect WebSocket
        let ws_stream = WsStream::connect(&ws_url)?;

        // Wait for WebSocket to be ready with timeout
        let mut attempts = 0;
        const MAX_ATTEMPTS: u32 = 100; // ~1 second at 10ms per attempt
        while !ws_stream.is_ready() {
            if attempts >= MAX_ATTEMPTS {
                return Err(JsValue::from_str("WebSocket connection timeout - check websockify is running"));
            }

            // Check for connection errors
            if ws_stream.ready_state() == 3 { // CLOSED
                return Err(JsValue::from_str("WebSocket connection closed"));
            }

            yield_now().await;
            attempts += 1;
        }

        self.emit_status("Gateway connected, initiating call...")?;

        // Create XOT link and connection
        let link = XotLink::new(ws_stream);
        let connection = WasmConnection::new(link, 1, self.x25_params.clone());

        // Set packet callback if registered
        if let Some(callback) = self.on_packet.borrow().as_ref() {
            connection.set_packet_callback(Some(callback.clone()));
        }

        // Make the call with X.29 call user data (protocol ID + 3 bytes of PAD params)
        connection.call(&addr, &[0x01, 0x00, 0x00, 0x00]).await?; // X.29 format

        self.emit_status(&format!("Connected to {}", address))?;

        // Store connection
        *self.connection.borrow_mut() = Some(connection);

        // Start receive loop
        self.start_recv_loop();

        Ok(())
    }

    /// Sends data to the remote host.
    ///
    /// # Arguments
    /// * `data` - Uint8Array of data to send
    #[wasm_bindgen]
    pub fn send(&self, data: &[u8]) -> Result<(), JsValue> {
        let connection = self.connection.borrow();
        let conn = connection.as_ref()
            .ok_or_else(|| JsValue::from_str("Not connected"))?;

        // Clone what we need for the async task
        let conn_clone = Rc::new(conn.clone());
        let data_vec = data.to_vec();

        // Spawn async send task
        spawn_local(async move {
            if let Err(e) = conn_clone.send(&data_vec).await {
                console::error_1(&JsValue::from_str(&format!("Send error: {:?}", e)));
            }
        });

        Ok(())
    }

    /// Clears the current call.
    #[wasm_bindgen]
    pub fn clear(&self) -> Result<(), JsValue> {
        let connection = self.connection.borrow();
        let conn = connection.as_ref()
            .ok_or_else(|| JsValue::from_str("Not connected"))?;

        let conn_clone = Rc::new(conn.clone());
        let on_status = Rc::clone(&self.on_status);

        spawn_local(async move {
            if let Err(e) = conn_clone.clear().await {
                console::error_1(&JsValue::from_str(&format!("Clear error: {:?}", e)));
            } else if let Some(callback) = on_status.borrow().as_ref() {
                let _ = callback.call1(&JsValue::NULL, &JsValue::from_str("CLR CONF"));
            }
        });

        *self.recv_task_running.borrow_mut() = false;

        Ok(())
    }

    /// Sends an X.29 Clear Invitation to request remote disconnect.
    #[wasm_bindgen(js_name = "sendClearInvitation")]
    pub fn send_clear_invitation(&self) -> Result<(), JsValue> {
        let connection = self.connection.borrow();
        let conn = connection.as_ref()
            .ok_or_else(|| JsValue::from_str("Not connected"))?;

        let conn_clone = Rc::new(conn.clone());

        spawn_local(async move {
            if let Err(e) = conn_clone.send_clear_invitation().await {
                console::error_1(&JsValue::from_str(&format!("Send clear invitation error: {:?}", e)));
            }
        });

        Ok(())
    }

    /// Reads remote PAD parameters. Response delivered via onParams callback.
    #[wasm_bindgen(js_name = "readRemoteParams")]
    pub fn read_remote_params(&self, params: Vec<u8>) -> Result<(), JsValue> {
        let connection = self.connection.borrow();
        let conn = connection.as_ref()
            .ok_or_else(|| JsValue::from_str("Not connected"))?;

        let conn_clone = Rc::new(conn.clone());

        spawn_local(async move {
            if let Err(e) = conn_clone.read_remote_params(params).await {
                console::error_1(&JsValue::from_str(&format!("Read remote params error: {:?}", e)));
            }
        });

        Ok(())
    }

    /// Sets and reads back remote PAD parameters. Response delivered via onParams callback.
    #[wasm_bindgen(js_name = "setreadRemoteParams")]
    pub fn setread_remote_params(&self, params: js_sys::Array) -> Result<(), JsValue> {
        let connection = self.connection.borrow();
        let conn = connection.as_ref()
            .ok_or_else(|| JsValue::from_str("Not connected"))?;

        // Convert JavaScript array of [param, value] pairs to Vec<(u8, u8)>
        let param_vec: Result<Vec<(u8, u8)>, JsValue> = params.iter()
            .map(|item| {
                let arr = js_sys::Array::from(&item);
                if arr.length() != 2 {
                    return Err(JsValue::from_str("Each parameter must be [param, value]"));
                }
                let param = arr.get(0).as_f64()
                    .ok_or_else(|| JsValue::from_str("Invalid parameter number"))? as u8;
                let value = arr.get(1).as_f64()
                    .ok_or_else(|| JsValue::from_str("Invalid parameter value"))? as u8;
                Ok((param, value))
            })
            .collect();

        let conn_clone = Rc::new(conn.clone());
        let param_vec = param_vec?;

        spawn_local(async move {
            if let Err(e) = conn_clone.setread_remote_params(param_vec).await {
                console::error_1(&JsValue::from_str(&format!("Setread remote params error: {:?}", e)));
            }
        });

        Ok(())
    }

    /// Sends data received from remote to JavaScript callback.
    fn emit_data(&self, data: &[u8]) -> Result<(), JsValue> {
        if let Some(callback) = self.on_data.borrow().as_ref() {
            let array = js_sys::Uint8Array::from(data);
            callback.call1(&JsValue::NULL, &array)?;
        }
        Ok(())
    }

    /// Sends status update to JavaScript callback.
    fn emit_status(&self, status: &str) -> Result<(), JsValue> {
        if let Some(callback) = self.on_status.borrow().as_ref() {
            callback.call1(&JsValue::NULL, &JsValue::from_str(status))?;
        }
        Ok(())
    }

    /// Starts the receive loop that polls for incoming data.
    fn start_recv_loop(&self) {
        if *self.recv_task_running.borrow() {
            return; // Already running
        }

        *self.recv_task_running.borrow_mut() = true;

        let connection = Rc::clone(&self.connection);
        let on_data = Rc::clone(&self.on_data);
        let on_status = Rc::clone(&self.on_status);
        let on_params = Rc::clone(&self.on_params);
        let on_remote_params = Rc::clone(&self.on_remote_params);
        let running = Rc::clone(&self.recv_task_running);

        spawn_local(async move {
            // Clone the connection once outside the loop
            let conn = match connection.borrow().as_ref() {
                Some(c) => c.clone(),
                None => {
                    console::error_1(&JsValue::from_str("No connection to start receive loop"));
                    return;
                }
            };

            console::log_1(&JsValue::from_str("Receive loop started"));

            loop {
                // Check if we should stop
                if !*running.borrow() {
                    break;
                }

                // Try to receive data
                match conn.recv().await {
                    Ok(Some(data)) => {
                        // Send data to JavaScript callback
                        if let Some(callback) = on_data.borrow().as_ref() {
                            let array = js_sys::Uint8Array::from(&data[..]);
                            if let Err(e) = callback.call1(&JsValue::NULL, &array) {
                                console::error_1(&e);
                            }
                        }
                    }
                    Ok(None) => {
                        // No data yet, continue polling
                    }
                    Err(e) => {
                        // Error occurred - extract error message
                        let error_msg = if let Some(s) = e.as_string() {
                            s
                        } else {
                            "Connection error".to_string()
                        };

                        if let Some(callback) = on_status.borrow().as_ref() {
                            if let Err(cb_err) = callback.call1(&JsValue::NULL, &JsValue::from_str(&error_msg)) {
                                console::error_1(&JsValue::from_str(&format!("Status callback failed: {:?}", cb_err)));
                            }
                        }
                        *running.borrow_mut() = false;
                        break;
                    }
                }

                // Check for local PAD parameter updates (Set/SetRead messages)
                if let Some(params) = conn.take_param_updates() {
                    if let Some(callback) = on_params.borrow().as_ref() {
                        // Convert parameter vector to JavaScript object
                        let obj = js_sys::Object::new();
                        for (param, value) in params {
                            let key = JsValue::from_f64(param as f64);
                            let val = JsValue::from_f64(value as f64);
                            js_sys::Reflect::set(&obj, &key, &val).unwrap();
                        }
                        if let Err(e) = callback.call1(&JsValue::NULL, &obj) {
                            console::error_1(&e);
                        }
                    }
                }

                // Check for remote PAD parameter indications (Indicate messages)
                if let Some(params) = conn.take_remote_param_updates() {
                    if let Some(callback) = on_remote_params.borrow().as_ref() {
                        // Convert parameter vector to JavaScript object
                        let obj = js_sys::Object::new();
                        for (param, value) in params {
                            let key = JsValue::from_f64(param as f64);
                            let val = JsValue::from_f64(value as f64);
                            js_sys::Reflect::set(&obj, &key, &val).unwrap();
                        }
                        if let Err(e) = callback.call1(&JsValue::NULL, &obj) {
                            console::error_1(&e);
                        }
                    }
                }

                // Yield to browser event loop with small delay to prevent spinning
                yield_now().await;
            }
        });
    }
}

/// Gets the WebSocket relay host from the window location.
#[cfg(target_arch = "wasm32")]
fn get_websockify_host() -> String {
    let window = web_sys::window().expect("no window");
    let location = window.location();

    // Use window.location.host which includes hostname:port
    // This allows the WebSocket to use the same port as the web page
    location.host().expect("no host")
}

/// Yields control back to the browser event loop.
/// Uses setTimeout to ensure a real async yield.
#[cfg(target_arch = "wasm32")]
async fn yield_now() {
    sleep_ms(10).await;
}

/// Sleep for a specified number of milliseconds.
#[cfg(target_arch = "wasm32")]
async fn sleep_ms(ms: i32) {
    use wasm_bindgen::closure::Closure;
    use wasm_bindgen::JsCast;
    use wasm_bindgen_futures::JsFuture;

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

/// Initialize the WASM module.
/// This should be called once when the module is loaded.
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(start)]
pub fn init() {
    console_error_panic_hook::set_once();
}
