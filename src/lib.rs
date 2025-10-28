#[cfg(not(target_arch = "wasm32"))]
pub mod host_pad;
#[cfg(not(target_arch = "wasm32"))]
pub mod user_pad;
#[cfg(not(target_arch = "wasm32"))]
mod util;
#[cfg(not(target_arch = "wasm32"))]
pub mod x28;
#[cfg(not(target_arch = "wasm32"))]
pub mod x3;

#[cfg(target_arch = "wasm32")]
pub mod wasm;

#[cfg(target_arch = "wasm32")]
pub use wasm::WasmPad;

pub static ABOUT: &str = "X.25 PAD for XOT";
