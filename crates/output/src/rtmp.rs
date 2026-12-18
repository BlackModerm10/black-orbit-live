//! Cliente RTMP de publicación (lo que hace OBS al pulsar "Iniciar transmisión").
//! RTMPS va cifrado con TLS de Windows (SChannel): usa los certificados del sistema, sin copias propias.
//! shortcut: socket bloqueante en el hilo que llama; en M4 pasa a su propio hilo con cola
//! (una red lenta no debe frenar el codificador ni los demás destinos).

use std::{
    collections::HashMap,
    io::{self, Read, Write},
    net::TcpStream,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use crate::{
    amf::{self, Amf},
    flv,
    video::{self, Codec},
};

/// `rtmp://host[:puerto]/app/clave` o `rtmps://…` (puerto 443 por defecto)
#[derive(Debug, PartialEq)]
pub struct RtmpUrl {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub app: String,
    pub key: String,
}

impl RtmpUrl {
    pub fn parse(url: &str) -> Option<Self> {
        let (tls, rest) = match url.strip_prefix("rtmps://") {
            Some(r) => (true, r),
            None => (false, url.strip_prefix("rtmp://")?),
        };
        let (hostport, path) = rest.split_once('/')?;
        let (app, key) = path.split_once('/')?;
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) => (h, p.parse().ok()?),
            None => (hostport, if tls { 443 } else { 1935 }),
        };
        if host.is_empty() || app.is_empty() || key.is_empty() {
            return None;
        }
        Some(Self { tls, host: host.into(), port, app: app.into(), key: key.into() })
    }

    fn tc_url(&self) -> String {
        format!("{}://{}:{}/{}", if self.tls { "rtmps" } else { "rtmp" }, self.host, self.port, self.app)
    }
}

// tipos de mensaje RTMP
const SET_CHUNK_SIZE: u8 = 1;
const AUDIO: u8 = 8;
const VIDEO: u8 = 9;
const DATA_AMF0: u8 = 18;
const COMMAND_AMF0: u8 = 20;
// canales (chunk stream ids)
const CS_CONTROL: u8 = 2;
const CS_COMMAND: u8 = 3;
const CS_DATA: u8 = 4;
const CS_VIDEO: u8 = 6;
const CS_AUDIO: u8 = 7;

enum Stream {
    Tcp(TcpStream),
    Tls(Box<native_tls::TlsStream<TcpStream>>),
}

impl Stream {
    fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Tcp(s) => s,
            Stream::Tls(s) => s.get_ref(),
        }
    }
}

impl Read for Stream {
    fn read(&mut self, b: &mut [u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(s) => s.read(b),
            Stream::Tls(s) => s.read(b),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        match self {
            Stream::Tcp(s) => s.write(b),
            Stream::Tls(s) => s.write(b),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Stream::Tcp(s) => s.flush(),
            Stream::Tls(s) => s.flush(),
        }
    }
}

pub struct Publisher {
    sock: Stream,
    chunk: usize,
    stream_id: u32,
    key: String,
    codec: Codec,
    /// La configuración del decodificador ya enviada (avcC, hvcC o av1C).
    params: Option<Vec<u8>>,
    audio_header_sent: bool,
    buf: Vec<u8>,
}

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::other(msg.into())
}

/// Añade la fase al error: "fallo en publish: …" dice mucho más que un EOF suelto.
fn at(phase: &str) -> impl FnOnce(io::Error) -> io::Error + '_ {
    move |e| io::Error::new(e.kind(), format!("{phase}: {e}"))
}

impl Publisher {
    /// Conecta, se autentica con la clave y deja la emisión lista para recibir vídeo H.264.
    pub fn connect(url: &str) -> io::Result<Self> {
        Self::connect_codec(url, Codec::H264)
    }

