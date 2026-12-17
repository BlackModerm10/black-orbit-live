//! Salidas: empaquetado FLV y emisión RTMP, y grabación MKV y MP4.

mod amf;
pub mod flv;
mod mkv;
mod mp4;
mod rtmp;

pub use mkv::{AudioTrack, MkvWriter};
pub use mp4::Mp4Writer;
pub use rtmp::{Publisher, RtmpUrl};
