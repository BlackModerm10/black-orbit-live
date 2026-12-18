//! Grabación en Matroska (.mkv): H.264, HEVC o AV1 + una o varias pistas AAC (GRA-01, MIX-15, SAL-07/08).
//! Se escribe en streaming con tamaño de segmento "desconocido": si el programa se cierra de golpe el
//! archivo se puede reproducir igualmente (solo le faltan la duración y el índice para saltar).

use std::io::{self, Seek, SeekFrom, Write};

use crate::video::{self, Codec};

const SEGMENT: &[u8] = &[0x18, 0x53, 0x80, 0x67];
const CLUSTER: &[u8] = &[0x1F, 0x43, 0xB6, 0x75];
const CUES: &[u8] = &[0x1C, 0x53, 0xBB, 0x6B];
/// Hueco reservado tras la cabecera para el SeekHead (que dice dónde está el índice), escrito al cerrar.
const SEEK_SPACE: usize = 32;
/// Un cluster como mucho cada 30 s: las marcas de tiempo de bloque son relativas y de 16 bits.
const MAX_CLUSTER_MS: u64 = 30_000;

#[derive(Clone)]
pub struct AudioTrack {
    pub name: String,
    /// AudioSpecificConfig del codificador AAC.
    pub config: Vec<u8>,
    pub rate: u32,
    pub channels: u32,
}

pub struct MkvWriter<W: Write + Seek> {
    w: W,
    codec: Codec,
    size: (u32, u32),
    audio: Vec<AudioTrack>,
    /// Posiciones (absolutas) a completar al cerrar.
    segment_data: u64,
    duration_at: u64,
    seek_at: u64,
    started: bool,
    /// Audio que llega antes del primer fotograma clave (aún no hay SPS/PPS para la cabecera).
    pending: Vec<(usize, Vec<u8>, u64)>,
    cluster: Vec<u8>,
    cluster_ts: Option<u64>,
    /// (instante, posición del cluster respecto al segmento) de cada cluster que empieza en un clave.
    cues: Vec<(u64, u64)>,
    last_ts: u64,
    /// Instante del primer fotograma clave: el archivo empieza ahí (sin audio sin imagen al principio).
    offset: u64,
}

impl<W: Write + Seek> MkvWriter<W> {
    pub fn new(w: W, width: u32, height: u32, audio: Vec<AudioTrack>) -> Self {
        Self { w, codec: Codec::H264, size: (width, height), audio, segment_data: 0, duration_at: 0, seek_at: 0, started: false, pending: Vec::new(), cluster: Vec::new(), cluster_ts: None, cues: Vec::new(), last_ts: 0, offset: 0 }
    }

    /// Vídeo HEVC o AV1 en vez de H.264 (antes del primer fotograma).
    pub fn with_codec(mut self, codec: Codec) -> Self {
        self.codec = codec;
        self
    }

    /// Un fotograma en Annex B (OBUs en AV1). Hasta el primer clave (que trae los parámetros) no se escribe nada.
    pub fn video(&mut self, annexb: &[u8], ts_ms: u64, key: bool) -> io::Result<()> {
        if !self.started {
            let (Some(private), true) = (video::config_record(self.codec, annexb), key) else { return Ok(()) };
            self.header(&private)?;
            self.offset = ts_ms;
            // primero el clave, que abre el primer cluster; luego el audio guardado que ya le toca
            self.block(1, &video::sample(self.codec, annexb), 0, key)?;
            for (track, data, ts) in std::mem::take(&mut self.pending) {
                self.audio(track, &data, ts)?;
            }
            return Ok(());
        }
        self.block(1, &video::sample(self.codec, annexb), ts_ms.saturating_sub(self.offset), key)
    }

    /// Un fotograma AAC en bruto de la pista de audio `track` (0 = la primera).
    pub fn audio(&mut self, track: usize, raw: &[u8], ts_ms: u64) -> io::Result<()> {
        if !self.started {
            self.pending.push((track, raw.to_vec(), ts_ms));
            return Ok(());
        }
        if ts_ms < self.offset {
            return Ok(()); // de antes del primer fotograma
        }
        self.block(track + 2, raw, ts_ms - self.offset, false)
    }

