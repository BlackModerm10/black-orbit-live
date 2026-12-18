//! Remux sin recodificar (GRA-12): lee un .mkv escrito por la app y lo reescribe como .mp4 con `Mp4Writer`.
//! Solo entiende lo que escribe `MkvWriter` (H.264 + AAC en SimpleBlocks, sin lacing): para MKV de otros
//! programas da un error claro en vez de un archivo roto.

use std::io::{self, Read, Write};

use crate::{AudioTrack, Mp4Writer};

const EBML: u64 = 0x1A45_DFA3;
const SEGMENT: u64 = 0x1853_8067;
const TRACKS: u64 = 0x1654_AE6B;
const CLUSTER: u64 = 0x1F43_B675;
/// Tamaño «desconocido» (todos los bits a uno).
const UNKNOWN: u64 = u64::MAX;

pub struct Track {
    pub number: u64,
    /// 1 = vídeo, 2 = audio.
    pub kind: u64,
    pub codec: String,
    pub private: Vec<u8>,
    pub name: String,
    pub size: (u32, u32),
    pub rate: u32,
    pub channels: u32,
}

pub struct Block {
    pub track: u64,
    pub ts_ms: u64,
    pub key: bool,
    pub data: Vec<u8>,
}

/// Lee un cluster entero cada vez (como mucho un intervalo de claves, unos pocos MB).
pub struct MkvReader<R: Read> {
    r: R,
    /// Bytes leídos del archivo (para el progreso).
    pub pos: u64,
    pub tracks: Vec<Track>,
    cluster: Vec<u8>,
    at: usize,
    cluster_ts: u64,
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

fn eof(e: &io::Error) -> bool {
    e.kind() == io::ErrorKind::UnexpectedEof
}

impl<R: Read> MkvReader<R> {
    /// Lee la cabecera hasta las pistas (que `MkvWriter` escribe antes del primer cluster).
    pub fn new(r: R) -> io::Result<Self> {
        let mut m = Self { r, pos: 0, tracks: Vec::new(), cluster: Vec::new(), at: 0, cluster_ts: 0 };
        let (id, size) = m.head()?.ok_or_else(|| bad("el archivo está vacío"))?;
        if id != EBML || size == UNKNOWN {
            return Err(bad("no es un archivo Matroska (.mkv)"));
        }
        m.skip(size)?;
        if m.head()?.map(|h| h.0) != Some(SEGMENT) {
            return Err(bad("el .mkv no tiene segmento"));
        }
        loop {
            let (id, size) = m.head()?.ok_or_else(|| bad("el .mkv no tiene pistas"))?;
            if size == UNKNOWN || id == CLUSTER {
                return Err(bad("este .mkv no lo escribió Black Orbit Live (no se puede convertir sin recodificar)"));
            }
            if id == TRACKS {
                let body = m.exact(size)?;
                m.tracks = parse_tracks(&body)?;
                return Ok(m);
            }
            m.skip(size)?;
        }
    }

    /// El siguiente bloque, en el orden del archivo. Un final cortado (la app se cerró de golpe) es el final.
    pub fn next_block(&mut self) -> io::Result<Option<Block>> {
        loop {
            while self.at < self.cluster.len() {
                let (id, body, next) = child(&self.cluster, self.at)?;
                self.at = next;
                match id {
                    0xE7 => self.cluster_ts = uint(body),
                    0xA3 => return block(body, self.cluster_ts).map(Some),
                    0xA0 => return Err(bad("este .mkv usa BlockGroups: no lo escribió Black Orbit Live")),
                    _ => {}
                }
            }
            let (id, size) = match self.head() {
                Ok(Some(h)) => h,
                Ok(None) => return Ok(None),
                Err(e) if eof(&e) => return Ok(None),
                Err(e) => return Err(e),
            };
            if size == UNKNOWN {
                return Err(bad("cluster de tamaño desconocido: no lo escribió Black Orbit Live"));
            }
            let r = if id == CLUSTER { self.exact(size).map(|b| (self.cluster, self.at) = (b, 0)) } else { self.skip(size) };
            match r {
                Ok(()) => {}
                Err(e) if eof(&e) => return Ok(None),
                Err(e) => return Err(e),
            }
        }
    }

    /// ID y tamaño del siguiente elemento; None al final del archivo.
    fn head(&mut self) -> io::Result<Option<(u64, u64)>> {
        let mut b = [0u8];
        match self.r.read_exact(&mut b) {
            Ok(()) => self.pos += 1,
            Err(e) if eof(&e) => return Ok(None),
            Err(e) => return Err(e),
        }
        let id = self.vint_rest(b[0], false)?;
        self.r.read_exact(&mut b)?;
        self.pos += 1;
        Ok(Some((id, self.vint_rest(b[0], true)?)))
    }

