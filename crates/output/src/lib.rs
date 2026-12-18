//! Salidas: empaquetado FLV y emisión RTMP, grabación MKV y MP4, y remux de MKV a MP4.

mod amf;
pub mod flv;
mod mkv;
mod mp4;
mod remux;
mod rtmp;
pub mod video;

pub use mkv::{AudioTrack, MkvWriter};
pub use mp4::Mp4Writer;
pub use remux::{MkvReader, mkv_to_mp4};
pub use rtmp::{Publisher, RtmpUrl};