    /// Cierra el último cluster, escribe el índice y completa duración y tamaño. Sin esto el archivo
    /// sigue siendo válido, solo que sin duración ni saltos rápidos.
    pub fn finish(mut self) -> io::Result<W> {
        if !self.started {
            return Ok(self.w); // no llegó ningún fotograma clave: archivo vacío
        }
        self.flush_cluster()?;
        let cues_pos = self.w.stream_position()? - self.segment_data;
        let mut cues = Vec::new();
        for (ts, pos) in &self.cues {
            let mut tp = Vec::new();
            uint(&mut tp, &[0xF7], 1);
            uint(&mut tp, &[0xF1], *pos);
            let mut cp = Vec::new();
            uint(&mut cp, &[0xB3], *ts);
            el(&mut cp, &[0xB7], &tp);
            el(&mut cues, &[0xBB], &cp);
        }
        let mut out = Vec::new();
        el(&mut out, CUES, &cues);
        self.w.write_all(&out)?;
        let end = self.w.stream_position()?;

        let mut seek = Vec::new();
        el(&mut seek, &[0x53, 0xAB], CUES);
        uint(&mut seek, &[0x53, 0xAC], cues_pos);
        let mut head = Vec::new();
        el(&mut head, &[0x4D, 0xBB], &seek);
        let mut sh = Vec::new();
        el(&mut sh, &[0x11, 0x4D, 0x9B, 0x74], &head);
        // el resto del hueco queda como Void (relleno)
        sh.extend([0xEC, 0x80 | (SEEK_SPACE - sh.len() - 2) as u8]);
        sh.resize(SEEK_SPACE, 0);
        self.w.seek(SeekFrom::Start(self.seek_at))?;
        self.w.write_all(&sh)?;
        self.w.seek(SeekFrom::Start(self.duration_at))?;
        self.w.write_all(&(self.last_ts as f64).to_be_bytes())?;
        self.w.seek(SeekFrom::Start(self.segment_data - 8))?;
        self.w.write_all(&(0x0100_0000_0000_0000 | (end - self.segment_data)).to_be_bytes())?;
        self.w.seek(SeekFrom::Start(end))?;
        self.w.flush()?;
        Ok(self.w)
    }