    fn vint_rest(&mut self, first: u8, size: bool) -> io::Result<u64> {
        let len = first.leading_zeros() as usize + 1;
        if len > 8 {
            return Err(bad("número EBML no válido"));
        }
        let mut rest = [0u8; 7];
        self.r.read_exact(&mut rest[..len - 1])?;
        self.pos += len as u64 - 1;
        let mut d = vec![first];
        d.extend(&rest[..len - 1]);
        Ok(vint(&d, 0, size)?.0)
    }

    fn exact(&mut self, n: u64) -> io::Result<Vec<u8>> {
        let mut v = Vec::new();
        let got = self.r.by_ref().take(n).read_to_end(&mut v)? as u64;
        self.pos += got;
        if got < n {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(v)
    }

    fn skip(&mut self, n: u64) -> io::Result<()> {
        let got = io::copy(&mut self.r.by_ref().take(n), &mut io::sink())?;
        self.pos += got;
        if got < n {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(())
    }
}

/// Un número EBML en `d[at..]`: (valor, bytes). Los tamaños sin el bit de longitud y con «desconocido».
fn vint(d: &[u8], at: usize, size: bool) -> io::Result<(u64, usize)> {
    let first = *d.get(at).ok_or_else(|| bad("elemento cortado"))?;
    let len = first.leading_zeros() as usize + 1;
    let bytes = d.get(at..at + len).filter(|_| len <= 8).ok_or_else(|| bad("elemento cortado"))?;
    let mut v = bytes.iter().fold(0u64, |a, &b| a << 8 | b as u64);
    if size {
        let mask = (1u64 << (7 * len)) - 1;
        v &= mask;
        if v == mask {
            return Ok((UNKNOWN, len));
        }
    }
    Ok((v, len))
}

/// El elemento hijo en `d[at..]`: (ID, cuerpo, dónde empieza el siguiente).
fn child(d: &[u8], at: usize) -> io::Result<(u64, &[u8], usize)> {
    let (id, a) = vint(d, at, false)?;
    let (size, b) = vint(d, at + a, true)?;
    let start = at + a + b;
    let end = start.checked_add(size as usize).filter(|&e| size != UNKNOWN && e <= d.len()).ok_or_else(|| bad("elemento cortado"))?;
    Ok((id, &d[start..end], end))
}

fn children(d: &[u8]) -> impl Iterator<Item = io::Result<(u64, &[u8])>> {
    let mut at = 0;
    std::iter::from_fn(move || {
        (at < d.len()).then(|| {
            child(d, at).map(|(id, body, next)| {
                at = next;
                (id, body)
            })
        })
    })
}

fn uint(d: &[u8]) -> u64 {
    d.iter().fold(0u64, |a, &b| a << 8 | b as u64)
}

fn float(d: &[u8]) -> f64 {
    match d.len() {
        4 => f32::from_be_bytes(d.try_into().unwrap()) as f64,
        8 => f64::from_be_bytes(d.try_into().unwrap()),
        _ => 0.0,
    }
}

fn parse_tracks(body: &[u8]) -> io::Result<Vec<Track>> {
    let mut out = Vec::new();
    for e in children(body) {
        let (id, entry) = e?;
        if id != 0xAE {
            continue;
        }
        let mut t = Track { number: 0, kind: 0, codec: String::new(), private: Vec::new(), name: String::new(), size: (0, 0), rate: 0, channels: 0 };
        for f in children(entry) {
            let (id, v) = f?;
            match id {
                0xD7 => t.number = uint(v),
                0x83 => t.kind = uint(v),
                0x86 => t.codec = String::from_utf8_lossy(v).into_owned(),
                0x63A2 => t.private = v.to_vec(),
                0x536E => t.name = String::from_utf8_lossy(v).into_owned(),
                0xE0 | 0xE1 => {
                    for g in children(v) {
                        let (id, v) = g?;
                        match id {
                            0xB0 => t.size.0 = uint(v) as u32,
                            0xBA => t.size.1 = uint(v) as u32,
                            0xB5 => t.rate = float(v) as u32,
                            0x9F => t.channels = uint(v) as u32,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        out.push(t);
    }
    Ok(out)
}

fn block(body: &[u8], cluster_ts: u64) -> io::Result<Block> {
    let (track, n) = vint(body, 0, true)?;
    let h = body.get(n..n + 3).ok_or_else(|| bad("bloque cortado"))?;
    if h[2] & 0x06 != 0 {
        return Err(bad("este .mkv usa lacing: no lo escribió Black Orbit Live"));
    }
    let rel = i16::from_be_bytes([h[0], h[1]]) as i64;
    Ok(Block { track, ts_ms: (cluster_ts as i64 + rel).max(0) as u64, key: h[2] & 0x80 != 0, data: body[n + 3..].to_vec() })
}

/// avcC (CodecPrivate) → SPS y PPS en Annex B, y los bytes de longitud de cada NAL en los bloques.
fn avcc_header(c: &[u8]) -> io::Result<(Vec<u8>, usize)> {
    let short = || bad("la configuración del vídeo está incompleta");
    let nal_len = (*c.get(4).ok_or_else(short)? & 3) as usize + 1;
    let (mut out, mut i) = (Vec::new(), 5);
    for mask in [0x1F, 0xFF] {
        let n = *c.get(i).ok_or_else(short)? & mask;
        i += 1;
        for _ in 0..n {
            let len = c.get(i..i + 2).map(|l| u16::from_be_bytes([l[0], l[1]]) as usize).ok_or_else(short)?;
            out.extend([0, 0, 0, 1]);
            out.extend(c.get(i + 2..i + 2 + len).ok_or_else(short)?);
            i += 2 + len;
        }
    }
    Ok((out, nal_len))
}

/// NALs con su longitud delante (AVCC) → Annex B, que es lo que recibe `Mp4Writer`.
fn to_annexb(d: &[u8], nal_len: usize, out: &mut Vec<u8>) -> io::Result<()> {
    let mut i = 0;
    while i < d.len() {
        let len = d.get(i..i + nal_len).map(uint).ok_or_else(|| bad("fotograma cortado"))? as usize;
        out.extend([0, 0, 0, 1]);
        out.extend(d.get(i + nal_len..i + nal_len + len).ok_or_else(|| bad("fotograma cortado"))?);
        i += nal_len + len;
    }
    Ok(())
}

/// Copia vídeo y todas las pistas de audio de un .mkv propio a un .mp4, sin recodificar. `progress` recibe
/// los bytes leídos. Devuelve el escritor y la duración del vídeo en ms.
pub fn mkv_to_mp4<R: Read, W: Write>(r: R, w: W, mut progress: impl FnMut(u64)) -> io::Result<(W, u64)> {
    let mut m = MkvReader::new(r)?;
    let video = m.tracks.iter().find(|t| t.kind == 1).ok_or_else(|| bad("el .mkv no tiene vídeo"))?;
    if video.codec != "V_MPEG4/ISO/AVC" {
        return Err(bad(&format!("el vídeo es {}: solo se convierte H.264", video.codec)));
    }
    let (header, nal_len) = avcc_header(&video.private)?;
    let (vnum, size) = (video.number, video.size);
    let audio: Vec<&Track> = m.tracks.iter().filter(|t| t.kind == 2).collect();
    if let Some(t) = audio.iter().find(|t| t.codec != "A_AAC") {
        return Err(bad(&format!("la pista {} es {}: solo se convierte AAC", t.name, t.codec)));
    }
    let anums: Vec<u64> = audio.iter().map(|t| t.number).collect();
    let tracks = audio.iter().map(|t| AudioTrack { name: t.name.clone(), config: t.private.clone(), rate: t.rate, channels: t.channels }).collect();
    let mut out = Mp4Writer::new(w, size.0, size.1, tracks);
    let (mut first, mut span) = (None, (0, 0));
    let mut frame = Vec::new();
    while let Some(b) = m.next_block()? {
        if b.track == vnum {
            frame.clear();
            // el primer clave lleva delante SPS y PPS: el .mp4 los saca de ahí para su cabecera
            if first.is_none() && b.key {
                frame.extend(&header);
                first = Some(b.ts_ms);
            }
            to_annexb(&b.data, nal_len, &mut frame)?;
            out.video(&frame, b.ts_ms, b.key)?;
            span = (first.unwrap_or(b.ts_ms), b.ts_ms);
        } else if let Some(i) = anums.iter().position(|n| *n == b.track) {
            out.audio(i, &b.data, b.ts_ms)?;
        }
        progress(m.pos);
    }
    progress(m.pos);
    if first.is_none() {
        return Err(bad("el .mkv no tiene ningún fotograma de vídeo"));
    }
    Ok((out.finish()?, span.1 - span.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::MkvWriter;
    use std::io::Cursor;

    const KEY: [u8; 20] = [0, 0, 0, 1, 0x67, 0x64, 0, 0x2A, 0, 0, 0, 1, 0x68, 0xEE, 0, 0, 0, 1, 0x65, 0xAA];
    const INTER: [u8; 6] = [0, 0, 0, 1, 0x41, 0xBB];

    /// 6 s a 60 FPS (clave cada 2 s) con dos pistas de audio, como una grabación de la app.
    fn sample() -> Vec<u8> {
        let tracks = ["Mezcla", "mic"].map(|n| AudioTrack { name: n.into(), config: vec![0x11, 0x90], rate: 48_000, channels: 2 }).to_vec();
        let mut m = MkvWriter::new(Cursor::new(Vec::new()), 1280, 720, tracks);
        for f in 0..360u64 {
            let ts = 500 + f * 1000 / 60;
            m.video(if f % 120 == 0 { &KEY } else { &INTER }, ts, f % 120 == 0).unwrap();
            m.audio(0, &[1, 2, 3], ts).unwrap();
            m.audio(1, &[4, 5], ts).unwrap();
        }
        m.finish().unwrap().into_inner()
    }

    #[test]
    fn reads_back_what_the_writer_wrote() {
        let mut r = MkvReader::new(Cursor::new(sample())).unwrap();
        let kinds: Vec<(u64, &str, &str)> = r.tracks.iter().map(|t| (t.kind, t.codec.as_str(), t.name.as_str())).collect();
        assert_eq!(kinds, [(1, "V_MPEG4/ISO/AVC", "Vídeo"), (2, "A_AAC", "Mezcla"), (2, "A_AAC", "mic")]);
        assert_eq!((r.tracks[0].size, r.tracks[1].rate, r.tracks[1].channels), ((1280, 720), 48_000, 2));
        let (mut video, mut keys, mut audio, mut last) = (0, 0, [0; 2], 0);
        while let Some(b) = r.next_block().unwrap() {
            match b.track {
                1 => {
                    video += 1;
                    keys += b.key as u32;
                    assert!(b.ts_ms >= last, "el vídeo va en orden");
                    last = b.ts_ms;
                }
                n => audio[n as usize - 2] += 1,
            }
        }
        assert_eq!((video, keys, audio), (360, 3, [360, 360]));
        assert_eq!(last, 359 * 1000 / 60, "las marcas empiezan en 0 en el primer clave");
    }

    #[test]
    fn a_cut_file_reads_until_the_cut() {
        let full = sample();
        let mut r = MkvReader::new(Cursor::new(full[..full.len() * 2 / 3].to_vec())).unwrap();
        let mut n = 0;
        while r.next_block().unwrap().is_some() {
            n += 1;
        }
        assert!(n > 0 && n < 360 * 3, "{n}");
    }

    #[test]
    fn remuxes_to_mp4_with_one_fragment_per_keyframe() {
        let mkv = sample();
        let mut seen = 0;
        let (mp4, ms) = mkv_to_mp4(Cursor::new(&mkv), Vec::new(), |p| seen = p).unwrap();
        assert_eq!(seen, mkv.len() as u64, "el progreso llega al final");
        assert_eq!(ms, 359 * 1000 / 60);
        let mut boxes = Vec::new();
        let mut i = 0;
        while i + 8 <= mp4.len() {
            let len = u32::from_be_bytes(mp4[i..i + 4].try_into().unwrap()) as usize;
            boxes.push(String::from_utf8_lossy(&mp4[i + 4..i + 8]).into_owned());
            i += len.max(8);
        }
        assert_eq!(i, mp4.len(), "los tamaños de las cajas cuadran");
        assert_eq!(boxes, ["ftyp", "moov", "moof", "mdat", "moof", "mdat", "moof", "mdat"]);
        // la cabecera lleva el SPS del avcC y las dos pistas de audio
        let find = |pat: &[u8]| mp4.windows(pat.len()).any(|w| w == pat);
        assert!(find(b"avcC") && find(&[0x67, 0x64, 0, 0x2A]) && mp4.windows(4).filter(|w| w == b"mp4a").count() == 2);
    }

    #[test]
    fn refuses_foreign_files() {
        assert!(MkvReader::new(Cursor::new(b"RIFF....WAVE".to_vec())).is_err());
        assert!(MkvReader::new(Cursor::new(Vec::new())).is_err());
    }
}
