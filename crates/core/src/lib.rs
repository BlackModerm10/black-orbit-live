//! Modelo de datos y acciones (NEW-02): todo cambio de estado es una `Action` que pasa por un único bus.
//! Atajos, consola, futura interfaz, WebSocket y Stream Deck solo envían acciones;
//! el motor las aplica, y así deshacer/rehacer y las macros salen gratis.

mod action;
mod config;

pub use action::{Action, History};
pub use config::{AudioSource, Automation, CONFIG_VERSION, Canvas, ChatChannel, ChromaKey, ColorAdjust, Config, Crop, Destination, Filter, Frame, Layer, Rect, Scene, SourceKind, TransitionKind, Trigger, Video, Visual, is_recording, mask_url, parse_color, parse_hotkey};
