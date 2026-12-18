//! AMF0: el formato de los comandos de RTMP (connect, publish…). Solo los tipos que usan los servidores de streaming.

#[derive(Debug, Clone, PartialEq)]
pub enum Amf {
    Number(f64),
    Bool(bool),
    Str(String),
    Object(Vec<(String, Amf)>),
    EcmaArray(Vec<(String, Amf)>),
    /// Solo se envía (el `fourCcList` de Enhanced RTMP).
    StrictArray(Vec<Amf>),
    Null,
}

impl Amf {
    pub fn str(s: &str) -> Self {
        Amf::Str(s.to_owned())
    }

    pub fn get(&self, key: &str) -> Option<&Amf> {
        match self {
            Amf::Object(p) | Amf::EcmaArray(p) => p.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let Amf::Str(s) = self { Some(s) } else { None }
    }

    pub fn as_num(&self) -> Option<f64> {
        if let Amf::Number(n) = self { Some(*n) } else { None }
    }
}

pub fn encode(values: &[Amf]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in values {
        write(&mut out, v);
    }
    out
}

fn write(o: &mut Vec<u8>, v: &Amf) {
    match v {
        Amf::Number(n) => {
            o.push(0);
            o.extend(n.to_be_bytes());
        }
        Amf::Bool(b) => o.extend([1, *b as u8]),
        Amf::Str(s) => {
            o.push(2);
            key(o, s);
        }
        Amf::Object(p) => {
            o.push(3);
            props(o, p);
        }
        Amf::EcmaArray(p) => {
            o.push(8);
            o.extend((p.len() as u32).to_be_bytes());
            props(o, p);
        }
        Amf::StrictArray(v) => {
            o.push(0x0A);
            o.extend((v.len() as u32).to_be_bytes());
            for x in v {
                write(o, x);
            }
        }
        Amf::Null => o.push(5),
    }
}

fn key(o: &mut Vec<u8>, s: &str) {
    o.extend((s.len() as u16).to_be_bytes());
    o.extend(s.as_bytes());
}

fn props(o: &mut Vec<u8>, p: &[(String, Amf)]) {
    for (k, v) in p {
        key(o, k);
        write(o, v);
    }
    o.extend([0, 0, 9]);
}

/// Decodifica valores seguidos hasta el final o hasta un tipo desconocido.
pub fn decode(mut b: &[u8]) -> Vec<Amf> {
    let mut out = Vec::new();
    while let Some(v) = read(&mut b) {
        out.push(v);
    }
    out
}

fn take<'a>(b: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
    if b.len() < n {
        return None;
    }
    let (h, t) = b.split_at(n);
    *b = t;
    Some(h)
}

fn read_key(b: &mut &[u8]) -> Option<String> {
    let n = u16::from_be_bytes(take(b, 2)?.try_into().ok()?) as usize;
    Some(String::from_utf8_lossy(take(b, n)?).into_owned())
}

fn read_props(b: &mut &[u8]) -> Option<Vec<(String, Amf)>> {
    let mut p = Vec::new();
    loop {
        let k = read_key(b)?;
        if k.is_empty() && b.first() == Some(&9) {
            take(b, 1)?;
            return Some(p);
        }
        let v = read(b)?;
        p.push((k, v));
    }
}

fn read(b: &mut &[u8]) -> Option<Amf> {
    let t = *take(b, 1)?.first()?;
    Some(match t {
        0 => Amf::Number(f64::from_be_bytes(take(b, 8)?.try_into().ok()?)),
        1 => Amf::Bool(take(b, 1)?[0] != 0),
        2 => Amf::Str(read_key(b)?),
        3 => Amf::Object(read_props(b)?),
        5 | 6 => Amf::Null,
        8 => {
            take(b, 4)?;
            Amf::EcmaArray(read_props(b)?)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let v = vec![
            Amf::str("_result"),
            Amf::Number(4.0),
            Amf::Null,
            Amf::Object(vec![("code".into(), Amf::str("NetStream.Publish.Start")), ("ok".into(), Amf::Bool(true))]),
            Amf::EcmaArray(vec![("width".into(), Amf::Number(1920.0))]),
        ];
        assert_eq!(decode(&encode(&v)), v);
        assert_eq!(v[3].get("code").and_then(Amf::as_str), Some("NetStream.Publish.Start"));
    }
}
