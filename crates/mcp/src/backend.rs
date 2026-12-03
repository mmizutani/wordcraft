//! Where MCP tool calls end up: a control-channel method call.

use serde_json::Value;

#[cfg(not(target_arch = "wasm32"))]
mod remote;
#[cfg(not(target_arch = "wasm32"))]
pub use remote::{Remote, is_app_addr};

/// Something that answers control-channel methods (`engine.execute`, `document.inspect`,
/// `ui.pointer`, `ui.render`, …). See `wordcraft_ui_egui::control` for the full list.
pub trait Backend {
    /// Call one method. `Ok` carries the `result`, `Err` the error message.
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String>;
    /// True when a real UI is attached (`ui.screenshot`, `ui.click`, dialogs… work).
    fn has_ui(&self) -> bool;
    /// Short human description ("headless", "connected to 127.0.0.1:7981").
    fn describe(&self) -> String;
    /// Why this backend can't answer any more, once it can't: the app refused its key (taken
    /// back, or its time was up). A server holding it for others (`http::Endpoint`) lets it go.
    fn ended(&self) -> Option<String> {
        None
    }
    /// Read no reply longer than `max` bytes from here on: a longer one is an error, and is
    /// never read whole ([`Server::limit_replies`](crate::server::Server::limit_replies)).
    fn limit_replies(&mut self, _max: usize) {}
}
