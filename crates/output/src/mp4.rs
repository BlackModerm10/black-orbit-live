//! Grabación en MP4 fragmentado («MP4 híbrido», GRA-02): H.264 + una o varias pistas AAC.
//! La cabecera va al principio y luego un fragmento (moof + mdat) por cada fotograma clave: si el programa
//! se cierra de golpe el archivo se reproduce hasta el último fragmento completo, sin reparar nada.
//! shortcut: sin índice (mfra/sidx) al cerrar; los reproductores saltan igual, algo más lento en archivos largos.

use std::io::{self, Write};

use crate::{AudioTrack, flv};

pub struct Mp4Writer<W: Write> {
    w: W,
    size: (u32, u32),
    audio: Vec<AudioTrack>,
    started: bool,
    /// Instante del primer fotograma clave: el archivo empieza ahí.
    offset: u64,
    /// Audio que llega antes del primer clave (aún no hay SPS/PPS para la cabecera).
    pending: Vec<(usize, Vec<u8>, u64)>,
    /// Fragmento en curso: vídeo (datos AVCC, ms, clave) y audio por pista (datos, ms).
    video: Vec<(Vec<u8>, u64, bool)>,
    tracks: Vec<Vec<(Vec<u8>, u64)>>,
    seq: u32,
    last_video_ms: u64,
}

impl<W: Write> Mp4Writer<W> {
    pub fn new(w: W, width: u32, height: u32, audio: Vec<AudioTrack>) -> Self {
        let tracks = vec![Vec::new(); audio.len()];
        Self { w, size: (width, height), audio, started: false, offset: 0, pending: Vec::new(), video: Vec::new(), tracks, seq: 0, last_video_ms: 0 }
    }

    /// Un fotograma en Annex B. Hasta el primer clave (que trae SPS/PPS) no se escribe nada.
    pub fn video(&mut self, annexb: &[u8], ts_ms: u64, key: bool) -> io::Result<()> {
        let nals = flv::nal_units(annexb);
        if !self.started {
            let sps = nals.iter().find(|n| flv::nal_type(n) == flv::NAL_SPS);
            let pps = nals.iter().find(|n| flv::nal_type(n) == flv::NAL_PPS);
            let (Some(sps), Some(pps), true) = (sps, pps, key) else { return Ok(()) };
            let header = self.header(&flv::avc_sequence_header(sps, pps)[5..]);
            self.w.write_all(&header)?;
            (self.started, self.offset) = (true, ts_ms);
            for (track, data, ts) in std::mem::take(&mut self.pending) {
                self.audio(track, &data, ts)?;
            }
        } else if key {
            // el clave nuevo cierra el fragmento anterior: ya se sabe cuánto dura su último fotograma
            self.flush(ts_ms.saturating_sub(self.offset))?;
        }
        let ts = ts_ms.saturating_sub(self.offset);
        self.last_video_ms = ts;
        self.video.push((flv::avc_frame(&nals, key)[5..].to_vec(), ts, key));
        Ok(())
    }

    /// Un fotograma AAC en bruto de la pista de audio `track` (0 = la primera).
    pub fn audio(&mut self, track: usize, raw: &[u8], ts_ms: u64) -> io::Result<()> {
        if !self.started {
            self.pending.push((track, raw.to_vec(), ts_ms));
        } else if ts_ms >= self.offset
            && let Some(t) = self.tracks.get_mut(track)
        {
            t.push((raw.to_vec(), ts_ms - self.offset));
        }
        Ok(())
    }

    /// Escribe el último fragmento. Sin esto el archivo sigue valiendo, solo le faltan los últimos segundos.
    pub fn finish(mut self) -> io::Result<W> {
        if self.started {
            let end = self.last_video_ms + 17; // un fotograma a 60 FPS
            self.flush(end)?;
        }
        self.w.flush()?;
        Ok(self.w)
    }