    /// Como `connect`; con HEVC o AV1 anuncia el códec en `fourCcList` (Enhanced RTMP) y lo envía así.
    pub fn connect_codec(url: &str, codec: Codec) -> io::Result<Self> {
        let u = RtmpUrl::parse(url).ok_or_else(|| err("URL no válida (rtmp://servidor/app/clave o rtmps://…)"))?;
        // con tiempos límite: sin red un destino debe fallar (y reconectar) en vez de quedarse colgado
        let addr = std::net::ToSocketAddrs::to_socket_addrs(&(u.host.as_str(), u.port))?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("no se encuentra {}", u.host)))?;
        let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
        tcp.set_nodelay(true)?;
        tcp.set_read_timeout(Some(Duration::from_secs(10)))?;
        tcp.set_write_timeout(Some(Duration::from_secs(15)))?;
        let mut sock = if u.tls {
            let tls = native_tls::TlsConnector::new().map_err(io::Error::other)?;
            Stream::Tls(Box::new(tls.connect(&u.host, tcp).map_err(|e| err(format!("fallo TLS con {}: {e}", u.host)))?))
        } else {
            Stream::Tcp(tcp)
        };
        handshake(&mut sock).map_err(at("handshake RTMP"))?;

        let mut p = Self { sock, chunk: 128, stream_id: 0, key: u.key.clone(), codec, params: None, audio_header_sent: false, buf: Vec::new() };
        let mut rd = ChunkReader::default();
        p.send(CS_CONTROL, SET_CHUNK_SIZE, 0, 0, &4096u32.to_be_bytes())?;
        p.chunk = 4096;

        let mut props = vec![
            ("app".into(), Amf::str(&u.app)),
            ("type".into(), Amf::str("nonprivate")),
            ("flashVer".into(), Amf::str("FMLE/3.0 (compatible; FMSc/1.0)")),
            ("tcUrl".into(), Amf::Str(u.tc_url())),
        ];
        if let Some(cc) = video::fourcc(codec) {
            props.push(("fourCcList".into(), Amf::StrictArray(vec![Amf::Str(String::from_utf8_lossy(cc).into_owned())])));
        }
        let connect = Amf::Object(props);
        p.command(0, &[Amf::str("connect"), Amf::Number(1.0), connect])?;
        rd.wait_result(&mut p.sock, 1).map_err(at("connect"))?;

        let key = Amf::str(&u.key);
        p.command(0, &[Amf::str("releaseStream"), Amf::Number(2.0), Amf::Null, key.clone()])?;
        p.command(0, &[Amf::str("FCPublish"), Amf::Number(3.0), Amf::Null, key.clone()])?;
        p.command(0, &[Amf::str("createStream"), Amf::Number(4.0), Amf::Null])?;
        let r = rd.wait_result(&mut p.sock, 4).map_err(at("createStream"))?;
        p.stream_id = r.get(3).and_then(Amf::as_num).ok_or_else(|| err("createStream sin id de stream"))? as u32;

        p.command(p.stream_id, &[Amf::str("publish"), Amf::Number(5.0), Amf::Null, key, Amf::str("live")])?;
        loop {
            let (t, body) = rd.next(&mut p.sock).map_err(at("publish (¿clave incorrecta?)"))?;
            if t != COMMAND_AMF0 {
                continue;
            }
            let v = amf::decode(&body);
            if v.first().and_then(Amf::as_str) != Some("onStatus") {
                continue;
            }
            let code = v.get(3).and_then(|o| o.get("code")).and_then(Amf::as_str).unwrap_or("");
            if code == "NetStream.Publish.Start" {
                break;
            }
            if code.contains("Error") || code.contains("BadName") || code.contains("Failed") || code.contains("Rejected") {
                return Err(err(format!("el servidor rechazó la emisión: {code}")));
            }
        }

        Ok(p)
    }

    /// A partir de la publicación el servidor solo manda acuses y pings: se leen y descartan sin bloquear,
    /// para que no llenen el búfer de recepción. Un TLS no se puede leer desde otro hilo, por eso va aquí.
    fn drain(&mut self) -> io::Result<()> {
        self.sock.tcp().set_nonblocking(true)?;
        let mut b = [0u8; 4096];
        let r = loop {
            match self.sock.read(&mut b) {
                Ok(0) => break Err(err("el servidor cerró la conexión")),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        self.sock.tcp().set_nonblocking(false)?;
        r
    }

    pub fn send_metadata(&mut self, width: u32, height: u32, fps: u32, kbps: u32, audio_rate: u32, audio_kbps: u32) -> io::Result<()> {
        let meta = Amf::EcmaArray(vec![
            ("width".into(), Amf::Number(width as f64)),
            ("height".into(), Amf::Number(height as f64)),
            ("framerate".into(), Amf::Number(fps as f64)),
            // 7 = AVC (H.264); en Enhanced RTMP, el FourCC como número
            ("videocodecid".into(), Amf::Number(video::fourcc(self.codec).map_or(7.0, |cc| u32::from_be_bytes(*cc) as f64))),
            ("videodatarate".into(), Amf::Number(kbps as f64)),
            ("audiocodecid".into(), Amf::Number(10.0)), // 10 = AAC
            ("audiosamplerate".into(), Amf::Number(audio_rate as f64)),
            ("audiosamplesize".into(), Amf::Number(16.0)),
            ("stereo".into(), Amf::Bool(true)),
            ("audiodatarate".into(), Amf::Number(audio_kbps as f64)),
            ("encoder".into(), Amf::str("Black Orbit Live")),
        ]);
        let body = amf::encode(&[Amf::str("@setDataFrame"), Amf::str("onMetaData"), meta]);
        self.send(CS_DATA, DATA_AMF0, self.stream_id, 0, &body)
    }

    /// Envía un fotograma codificado (Annex B; OBUs en AV1). `ts_ms`: instante de presentación en milisegundos.
    pub fn send_video(&mut self, annexb: &[u8], ts_ms: u32, keyframe: bool) -> io::Result<()> {
        if keyframe
            && let Some(rec) = video::config_record(self.codec, annexb)
            && self.params.as_ref() != Some(&rec)
        {
            let hdr = video::flv_sequence_tag(self.codec, &rec);
            self.send(CS_VIDEO, VIDEO, self.stream_id, ts_ms, &hdr)?;
            self.params = Some(rec);
        }
        if self.params.is_none() {
            return Ok(()); // sin parámetros el receptor no puede decodificar: esperar al primer fotograma clave
        }
        if keyframe {
            self.drain()?; // cada 2 s basta
        }
        let body = video::flv_frame_tag(self.codec, &video::sample(self.codec, annexb), keyframe);
        self.send(CS_VIDEO, VIDEO, self.stream_id, ts_ms, &body)
    }

    /// Envía un fotograma AAC en bruto. `config`: AudioSpecificConfig, se manda una vez antes del primero.
    pub fn send_audio(&mut self, config: &[u8], raw: &[u8], ts_ms: u32) -> io::Result<()> {
        if !self.audio_header_sent {
            self.send(CS_AUDIO, AUDIO, self.stream_id, ts_ms, &flv::aac_sequence_header(config))?;
            self.audio_header_sent = true;
        }
        self.send(CS_AUDIO, AUDIO, self.stream_id, ts_ms, &flv::aac_frame(raw))
    }

    fn command(&mut self, stream: u32, values: &[Amf]) -> io::Result<()> {
        let body = amf::encode(values);
        self.send(CS_COMMAND, COMMAND_AMF0, stream, 0, &body)
    }

    /// Un mensaje, troceado en chunks. Siempre cabecera completa (tipo 0): unos bytes más, pero sin estado.
    fn send(&mut self, cs: u8, type_id: u8, stream: u32, ts: u32, payload: &[u8]) -> io::Result<()> {
        let b = &mut self.buf;
        b.clear();
        let ext = ts >= 0xFF_FFFF;
        b.push(cs);
        b.extend(&(if ext { 0xFF_FFFF } else { ts }).to_be_bytes()[1..]);
        b.extend(&(payload.len() as u32).to_be_bytes()[1..]);
        b.push(type_id);
        b.extend(stream.to_le_bytes());
        if ext {
            b.extend(ts.to_be_bytes());
        }
        for (i, part) in payload.chunks(self.chunk).enumerate() {
            if i > 0 {
                b.push(0xC0 | cs);
                if ext {
                    b.extend(ts.to_be_bytes());
                }
            }
            b.extend(part);
        }
        self.sock.write_all(b)
    }
}

impl Drop for Publisher {
    /// Cierre ordenado: el servidor da el directo por terminado al momento en vez de esperar a que caduque.
    fn drop(&mut self) {
        let key = Amf::Str(std::mem::take(&mut self.key));
        let _ = self.command(0, &[Amf::str("FCUnpublish"), Amf::Number(6.0), Amf::Null, key]);
        let _ = self.command(0, &[Amf::str("deleteStream"), Amf::Number(7.0), Amf::Null, Amf::Number(self.stream_id as f64)]);
        let _ = self.sock.tcp().shutdown(std::net::Shutdown::Both);
    }
}

/// Handshake simple: C0+C1 → S0+S1+S2 → C2 (eco de S1).
fn handshake(s: &mut Stream) -> io::Result<()> {
    let mut c = vec![0u8; 1537];
    c[0] = 3;
    let mut x = SystemTime::now().duration_since(UNIX_EPOCH).map_or(1, |d| d.as_nanos() as u64) | 1;
    for b in &mut c[9..] {
        // xorshift: el protocolo solo pide bytes arbitrarios, no aleatoriedad criptográfica
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        *b = x as u8;
    }
    s.write_all(&c)?;
    let mut s01 = vec![0u8; 1537];
    s.read_exact(&mut s01)?;
    if s01[0] != 3 {
        return Err(err(format!("versión RTMP no soportada: {}", s01[0])));
    }
    let mut s2 = vec![0u8; 1536];
    s.read_exact(&mut s2)?;
    s.write_all(&s01[1..])
}

#[derive(Default)]
struct InChunk {
    ts: u32,
    len: usize,
    type_id: u8,
    payload: Vec<u8>,
}

/// Lector de mensajes del servidor (solo se usa durante la conexión).
struct ChunkReader {
    chunk: usize,
    streams: HashMap<u32, InChunk>,
}

impl Default for ChunkReader {
    fn default() -> Self {
        Self { chunk: 128, streams: HashMap::new() }
    }
}

fn bytes<const N: usize>(s: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0u8; N];
    s.read_exact(&mut b)?;
    Ok(b)
}

