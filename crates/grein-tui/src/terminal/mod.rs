pub mod env;
pub mod host;
pub mod osc8_backend;
pub mod port;
pub mod providers;
pub mod registry;

pub use crate::terminal_decoder as decoder;
pub use env::TerminalEnv;
pub use host::TerminalSessionHost;
pub use osc8_backend::{
    sanitize_osc8_url, Osc8Backend, RawOscWriter, ScreenLinkOverlay, ScreenLinkRun,
};
pub use port::{
    sanitize_notification_text, ActiveTerminalModes, ColorCapability, HintLevel,
    KeyboardProtocolPolicy, TerminalAdapter, TerminalCapabilities, TerminalError, TerminalHint,
    TerminalKind, TerminalProtocolPlan, TerminalSessionOptions,
};
pub use registry::TerminalRegistry;
