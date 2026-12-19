//! JSON-RPC 2.0 protocol types for the twm IPC system.
//!
//! All messages are serialised as newline-delimited JSON (NDJSON).

use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------------------
// Core JSON-RPC 2.0 envelope types
// ---------------------------------------------------------------------------

/// A JSON-RPC 2.0 request sent by a client (e.g., twmctl).
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Request {
    /// Must be "2.0"
    pub jsonrpc: String,
    /// Arbitrary request id (echoed in the response)
    pub id: serde_json::Value,
    /// Method name (maps to `Method` enum)
    pub method: String,
    /// Method parameters (may be null/absent)
    #[serde(default)]
    pub params: serde_json::Value,
}

/// A successful JSON-RPC 2.0 response.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Response {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub result: serde_json::Value,
}

/// An error JSON-RPC 2.0 response.
#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct ErrorResponse {
    pub jsonrpc: String,
    pub id: serde_json::Value,
    pub error: RpcError,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct RpcError {
    pub code: i32,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<serde_json::Value>,
}

impl Response {
    pub fn ok(id: serde_json::Value, result: serde_json::Value) -> Self {
        Response {
            jsonrpc: "2.0".to_string(),
            id,
            result,
        }
    }
}

impl ErrorResponse {
    pub fn err(id: serde_json::Value, code: i32, message: impl Into<String>) -> Self {
        ErrorResponse {
            jsonrpc: "2.0".to_string(),
            id,
            error: RpcError {
                code,
                message: message.into(),
                data: None,
            },
        }
    }
}

// ---------------------------------------------------------------------------
// Known method names (as string constants)
// ---------------------------------------------------------------------------

pub mod method {
    pub const PING: &str = "ping";
    pub const GET_STATE: &str = "get_state";
    pub const GET_WINDOWS: &str = "get_windows";
    pub const GET_FOCUS: &str = "get_focus";
    pub const GET_TAGS: &str = "get_tags";
    pub const GET_POWER_MODE: &str = "get_power_mode";
    pub const DISPATCH: &str = "dispatch";
    pub const SUBSCRIBE: &str = "subscribe";
    pub const QUIT: &str = "quit";
    pub const INJECT_KEY: &str = "inject_key";
    pub const INJECT_POINTER: &str = "inject_pointer";
    pub const INJECT_GAMEPAD: &str = "inject_gamepad";
    pub const INJECT_TABLET: &str = "inject_tablet";
    pub const MOCK_BATTERY: &str = "mock_battery";
    pub const MOCK_GAME_START: &str = "mock_game_start";
    pub const MOCK_GAME_STOP: &str = "mock_game_stop";
    pub const GAMEMODE: &str = "gamemode";
    pub const SCRATCHPAD: &str = "scratchpad";
    pub const METRICS: &str = "metrics";
    pub const FOOT: &str = "foot";
    pub const INSPECT_SCENE: &str = "inspect_scene";
    pub const SCREENSHOT: &str = "screenshot";
    pub const BAR_PUSH_WIDGET: &str = "bar_push_widget";
    pub const SPOTLIGHT: &str = "spotlight";
    pub const DOCK: &str = "dock";
    pub const RADIAL_MENU: &str = "radial_menu";
    pub const OSK: &str = "osk";
    pub const SYSMENU: &str = "sysmenu";
    pub const TELEMETRY_STATUS: &str = "telemetry_status";
    pub const TELEMETRY_FLUSH: &str = "telemetry_flush";
    pub const SNAPSHOT: &str = "snapshot";
    pub const OVERLAY: &str = "overlay";
    pub const WAIT_FOR: &str = "wait_for";
    pub const SPAWN: &str = "spawn";
}

// ---------------------------------------------------------------------------
// Strongly-typed command variants (used internally)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum DispatchAction {
    Focus { target: FocusTarget },
    Close { id: Option<u32> },
    ToggleFloating { id: Option<u32> },
    ToggleFullscreen { id: Option<u32> },
    SetMaster { id: Option<u32> },
    SetLayout { layout: LayoutKind },
    Tag(TagAction),
    ToggleTabletConfinement,
    SetGeometry { id: Option<u32>, geometry: [i32; 4] },
    ScratchpadMove,
    ScratchpadToggle,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum FocusTarget {
    Next,
    Prev,
    Id(u32),
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum LayoutKind {
    Tile,
    Float,
    Monocle,
    Grid,
    Dwindle,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum TagAction {
    View { tag: u32 },
    Toggle { tag: u32 },
    MoveWindow { id: Option<u32>, tag: u32 },
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SpotlightAction {
    Show,
    Hide,
    Toggle,
    Query { text: String },
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DockAction {
    Show,
    Hide,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RadialMenuAction {
    Show,
    Hide,
    Select { slice: u32 },
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OskAction {
    Show,
    Hide,
    Toggle,
    Navigate { d_row: i32, d_col: i32 },
    Press,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct InjectKeyParams {
    pub keysym: String,
    pub state: KeyState,
    #[serde(default)]
    pub modifiers: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum KeyState {
    Press,
    Release,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct InjectPointerParams {
    pub x: f64,
    pub y: f64,
    pub click: Option<u32>,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct InjectGamepadParams {
    pub button_or_axis: String,
    pub value: f64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct InjectTabletParams {
    pub x: f64,
    pub y: f64,
    pub pressure: f64,
    pub tilt_x: f64,
    pub tilt_y: f64,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct MockBatteryParams {
    pub percent: u32,
    pub state: BatteryChargeState,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
#[serde(rename_all = "snake_case")]
pub enum BatteryChargeState {
    Charging,
    Discharging,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct MockGameStartParams {
    pub app_id: String,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct BarPushWidgetParams {
    pub id: String,
    pub icon: Option<String>,
    pub text: String,
    pub click: Option<String>,
}