fn u24(s: &mut impl Read) -> io::Result<u32> {
    let b = bytes::<3>(s)?;
    Ok(u32::from_be_bytes([0, b[0], b[1], b[2]]))
}

impl ChunkReader {
    /// Siguiente mensaje completo: (tipo, contenido).
    fn next(&mut self, s: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
        loop {
            let [b0] = bytes::<1>(s)?;
            let fmt = b0 >> 6;
            let cs = match b0 & 0x3f {
                0 => 64 + bytes::<1>(s)?[0] as u32,
                1 => {
                    let [a, b] = bytes::<2>(s)?;
                    64 + a as u32 + b as u32 * 256
                }
                n => n as u32,
            };
            let (mut ts, mut len, mut ty) = (None, None, None);
            if fmt <= 2 {
                ts = Some(u24(s)?);
            }
            if fmt <= 1 {
                len = Some(u24(s)? as usize);
                ty = Some(bytes::<1>(s)?[0]);
            }
            if fmt == 0 {
                bytes::<4>(s)?; // id de stream: no lo necesitamos
            }
            if ts == Some(0xFF_FFFF) {
                ts = Some(u32::from_be_bytes(bytes::<4>(s)?));
            }
            let st = self.streams.entry(cs).or_default();
            if let Some(t) = ts {
                st.ts = if fmt == 0 { t } else { st.ts.wrapping_add(t) };
            }
            if let Some(l) = len {
                st.len = l;
            }
            if let Some(t) = ty {
                st.type_id = t;
            }
            let need = self.chunk.min(st.len - st.payload.len());
            let start = st.payload.len();
            st.payload.resize(start + need, 0);
            let st_payload = &mut self.streams.get_mut(&cs).unwrap().payload;
            s.read_exact(&mut st_payload[start..])?;
            let st = self.streams.get_mut(&cs).unwrap();
            if st.payload.len() == st.len {
                let body = std::mem::take(&mut st.payload);
                let t = st.type_id;
                if t == SET_CHUNK_SIZE && body.len() >= 4 {
                    self.chunk = (u32::from_be_bytes(body[..4].try_into().unwrap()) & 0x7fff_ffff) as usize;
                }
                return Ok((t, body));
            }
        }
    }

