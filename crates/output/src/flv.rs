//! H.264 en Annex B (lo que da el codificador) → cuerpos de etiqueta de vídeo FLV (lo que viaja por RTMP).

/// Unidades NAL de un bloque Annex B (separadas por 00 00 01 o 00 00 00 01).
pub fn nal_units(d: &[u8]) -> Vec<&[u8]> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(k, &s)| {
            let mut e = starts.get(k + 1).map_or(d.len(), |&n| n - 3);
            // una NAL nunca termina en 0x00: los ceros finales son del siguiente código de inicio de 4 bytes
            while e > s && d[e - 1] == 0 {
                e -= 1;
            }
            &d[s..e]
        })
        .filter(|n| !n.is_empty())
        .collect()
}

pub fn nal_type(nal: &[u8]) -> u8 {
    nal[0] & 0x1f
}

pub const NAL_SPS: u8 = 7;
pub const NAL_PPS: u8 = 8;
const NAL_AUD: u8 = 9;

/// Etiqueta "AVC sequence header": la configuración del decodificador (SPS + PPS).
pub fn avc_sequence_header(sps: &[u8], pps: &[u8]) -> Vec<u8> {
    let mut v = vec![0x17, 0, 0, 0, 0, 1, sps[1], sps[2], sps[3], 0xFF, 0xE1];
    v.extend((sps.len() as u16).to_be_bytes());
    v.extend(sps);
    v.push(1);
    v.extend((pps.len() as u16).to_be_bytes());
    v.extend(pps);
    v
}

/// Etiqueta con un fotograma: cada NAL con su longitud delante (formato AVCC).
/// SPS/PPS/AUD se omiten: ya van en el sequence header.
/// shortcut: composition time 0, válido mientras el codificador no use B-frames.
pub fn avc_frame(nals: &[&[u8]], keyframe: bool) -> Vec<u8> {
    let mut v = vec![if keyframe { 0x17 } else { 0x27 }, 1, 0, 0, 0];
    for n in nals.iter().filter(|n| !matches!(nal_type(n), NAL_SPS | NAL_PPS | NAL_AUD)) {
        v.extend((n.len() as u32).to_be_bytes());
        v.extend(*n);
    }
    v
}

/// Primer byte de toda etiqueta de audio AAC. FLV obliga a declarar 44 kHz / 16 bits / estéreo con AAC;
/// la frecuencia real va en el AudioSpecificConfig.
const AAC_TAG: u8 = 0xAF;

/// Etiqueta "AAC sequence header" con el AudioSpecificConfig.
pub fn aac_sequence_header(config: &[u8]) -> Vec<u8> {
    [&[AAC_TAG, 0][..], config].concat()
}

/// Etiqueta con un fotograma AAC en bruto.
pub fn aac_frame(raw: &[u8]) -> Vec<u8> {
    [&[AAC_TAG, 1][..], raw].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_aac_tags() {
        assert_eq!(aac_sequence_header(&[0x11, 0x90]), vec![0xAF, 0, 0x11, 0x90]);
        assert_eq!(aac_frame(&[1, 2, 3]), vec![0xAF, 1, 1, 2, 3]);
    }

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let d = [0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 4, 5];
        let n = nal_units(&d);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3], &[0x65, 4, 5]]);
    }

    #[test]
    fn builds_sequence_header_and_frame() {
        let (sps, pps) = ([0x67, 0x64, 0x00, 0x2a, 0xAA], [0x68, 0xBB]);
        assert_eq!(
            avc_sequence_header(&sps, &pps),
            vec![0x17, 0, 0, 0, 0, 1, 0x64, 0x00, 0x2a, 0xFF, 0xE1, 0, 5, 0x67, 0x64, 0x00, 0x2a, 0xAA, 1, 0, 2, 0x68, 0xBB]
        );
        let idr = [0x65, 1, 2];
        assert_eq!(avc_frame(&[&sps, &pps, &idr], true), vec![0x17, 1, 0, 0, 0, 0, 0, 0, 3, 0x65, 1, 2]);
        assert_eq!(avc_frame(&[&[0x41, 9]], false)[0], 0x27);
    }
}
