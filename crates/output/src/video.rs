//! Lo que depende del códec de vídeo (SAL-07, SAL-08): cabeceras del decodificador (avcC, hvcC, av1C), el
//! formato de cada fotograma en MKV y FLV, y las etiquetas de Enhanced RTMP (`hvc1`, `av01`) para YouTube.
//! H.264 y HEVC llegan del codificador en Annex B; AV1, como OBUs seguidas.

pub use msa_core::VideoCodec as Codec;

use crate::flv;

fn nal_kind(codec: Codec, nal: &[u8]) -> u8 {
    match codec {
        Codec::Hevc => (nal[0] >> 1) & 0x3f,
        _ => nal[0] & 0x1f,
    }
}

const HEVC_VPS: u8 = 32;
const HEVC_SPS: u8 = 33;
const HEVC_PPS: u8 = 34;
const HEVC_AUD: u8 = 35;
const OBU_SEQUENCE_HEADER: u8 = 1;
const OBU_TEMPORAL_DELIMITER: u8 = 2;
const OBU_PADDING: u8 = 15;

/// Conjuntos de parámetros (los necesita el decodificador antes del primer fotograma).
fn is_param(codec: Codec, nal: &[u8]) -> bool {
    match codec {
        Codec::Hevc => matches!(nal_kind(codec, nal), HEVC_VPS | HEVC_SPS | HEVC_PPS),
        _ => matches!(nal_kind(codec, nal), flv::NAL_SPS | flv::NAL_PPS),
    }
}

/// Una OBU de AV1: tipo, cabecera (1 o 2 bytes, sin el campo de tamaño) y contenido.
struct Obu<'a> {
    kind: u8,
    header: &'a [u8],
    payload: &'a [u8],
}

fn leb128(d: &[u8]) -> Option<(usize, usize)> {
    let mut v = 0usize;
    for (i, b) in d.iter().take(8).enumerate() {
        v |= ((b & 0x7f) as usize) << (7 * i);
        if b & 0x80 == 0 {
            return Some((v, i + 1));
        }
    }
    None
}

fn put_leb128(out: &mut Vec<u8>, mut v: usize) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

/// OBUs seguidas (formato «low overhead»); una sin campo de tamaño llega hasta el final. Para en la primera rota.
fn obus(mut d: &[u8]) -> Vec<Obu<'_>> {
    let mut out = Vec::new();
    while !d.is_empty() {
        let h = d[0];
        let hlen = if h & 0x04 != 0 { 2 } else { 1 };
        if d.len() < hlen {
            break;
        }
        let (size, at) = if h & 0x02 != 0 {
            match leb128(&d[hlen..]) {
                Some((s, n)) => (s, hlen + n),
                None => break,
            }
        } else {
            (d.len() - hlen, hlen)
        };
        if d.len() < at + size {
            break;
        }
        out.push(Obu { kind: (h >> 3) & 0x0f, header: &d[..hlen], payload: &d[at..at + size] });
        d = &d[at + size..];
    }
    out
}

/// La OBU con su campo de tamaño (lo exigen MKV y FLV).
fn put_obu(out: &mut Vec<u8>, o: &Obu) {
    out.push(o.header[0] | 0x02);
    out.extend(&o.header[1..]);
    put_leb128(out, o.payload.len());
    out.extend(o.payload);
}

/// Los conjuntos de parámetros de un fotograma clave, tal cual (Annex B u OBUs): un destino que empieza a mitad
/// los necesita delante de su primer clave. Vacío si el fotograma no los lleva.
pub fn param_sets(codec: Codec, data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    if codec == Codec::Av1 {
        for o in obus(data).iter().filter(|o| o.kind == OBU_SEQUENCE_HEADER) {
            put_obu(&mut out, o);
        }
        return out;
    }
    for nal in flv::nal_units(data).into_iter().filter(|n| is_param(codec, n)) {
        out.extend([0, 0, 0, 1]);
        out.extend(nal);
    }
    out
}