    /// Espera la respuesta `_result` a la transacción `tx`; `_error` se devuelve como fallo.
    fn wait_result(&mut self, s: &mut impl Read, tx: u32) -> io::Result<Vec<Amf>> {
        loop {
            let (t, body) = self.next(s)?;
            if t != COMMAND_AMF0 {
                continue;
            }
            let v = amf::decode(&body);
            let name = v.first().and_then(Amf::as_str).unwrap_or("");
            if v.get(1).and_then(Amf::as_num) != Some(tx as f64) {
                continue;
            }
            match name {
                "_result" => return Ok(v),
                "_error" => {
                    let desc = v.get(3).and_then(|o| o.get("description").or(o.get("code"))).and_then(Amf::as_str).unwrap_or("");
                    return Err(err(format!("el servidor rechazó la conexión: {desc}")));
                }
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_urls() {
        assert_eq!(
            RtmpUrl::parse("rtmp://live.twitch.tv/app/live_123_abc"),
            Some(RtmpUrl { tls: false, host: "live.twitch.tv".into(), port: 1935, app: "app".into(), key: "live_123_abc".into() })
        );
        let u = RtmpUrl::parse("rtmps://ingest.global-contribute.live-video.net/app/k").unwrap();
        assert_eq!((u.tls, u.port, u.tc_url()), (true, 443, "rtmps://ingest.global-contribute.live-video.net:443/app".into()));
        let u = RtmpUrl::parse("rtmp://127.0.0.1:1936/live/test").unwrap();
        assert_eq!((u.port, u.tc_url()), (1936, "rtmp://127.0.0.1:1936/live".into()));
        assert_eq!(RtmpUrl::parse("rtmp://host/app"), None);
        assert_eq!(RtmpUrl::parse("http://host/app/key"), None);
    }
}