    fn header(&self, avcc: &[u8]) -> Vec<u8> {
        let mut out = bx(b"ftyp", &[b"isom".as_slice(), &0x200u32.to_be_bytes(), b"isom", b"iso6", b"avc1", b"mp41"].concat());
        let n = 1 + self.audio.len() as u32;
        let mut moov = full(b"mvhd", 0, &[&[0u8; 8][..], &1000u32.to_be_bytes(), &0u32.to_be_bytes(), &0x0001_0000u32.to_be_bytes(), &0x0100u16.to_be_bytes(), &[0; 10], &MATRIX, &[0; 24], &(n + 1).to_be_bytes()].concat());
        let (w, h) = self.size;
        let mut avc1 = [&[0u8; 6][..], &1u16.to_be_bytes(), &[0; 16], &(w as u16).to_be_bytes(), &(h as u16).to_be_bytes(), &0x0048_0000u32.to_be_bytes(), &0x0048_0000u32.to_be_bytes(), &[0; 4], &1u16.to_be_bytes(), &[0; 32], &0x18u16.to_be_bytes(), &0xFFFFu16.to_be_bytes()].concat();
        avc1.extend(bx(b"avcC", avcc));
        moov.extend(trak(1, b"vide", 1000, (w, h), true, "Vídeo", &bx(b"avc1", &avc1)));
        for (i, a) in self.audio.iter().enumerate() {
            let mut mp4a = [&[0u8; 6][..], &1u16.to_be_bytes(), &[0; 8], &(a.channels as u16).to_be_bytes(), &16u16.to_be_bytes(), &[0; 4], &(a.rate << 16).to_be_bytes()].concat();
            mp4a.extend(esds(&a.config));
            // solo la primera pista suena por defecto; las demás (una por fuente) se eligen en el editor
            moov.extend(trak(i as u32 + 2, b"soun", a.rate, (0, 0), i == 0, &a.name, &bx(b"mp4a", &mp4a)));
        }
        let trex: Vec<u8> = (1..=n).flat_map(|id| full(b"trex", 0, &[&id.to_be_bytes()[..], &1u32.to_be_bytes(), &[0; 12]].concat())).collect();
        moov.extend(bx(b"mvex", &trex));
        out.extend(bx(b"moov", &moov));
        out
    }

    /// Escribe lo acumulado como un fragmento; `video_end` es el instante en que acaba el último fotograma.
    fn flush(&mut self, video_end: u64) -> io::Result<()> {
        if self.video.is_empty() {
            return Ok(());
        }
        self.seq += 1;
        // cada traf: (id, tiempo base, [(tamaño, duración, flags)], datos); flags None = audio (sin flags por muestra)
        type Traf = (u32, u64, Vec<(u32, u32, Option<u32>)>, Vec<u8>);
        let mut trafs: Vec<Traf> = Vec::new();
        let video = std::mem::take(&mut self.video);
        let mut samples = Vec::new();
        let mut data = Vec::new();
        for (i, (d, ts, key)) in video.iter().enumerate() {
            let next = video.get(i + 1).map_or(video_end, |v| v.1);
            samples.push((d.len() as u32, next.saturating_sub(*ts).max(1) as u32, Some(if *key { 0x0200_0000 } else { 0x0101_0000 })));
            data.extend(d);
        }
        trafs.push((1, video[0].1, samples, data));
        for (i, t) in self.tracks.iter_mut().enumerate() {
            let t = std::mem::take(t);
            if let Some((_, first)) = t.first() {
                let rate = self.audio[i].rate as u64;
                let samples = t.iter().map(|(d, _)| (d.len() as u32, 1024, None)).collect();
                trafs.push((i as u32 + 2, first * rate / 1000, samples, t.into_iter().flat_map(|(d, _)| d).collect()));
            }
        }
        // primero se arma el moof con desplazamientos a cero para saber su tamaño, luego con los buenos
        let build = |offsets: &[u32]| {
            let mut moof = full(b"mfhd", 0, &self.seq.to_be_bytes());
            for ((id, base, samples, _), off) in trafs.iter().zip(offsets) {
                let video = samples.first().is_some_and(|s| s.2.is_some());
                let mut traf = full(b"tfhd", 0x02_0000, &id.to_be_bytes()); // base = inicio del moof
                traf.extend(full(b"tfdt", 0, &base.to_be_bytes())); // versión 1 (64 bits), la pone `full`
                let mut run = [(samples.len() as u32).to_be_bytes(), off.to_be_bytes()].concat();
                for (size, dur, flags) in samples {
                    run.extend(dur.to_be_bytes());
                    run.extend(size.to_be_bytes());
                    if let Some(f) = flags {
                        run.extend(f.to_be_bytes());
                    }
                }
                traf.extend(full(b"trun", if video { 0x701 } else { 0x301 }, &run));
                moof.extend(bx(b"traf", &traf));
            }
            bx(b"moof", &moof)
        };
        let moof_len = build(&vec![0; trafs.len()]).len() as u32;
        let mut offsets = Vec::new();
        let mut at = moof_len + 8; // tras la cabecera del mdat
        for (.., d) in &trafs {
            offsets.push(at);
            at += d.len() as u32;
        }
        let moof = build(&offsets);
        let mdat: Vec<u8> = trafs.iter().flat_map(|t| t.3.iter().copied()).collect();
        self.w.write_all(&moof)?;
        self.w.write_all(&bx(b"mdat", &mdat))?;
        // escrito al disco en cada fragmento: es lo que sobrevive a un cierre de golpe
        self.w.flush()
    }
}

const MATRIX: [u8; 36] = [0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0, 0, 0];

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend(kind);
    v.extend(body);
    v
}