/// La configuración del decodificador (avcC, hvcC o av1C) sacada de un fotograma clave; None si no la lleva.
pub fn config_record(codec: Codec, data: &[u8]) -> Option<Vec<u8>> {
    match codec {
        Codec::H264 => {
            let nals = flv::nal_units(data);
            let sps = nals.iter().find(|n| flv::nal_type(n) == flv::NAL_SPS)?;
            let pps = nals.iter().find(|n| flv::nal_type(n) == flv::NAL_PPS)?;
            (sps.len() >= 4).then(|| flv::avc_sequence_header(sps, pps)[5..].to_vec())
        }
        Codec::Hevc => {
            let nals = flv::nal_units(data);
            let find = |k| nals.iter().find(|n| nal_kind(codec, n) == k).copied();
            hvcc(find(HEVC_VPS)?, find(HEVC_SPS)?, find(HEVC_PPS)?)
        }
        Codec::Av1 => {
            let all = obus(data);
            let seq = all.iter().find(|o| o.kind == OBU_SEQUENCE_HEADER)?;
            let mut out = av1c(seq.payload)?.to_vec();
            put_obu(&mut out, seq);
            Some(out)
        }
    }
}

/// El fotograma como va dentro de MKV y FLV: cada NAL con su longitud delante, sin parámetros ni delimitadores
/// (van en la configuración); en AV1, las OBUs con tamaño y sin delimitadores temporales ni relleno.
pub fn sample(codec: Codec, data: &[u8]) -> Vec<u8> {
    match codec {
        Codec::H264 => flv::avc_frame(&flv::nal_units(data), false)[5..].to_vec(),
        Codec::Hevc => {
            let mut v = Vec::with_capacity(data.len());
            for n in flv::nal_units(data).into_iter().filter(|n| !is_param(codec, n) && nal_kind(codec, n) != HEVC_AUD) {
                v.extend((n.len() as u32).to_be_bytes());
                v.extend(n);
            }
            v
        }
        Codec::Av1 => {
            let mut v = Vec::with_capacity(data.len());
            for o in obus(data).iter().filter(|o| !matches!(o.kind, OBU_TEMPORAL_DELIMITER | OBU_PADDING)) {
                put_obu(&mut v, o);
            }
            v
        }
    }
}

/// CodecID de Matroska.
pub fn mkv_codec_id(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "V_MPEG4/ISO/AVC",
        Codec::Hevc => "V_MPEGH/ISO/HEVC",
        Codec::Av1 => "V_AV1",
    }
}

/// FourCC de Enhanced RTMP (None: H.264 va por el FLV clásico, que entienden todos los servidores).
pub fn fourcc(codec: Codec) -> Option<&'static [u8; 4]> {
    match codec {
        Codec::H264 => None,
        Codec::Hevc => Some(b"hvc1"),
        Codec::Av1 => Some(b"av01"),
    }
}

/// E-RTMP: bit 7 = cabecera extendida; luego el tipo de fotograma (1 clave, 2 normal) y el de paquete.
const EX_HEADER: u8 = 0x80;
const PACKET_SEQUENCE_START: u8 = 0;
const PACKET_CODED_FRAMES: u8 = 1;
/// Sin composition time (0): no usamos B-frames.
const PACKET_CODED_FRAMES_X: u8 = 3;

/// Etiqueta de vídeo FLV con la configuración del decodificador.
pub fn flv_sequence_tag(codec: Codec, record: &[u8]) -> Vec<u8> {
    match fourcc(codec) {
        None => [&[0x17, 0, 0, 0, 0][..], record].concat(),
        Some(cc) => [&[EX_HEADER | 1 << 4 | PACKET_SEQUENCE_START][..], cc, record].concat(),
    }
}

/// Etiqueta de vídeo FLV con un fotograma en el formato de `sample`.
pub fn flv_frame_tag(codec: Codec, sample: &[u8], key: bool) -> Vec<u8> {
    let frame_type = if key { 1 } else { 2 };
    match (fourcc(codec), codec) {
        (None, _) => [&[frame_type << 4 | 7, 1, 0, 0, 0][..], sample].concat(),
        // AV1 no lleva composition time; HEVC, con CodedFramesX se da por 0
        (Some(cc), Codec::Av1) => [&[EX_HEADER | frame_type << 4 | PACKET_CODED_FRAMES][..], cc, sample].concat(),
        (Some(cc), _) => [&[EX_HEADER | frame_type << 4 | PACKET_CODED_FRAMES_X][..], cc, sample].concat(),
    }
}