    fn header(&mut self, avcc: &[u8]) -> io::Result<()> {
        let mut ebml = Vec::new();
        uint(&mut ebml, &[0x42, 0x86], 1);
        uint(&mut ebml, &[0x42, 0xF7], 1);
        uint(&mut ebml, &[0x42, 0xF2], 4);
        uint(&mut ebml, &[0x42, 0xF3], 8);
        el(&mut ebml, &[0x42, 0x82], b"matroska");
        uint(&mut ebml, &[0x42, 0x87], 4);
        uint(&mut ebml, &[0x42, 0x85], 2);
        let mut out = Vec::new();
        el(&mut out, &[0x1A, 0x45, 0xDF, 0xA3], &ebml);
        // tamaño "desconocido" (8 bytes): se completa al cerrar
        out.extend(SEGMENT);
        out.extend([0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
        let start = self.w.stream_position()?;
        self.segment_data = start + out.len() as u64;

        self.seek_at = start + out.len() as u64;
        out.extend([0xEC, 0x80 | (SEEK_SPACE - 2) as u8]);
        out.resize(out.len() + SEEK_SPACE - 2, 0);

        let mut info = Vec::new();
        uint(&mut info, &[0x2A, 0xD7, 0xB1], 1_000_000); // marcas en milisegundos
        el(&mut info, &[0x4D, 0x80], b"Black Orbit Live");
        el(&mut info, &[0x57, 0x41], b"Black Orbit Live");
        // Duration: float de 8 bytes a 0, se completa al cerrar
        info.extend([0x44, 0x89, 0x88]);
        let duration_in_info = info.len();
        info.extend([0; 8]);
        let info_start = out.len();
        el(&mut out, &[0x15, 0x49, 0xA9, 0x66], &info);
        // ID (4) + tamaño (1, la info cabe en < 127 bytes)
        self.duration_at = start + (info_start + 5 + duration_in_info) as u64;

        let mut tracks = Vec::new();
        let mut v = Vec::new();
        uint(&mut v, &[0xB0], self.size.0 as u64);
        uint(&mut v, &[0xBA], self.size.1 as u64);
        let mut t = track_entry(1, 1, "Vídeo", video::mkv_codec_id(self.codec), avcc, true);
        el(&mut t, &[0xE0], &v);
        el(&mut tracks, &[0xAE], &t);
        for (i, a) in self.audio.iter().enumerate() {
            let mut au = Vec::new();
            float(&mut au, &[0xB5], a.rate as f64);
            uint(&mut au, &[0x9F], a.channels as u64);
            let mut t = track_entry(i as u64 + 2, 2, &a.name, "A_AAC", &a.config, i == 0);
            el(&mut t, &[0xE1], &au);
            el(&mut tracks, &[0xAE], &t);
        }
        el(&mut out, &[0x16, 0x54, 0xAE, 0x6B], &tracks);
        self.w.write_all(&out)?;
        self.started = true;
        Ok(())
    }

    fn block(&mut self, track: usize, data: &[u8], ts: u64, key: bool) -> io::Result<()> {
        // el audio puede llegar unos ms por detrás del clave que abrió el cluster: relativo negativo, válido
        if self.cluster_ts.is_none_or(|c| key || ts.saturating_sub(c) > MAX_CLUSTER_MS || ts + 1000 < c) {
            self.flush_cluster()?;
            if key {
                let pos = self.w.stream_position()? - self.segment_data;
                self.cues.push((ts, pos));
            }
            self.cluster_ts = Some(ts);
            uint(&mut self.cluster, &[0xE7], ts);
        }
        let mut b = vec![0x80 | track as u8];
        b.extend(((ts as i64 - self.cluster_ts.unwrap() as i64) as i16).to_be_bytes());
        b.push(if key || track > 1 { 0x80 } else { 0 });
        b.extend(data);
        el(&mut self.cluster, &[0xA3], &b);
        self.last_ts = self.last_ts.max(ts);
        Ok(())
    }

    fn flush_cluster(&mut self) -> io::Result<()> {
        if self.cluster.is_empty() {
            return Ok(());
        }
        let mut out = Vec::with_capacity(self.cluster.len() + 12);
        el(&mut out, CLUSTER, &self.cluster);
        self.w.write_all(&out)?;
        self.cluster.clear();
        Ok(())
    }
}

fn track_entry(number: u64, kind: u64, name: &str, codec: &str, private: &[u8], default: bool) -> Vec<u8> {
    let mut t = Vec::new();
    uint(&mut t, &[0xD7], number);
    uint(&mut t, &[0x73, 0xC5], number);
    uint(&mut t, &[0x83], kind);
    uint(&mut t, &[0x9C], 0);
    uint(&mut t, &[0x88], default as u64);
    el(&mut t, &[0x53, 0x6E], name.as_bytes());
    el(&mut t, &[0x22, 0xB5, 0x9C], b"und");
    el(&mut t, &[0x86], codec.as_bytes());
    el(&mut t, &[0x63, 0xA2], private);
    t
}

/// Tamaño EBML con el mínimo de bytes.
fn size(out: &mut Vec<u8>, n: u64) {
    let len = (1..=8).find(|&l| n < (1u64 << (7 * l)) - 1).unwrap_or(8);
    let v = n | (1u64 << (7 * len));
    out.extend(&v.to_be_bytes()[8 - len..]);
}

fn el(out: &mut Vec<u8>, id: &[u8], body: &[u8]) {
    out.extend(id);
    size(out, body.len() as u64);
    out.extend(body);
}

fn uint(out: &mut Vec<u8>, id: &[u8], v: u64) {
    let b = v.to_be_bytes();
    let skip = b.iter().take(7).take_while(|&&x| x == 0).count();
    el(out, id, &b[skip..]);
}

fn float(out: &mut Vec<u8>, id: &[u8], v: f64) {
    el(out, id, &v.to_be_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn encodes_sizes() {
        let enc = |n| {
            let mut v = Vec::new();
            size(&mut v, n);
            v
        };
        assert_eq!(enc(0), [0x80]);
        assert_eq!(enc(126), [0xFE]);
        assert_eq!(enc(127), [0x40, 0x7F]); // 0xFF (todo unos) significa "desconocido"
        assert_eq!(enc(300), [0x41, 0x2C]);
    }

    #[test]
    fn hevc_and_av1_get_their_codec_private() {
        // HEVC: VPS, SPS (perfil Main, nivel 4.1) y PPS delante del IDR
        let key = [0, 0, 0, 1, 0x40, 1, 0x0C, 1, 0, 0, 0, 1, 0x42, 1, 1, 1, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 0x7B, 0xA0, 0, 0, 0, 1, 0x44, 1, 0xC1, 0, 0, 0, 1, 0x26, 1, 0xAF];
        let mut m = MkvWriter::new(Cursor::new(Vec::new()), 64, 64, Vec::new()).with_codec(Codec::Hevc);
        m.video(&key, 0, true).unwrap();
        let f = m.finish().unwrap().into_inner();
        let find = |f: &[u8], pat: &[u8]| f.windows(pat.len()).position(|w| w == pat);
        assert!(find(&f, b"V_MPEGH/ISO/HEVC").is_some());
        let hvcc = crate::video::config_record(Codec::Hevc, &key).unwrap();
        assert!(find(&f, &[&[0x63, 0xA2, 0x80 | hvcc.len() as u8][..], &hvcc].concat()).is_some(), "CodecPrivate = hvcC");
        assert!(find(&f, &[0, 0, 0, 3, 0x26, 1, 0xAF]).is_some(), "el IDR con su longitud");
        // AV1: sequence header + frame; el delimitador temporal no se escribe
        let tu = [0x12, 0, 0x0A, 5, 0, 0, 0, 0x40, 0xFF, 0x32, 3, 7, 8, 9];
        let mut m = MkvWriter::new(Cursor::new(Vec::new()), 64, 64, Vec::new()).with_codec(Codec::Av1);
        m.video(&tu, 0, true).unwrap();
        let f = m.finish().unwrap().into_inner();
        assert!(find(&f, b"V_AV1").is_some());
        assert!(find(&f, &[0x63, 0xA2, 0x80 | 11, 0x81, 0x08, 0x0C, 0, 0x0A, 5, 0, 0, 0, 0x40, 0xFF]).is_some(), "CodecPrivate = av1C");
        assert!(find(&f, &[0x12, 0]).is_none());
    }

    #[test]
    fn writes_header_clusters_and_patches_on_finish() {
        let track = AudioTrack { name: "Mezcla".into(), config: vec![0x11, 0x90], rate: 48_000, channels: 2 };
        let mut m = MkvWriter::new(Cursor::new(Vec::new()), 1920, 1080, vec![track]);
        let key = [0, 0, 0, 1, 0x67, 0x64, 0, 0x2A, 0, 0, 0, 1, 0x68, 0xEE, 0, 0, 0, 1, 0x65, 0xAA];
        m.audio(0, &[0xDE, 0xAD, 0xBE, 0xEF], 0).unwrap(); // antes del clave: se descarta
        m.audio(0, &[9], 10).unwrap(); // a la vez que el clave: se guarda
        m.video(&[0, 0, 0, 1, 0x41, 0xBB], 0, false).unwrap(); // sin clave: se ignora
        m.video(&key, 10, true).unwrap();
        m.audio(0, &[4, 5], 21).unwrap();
        m.video(&[0, 0, 0, 1, 0x41, 0xBB], 27, false).unwrap();
        m.video(&key, 2010, true).unwrap();
        let f = m.finish().unwrap().into_inner();
        let find = |pat: &[u8]| f.windows(pat.len()).position(|w| w == pat);
        assert_eq!(&f[..4], [0x1A, 0x45, 0xDF, 0xA3]);
        assert!(find(b"V_MPEG4/ISO/AVC").is_some() && find(b"A_AAC").is_some());
        let avcc = [1, 0x64, 0, 0x2A, 0xFF, 0xE1, 0, 4, 0x67, 0x64, 0, 0x2A, 1, 0, 2, 0x68, 0xEE];
        assert!(find(&[&[0x63, 0xA2, 0x80 | avcc.len() as u8][..], &avcc].concat()).is_some(), "CodecPrivate = avcC");
        // uno por clave (el archivo empieza en el primero) y el índice al final
        assert_eq!(f.windows(4).filter(|w| *w == CLUSTER).count(), 2);
        assert!(find(&[0xDE, 0xAD, 0xBE, 0xEF]).is_none());
        // el último: el primero es el SeekID dentro del SeekHead
        let cues = f.windows(4).rposition(|w| w == CUES).unwrap();
        // el tamaño del segmento ya no es "desconocido" y llega justo al final
        let seg = find(SEGMENT).unwrap() + 4;
        let len = u64::from_be_bytes(f[seg..seg + 8].try_into().unwrap()) & 0x00FF_FFFF_FFFF_FFFF;
        assert_eq!(seg as u64 + 8 + len, f.len() as u64);
        // SeekHead apunta al índice
        let sp = find(&[0x53, 0xAC]).unwrap();
        let n = (f[sp + 2] & 0x7F) as usize;
        let pos = f[sp + 3..sp + 3 + n].iter().fold(0u64, |a, &b| a << 8 | b as u64);
        assert_eq!(seg as u64 + 8 + pos, cues as u64);
        // duración = última marca menos el inicio (2010 - 10 ms)
        let d = find(&[0x44, 0x89, 0x88]).unwrap() + 3;
        assert_eq!(f64::from_be_bytes(f[d..d + 8].try_into().unwrap()), 2000.0);
    }
}