fn full(kind: &[u8; 4], version_flags: u32, body: &[u8]) -> Vec<u8> {
    let version = if kind == b"tfdt" { 1u32 << 24 } else { 0 };
    bx(kind, &[&(version | version_flags).to_be_bytes()[..], body].concat())
}

/// `name`: el nombre de la pista que enseñan los editores y reproductores (en hdlr y en udta/name).
fn trak(id: u32, handler: &[u8; 4], timescale: u32, (w, h): (u32, u32), enabled: bool, name: &str, entry: &[u8]) -> Vec<u8> {
    let audio = handler == b"soun";
    let flags = if enabled { 3 } else { 2 }; // activa + en la película
    let tkhd = full(b"tkhd", flags, &[&[0u8; 8][..], &id.to_be_bytes(), &[0; 4], &0u32.to_be_bytes(), &[0; 8], &[0; 2], &(audio as u16).to_be_bytes(), &(if audio { 0x0100u16 } else { 0 }).to_be_bytes(), &[0; 2], &MATRIX, &(w << 16).to_be_bytes(), &(h << 16).to_be_bytes()].concat());
    let mdhd = full(b"mdhd", 0, &[&[0u8; 8][..], &timescale.to_be_bytes(), &0u32.to_be_bytes(), &0x55C4u16.to_be_bytes(), &[0; 2]].concat());
    let hdlr = full(b"hdlr", 0, &[&[0u8; 4][..], handler, &[0; 12], name.as_bytes(), b"\0"].concat());
    let media_header = if audio { full(b"smhd", 0, &[0; 4]) } else { full(b"vmhd", 1, &[0; 8]) };
    let dinf = bx(b"dinf", &full(b"dref", 0, &[&1u32.to_be_bytes()[..], &full(b"url ", 1, &[])].concat()));
    let stbl = [full(b"stsd", 0, &[&1u32.to_be_bytes()[..], entry].concat()), full(b"stts", 0, &[0; 4]), full(b"stsc", 0, &[0; 4]), full(b"stsz", 0, &[0; 8]), full(b"stco", 0, &[0; 4])].concat();
    let minf = bx(b"minf", &[media_header, dinf, bx(b"stbl", &stbl)].concat());
    bx(b"trak", &[tkhd, bx(b"mdia", &[mdhd, hdlr, minf].concat()), bx(b"udta", &bx(b"name", name.as_bytes()))].concat())
}

/// Descriptor MPEG-4 del AAC con su AudioSpecificConfig.
fn esds(config: &[u8]) -> Vec<u8> {
    let desc = |tag: u8, body: &[u8]| [&[tag, body.len() as u8][..], body].concat();
    let dec_config = desc(4, &[&[0x40u8, 0x15, 0, 0, 0][..], &[0; 8], &desc(5, config)].concat());
    let es = desc(3, &[&[0u8, 1, 0][..], &dec_config, &desc(6, &[2])].concat());
    full(b"esds", 0, &es)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Recorre las cajas de primer nivel: (tipo, tamaño).
    fn top_boxes(d: &[u8]) -> Vec<(String, usize)> {
        let mut out = Vec::new();
        let mut i = 0;
        while i + 8 <= d.len() {
            let len = u32::from_be_bytes(d[i..i + 4].try_into().unwrap()) as usize;
            out.push((String::from_utf8_lossy(&d[i + 4..i + 8]).into_owned(), len));
            i += len.max(8);
        }
        out
    }

    #[test]
    fn writes_header_then_one_fragment_per_keyframe() {
        let track = AudioTrack { name: "mezcla".into(), config: vec![0x11, 0x90], rate: 48000, channels: 2 };
        let mut m = Mp4Writer::new(Vec::new(), 64, 64, vec![track]);
        let key = [&[0u8, 0, 0, 1, 0x67, 0x64, 0, 0x1f][..], &[0, 0, 0, 1, 0x68, 0xee], &[0, 0, 0, 1, 0x65, 1, 2, 3]].concat();
        let inter = [0u8, 0, 0, 1, 0x41, 9, 9];
        m.audio(0, &[1, 2], 0).unwrap(); // antes del primer clave: se guarda
        for f in 0..120u64 {
            let ts = 1000 + f * 1000 / 60;
            m.video(if f % 60 == 0 { &key } else { &inter }, ts, f % 60 == 0).unwrap();
            m.audio(0, &[7; 10], ts).unwrap();
        }
        let out = m.finish().unwrap();
        let boxes = top_boxes(&out);
        let names: Vec<&str> = boxes.iter().map(|b| b.0.as_str()).collect();
        assert_eq!(names, ["ftyp", "moov", "moof", "mdat", "moof", "mdat"]);
        assert_eq!(boxes.iter().map(|b| b.1).sum::<usize>(), out.len(), "los tamaños de las cajas cuadran");
    }
}