/// Quita los bytes de prevención (00 00 03 → 00 00) para leer los campos de un SPS.
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &b in nal {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// HEVCDecoderConfigurationRecord (ISO/IEC 14496-15) con un VPS, un SPS y un PPS.
/// shortcut: da por hecho 4:2:0 de 8 bits (lo único que codificamos, NV12 Main); leer el SPS entero si cambia.
fn hvcc(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<Vec<u8>> {
    let r = rbsp(sps);
    // 2 bytes de cabecera NAL, 1 con vps_id/max_sub_layers/nesting y 12 del profile_tier_level general
    let ptl = r.get(3..15)?;
    let sub_layers = ((r[2] >> 1) & 0x07) + 1;
    let nested = r[2] & 1;
    let mut v = vec![1];
    v.extend(ptl);
    v.extend([0xF0, 0x00, 0xFC, 0xFD, 0xF8, 0xF8, 0, 0]);
    v.push(sub_layers << 3 | nested << 2 | 3); // longitudes de 4 bytes
    v.push(3);
    for (kind, nal) in [(HEVC_VPS, vps), (HEVC_SPS, sps), (HEVC_PPS, pps)] {
        v.push(0x80 | kind); // array_completeness = 1
        v.extend(1u16.to_be_bytes());
        v.extend((nal.len() as u16).to_be_bytes());
        v.extend(nal);
    }
    Some(v)
}

struct Bits<'a> {
    d: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    fn f(&mut self, n: usize) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let b = self.d.get(self.at / 8)? >> (7 - self.at % 8) & 1;
            v = v << 1 | b as u32;
            self.at += 1;
        }
        Some(v)
    }

    fn uvlc(&mut self) -> Option<u32> {
        let mut zeros = 0;
        while self.f(1)? == 0 {
            zeros += 1;
            if zeros >= 32 {
                return None;
            }
        }
        Some(self.f(zeros)? + (1u32 << zeros) - 1)
    }
}

/// Los 4 primeros bytes del AV1CodecConfigurationRecord a partir del sequence header (perfil, nivel y tier del
/// primer punto de operación). shortcut: 4:2:0 de 8 bits, como `hvcc`.
fn av1c(seq: &[u8]) -> Option<[u8; 4]> {
    let mut b = Bits { d: seq, at: 0 };
    let profile = b.f(3)?;
    let _still = b.f(1)?;
    let (level, tier) = if b.f(1)? == 1 {
        (b.f(5)?, 0)
    } else {
        if b.f(1)? == 1 {
            // timing_info y, si lo hay, la cabecera del decoder_model_info
            b.f(32)?;
            b.f(32)?;
            if b.f(1)? == 1 {
                b.uvlc()?;
            }
            if b.f(1)? == 1 {
                b.f(5)?;
                b.f(32)?;
                b.f(10)?;
            }
        }
        b.f(1)?; // initial_display_delay_present
        b.f(5)?; // operating_points_cnt_minus_1
        b.f(12)?; // operating_point_idc[0]
        let level = b.f(5)?;
        (level, if level > 7 { b.f(1)? } else { 0 })
    };
    Some([0x81, (profile << 5 | level) as u8, (tier << 7) as u8 | 0b0000_1100, 0])
}

#[cfg(test)]
mod tests {
    use super::*;

    const VPS: [u8; 4] = [0x40, 0x01, 0x0C, 0x01];
    // cabecera 0x42 0x01, vps_id 0 / 1 subcapa / nesting 1, PTL Main (perfil 1) nivel 4.1 (123) con un 00 00 03
    const SPS: [u8; 17] = [0x42, 0x01, 0x01, 0x01, 0x60, 0x00, 0x00, 0x03, 0x00, 0x90, 0x00, 0x00, 0x00, 0x00, 0x00, 0x7B, 0xA0];
    const PPS: [u8; 3] = [0x44, 0x01, 0xC1];

