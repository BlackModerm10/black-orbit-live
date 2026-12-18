//! Modelo de datos y acciones (NEW-02): todo cambio de estado es una `Action` que pasa por un único bus.
//! Atajos, consola, futura interfaz, WebSocket y Stream Deck solo envían acciones;
//! el motor las aplica, y así deshacer/rehacer y las macros salen gratis.

mod action;
mod config;
mod transfer;
mod vars;

pub use action::{Action, History};
pub use config::{AudioSource, Automation, BlendMode, CONFIG_VERSION, Canvas, ChatChannel, ChromaKey, ColorAdjust, ColorKey, Cond, Config, Crop, Destination, Filter, FilterParam, FilterSlot, Frame, Layer, LumaKey, Lut, MAX_AUDIO_LEAD_MS, MAX_BLUR, MAX_DELAY_SECONDS, MAX_PRIORITY, MAX_SPLIT_MINUTES, MAX_STINGER_MS, Mask, PerfProfile, Rect, SPLIT_MB, Scene, SourceKind, Transition, TransitionKind, Trigger, VIDEO_FILTERS, Video, VideoCodec, VideoFx, Visual, automations_from_json, automations_to_json, is_recording, mask_url, parse_color, parse_hhmm, parse_hotkey, slideshow_files, valid_counter};
pub use transfer::{Imported, TEMPLATES_FILE, add_collection, export_collection, import_collection, import_obs, load_templates, obs_base, obs_base_near, save_templates, scene_from_template, strip_token};
pub use vars::{TextVars, expand_text, has_vars};
