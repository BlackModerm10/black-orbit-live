//! Aviso de versión nueva (parte de SEG-12): al abrir, si está activado, se pregunta a GitHub cuál es la última
//! versión publicada. No se envía nada del usuario: una petición anónima a la API pública de releases.
//! shortcut: solo avisa y abre la página de descargas; instalar sola una versión firmada necesita firmar el instalador.

use std::{
    io::{Read, Write},
    net::TcpStream,
    sync::Mutex,
    thread,
    time::Duration,
};

/// Página de descargas.
pub const RELEASES_URL: &str = "https://github.com/BlackModerm10/black-orbit-live/releases/latest";
const API_HOST: &str = "api.github.com";
const API_PATH: &str = "/repos/BlackModerm10/black-orbit-live/releases/latest";

/// La última versión publicada si es más nueva que esta (la lee Ajustes › General).
pub static NEWER: Mutex<Option<String>> = Mutex::new(None);

/// Comprueba en otro hilo; un fallo de red solo se apunta en el log.
pub fn spawn_check() {
    thread::spawn(|| match latest_tag() {
        Ok(tag) if is_newer(&tag, env!("CARGO_PKG_VERSION")) => {
            log::warn!("Hay una versión nueva de Black Orbit Live ({tag}): Ajustes › General › Descargar");
            *NEWER.lock().unwrap() = Some(tag);
        }
        Ok(_) => log::info!("Black Orbit Live está al día"),
        Err(e) => log::info!("no se pudo comprobar si hay versión nueva: {e}"),
    });
}

fn latest_tag() -> Result<String, String> {
    let tcp = TcpStream::connect((API_HOST, 443)).map_err(|e| e.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(10))).map_err(|e| e.to_string())?;
    let tls = native_tls::TlsConnector::new().map_err(|e| e.to_string())?;
    let mut s = tls.connect(API_HOST, tcp).map_err(|e| e.to_string())?;
    // GitHub exige un User-Agent: uno genérico, sin datos del equipo
    write!(s, "GET {API_PATH} HTTP/1.1\r\nHost: {API_HOST}\r\nUser-Agent: BlackOrbitLive\r\nAccept: application/vnd.github+json\r\nConnection: close\r\n\r\n").map_err(|e| e.to_string())?;
    let mut body = String::new();
    // como mucho 256 KB: la respuesta normal ocupa unos pocos
    s.take(256 * 1024).read_to_string(&mut body).map_err(|e| e.to_string())?;
    if !body.starts_with("HTTP/1.1 200") {
        return Err(body.lines().next().unwrap_or("respuesta vacía").to_string());
    }
    tag_of(&body).ok_or("respuesta sin versión".into())
}

/// El `tag_name` del JSON de la respuesta.
fn tag_of(body: &str) -> Option<String> {
    let rest = &body[body.find("\"tag_name\"")? + 10..];
    let rest = &rest[rest.find('"')? + 1..];
    Some(rest[..rest.find('"')?].to_string())
}

/// «v0.2.0» frente a «0.1.0», número a número.
fn is_newer(tag: &str, current: &str) -> bool {
    let nums = |v: &str| v.trim_start_matches('v').split(['.', '-']).take(3).map(|n| n.parse::<u32>().unwrap_or(0)).collect::<Vec<_>>();
    nums(tag) > nums(current)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_versions_and_reads_the_tag() {
        assert!(is_newer("v0.2.0", "0.1.0") && is_newer("v0.1.10", "0.1.9") && is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0") && !is_newer("v0.0.9", "0.1.0"));
        let body = "HTTP/1.1 200 OK\r\n\r\n{\"url\":\"x\",\"tag_name\": \"v0.2.0\",\"name\":\"y\"}";
        assert_eq!(tag_of(body).as_deref(), Some("v0.2.0"));
    }
}