    fn annexb(nals: &[&[u8]]) -> Vec<u8> {
        nals.iter().flat_map(|n| [&[0, 0, 0, 1][..], n].concat()).collect()
    }

    #[test]
    fn builds_hvcc_and_hevc_samples() {
        let idr = [0x26, 0x01, 0xAF];
        let key = annexb(&[&[0x46, 0x01, 0x10], &VPS, &SPS, &PPS, &idr]);
        let rec = config_record(Codec::Hevc, &key).unwrap();
        assert_eq!(rec[0], 1);
        // perfil Main, compatibilidad 0x60000000 (el 03 de prevención fuera), nivel 123
        assert_eq!(&rec[1..6], [0x01, 0x60, 0x00, 0x00, 0x00]);
        assert_eq!(rec[12], 0x7B);
        assert_eq!(rec[21], 1 << 3 | 1 << 2 | 3, "1 subcapa, anidada, longitudes de 4 bytes");
        assert_eq!(rec[22], 3);
        assert_eq!(&rec[23..26], [0x80 | 32, 0, 1]);
        // la muestra lleva solo el IDR, con su longitud (sin AUD ni parámetros)
        assert_eq!(sample(Codec::Hevc, &key), [0, 0, 0, 3, 0x26, 0x01, 0xAF]);
        assert_eq!(param_sets(Codec::Hevc, &key), annexb(&[&VPS, &SPS, &PPS]));
    }

    #[test]
    fn builds_av1c_and_strips_temporal_delimiters() {
        // perfil 0, sin timing info, 1 punto de operación, nivel 8 (4.0), tier 0, y relleno
        let seq = [0, 0, 0, 0b0100_0000, 0xFF];
        let td = [0x12, 0x00];
        let seq_obu = [&[0x0A, seq.len() as u8][..], &seq].concat();
        let frame = [0x32, 0x03, 7, 8, 9]; // OBU_FRAME con tamaño
        let tu = [&td[..], &seq_obu, &frame].concat();
        let rec = config_record(Codec::Av1, &tu).unwrap();
        assert_eq!(&rec[..4], [0x81, 0x08, 0x0C, 0]);
        assert_eq!(&rec[4..], seq_obu);
        assert_eq!(sample(Codec::Av1, &tu), [&seq_obu[..], &frame].concat(), "sin el delimitador temporal");
        assert_eq!(param_sets(Codec::Av1, &tu), seq_obu);
        // una OBU sin campo de tamaño (la última) sale con él
        assert_eq!(sample(Codec::Av1, &[0x30, 1, 2]), [0x32, 2, 1, 2]);
    }

    #[test]
    fn enhanced_rtmp_headers() {
        assert_eq!(&flv_sequence_tag(Codec::Hevc, &[9])[..], [0x90, b'h', b'v', b'c', b'1', 9]);
        assert_eq!(&flv_frame_tag(Codec::Hevc, &[9], true)[..5], [0x93, b'h', b'v', b'c', b'1']);
        assert_eq!(flv_frame_tag(Codec::Hevc, &[9], false)[0], 0xA3);
        assert_eq!(&flv_sequence_tag(Codec::Av1, &[9])[..5], [0x90, b'a', b'v', b'0', b'1']);
        assert_eq!(flv_frame_tag(Codec::Av1, &[9], true)[0], 0x91);
        // H.264, el FLV de siempre
        assert_eq!(flv_sequence_tag(Codec::H264, &[9]), [0x17, 0, 0, 0, 0, 9]);
        assert_eq!(flv_frame_tag(Codec::H264, &[9], false), [0x27, 1, 0, 0, 0, 9]);
    }

    #[test]
    fn leb128_roundtrip() {
        for v in [0, 127, 128, 300, 1 << 20] {
            let mut o = Vec::new();
            put_leb128(&mut o, v);
            assert_eq!(leb128(&o), Some((v, o.len())));
        }
    }
}
