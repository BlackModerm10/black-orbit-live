//! Control remoto (EXT-03, EXT-04, EXT-06, SEG-05): un servidor WebSocket para Stream Deck, bots o el móvil.
//! Apagado por defecto; con contraseña obligatoria (reto con nonce: la contraseña nunca viaja) y solo en
//! 127.0.0.1 salvo que se permita la red local. En `/` sirve la página del móvil. Protocolo: docs/control-remoto.md.
//! Sin dependencias nuevas: SHA-1 (el handshake), SHA-256 (el reto) y base64 están aquí.

use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::{Value, json};

use crate::ui::Shared;

pub const DEFAULT_PORT: u16 = 4466;
/// Nombre de la contraseña en `secrets/` (cifrada con DPAPI, como las claves de emisión).
const SECRET: &str = "control-remoto";
const MAX_CONNS: usize = 8;
const MAX_MSG: usize = 16 * 1024;
const MAX_HEADER: usize = 8 * 1024;
const MAX_FAILS: u32 = 5;
const BLOCK: Duration = Duration::from_secs(60);
const PAGE: &str = include_str!("remote.html");
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Lo único que se puede mandar desde fuera: cambiar de escena, emitir, grabar, sonido y replay.
/// Una lista de permitidos y no de prohibidos: «auto» o «atajo» podrían colar cualquier otro comando.
const ALLOWED: [&str; 19] = [
    "escena", "iniciar", "parar", "silenciar", "mute", "unmute", "vol", "maestro", "guardar", "pausar", "reanudar", "marcador", "transicion", "transición", "vista-previa", "deshacer", "undo", "rehacer", "redo",
];

// ---------------------------------------------------------------- SHA-1, SHA-256, base64

/// Relleno común de SHA-1 y SHA-256: 0x80, ceros y la longitud en bits hasta un múltiplo de 64 bytes.
fn padded(data: &[u8]) -> Vec<u8> {
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&(data.len() as u64 * 8).to_be_bytes());
    m
}

fn words(block: &[u8], w: &mut [u32]) {
    for (wi, c) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *wi = u32::from_be_bytes(*c);
    }
}

pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    for block in padded(data).as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        words(block, &mut w);
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            (e, d, c, b, a) = (d, c, b.rotate_left(30), a, t);
        }
        for (x, y) in h.iter_mut().zip([a, b, c, d, e]) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0; 20];
    for (o, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = x.to_be_bytes();
    }
    out
}

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h: [u32; 8] = [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19];
    for block in padded(data).as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        words(block, &mut w);
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let mut v = h;
        for (k, wi) in K256.iter().zip(w) {
            let [a, b, c, d, e, f, g, hh] = v;
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let t1 = hh.wrapping_add(s1).wrapping_add((e & f) ^ (!e & g)).wrapping_add(*k).wrapping_add(wi);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let t2 = s0.wrapping_add((a & b) ^ (a & c) ^ (b & c));
            v = [t1.wrapping_add(t2), a, b, c, d.wrapping_add(t1), e, f, g];
        }
        for (x, y) in h.iter_mut().zip(v) {
            *x = x.wrapping_add(y);
        }
    }
    let mut out = [0; 32];
    for (o, x) in out.as_chunks_mut::<4>().0.iter_mut().zip(h) {
        *o = x.to_be_bytes();
    }
    out
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            s.push(if i <= c.len() { T[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    s
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Comparación sin salir antes en el primer byte distinto (no deja medir cuánto acierta un intento).
fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// Respuesta al reto: SHA-256 de contraseña + nonce, en hexadecimal (lo mismo que calcula la página del móvil).
pub fn answer(password: &str, nonce: &str) -> String {
    hex(&sha256(format!("{password}{nonce}").as_bytes()))
}

/// `Sec-WebSocket-Accept` del RFC 6455.
fn accept_key(key: &str) -> String {
    base64(&sha1(format!("{key}{WS_GUID}").as_bytes()))
}

fn random(buf: &mut [u8]) -> Result<(), String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
    unsafe { BCryptGenRandom(None, buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok().map_err(|e| format!("Windows no dio números aleatorios: {e}"))
}

/// Sin 0/o ni 1/l/i: se teclea en el móvil sin dudas. 12 letras de 31 ≈ 59 bits.
const ALPHABET: &[u8] = b"abcdefghjkmnpqrstuvwxyz23456789";

fn new_password() -> Result<String, String> {
    let mut out = String::new();
    while out.len() < 12 {
        let mut b = [0u8; 16];
        random(&mut b)?;
        // solo los bytes por debajo de 31·8: así cada letra sale con la misma probabilidad
        out.extend(b.iter().filter(|&&x| (x as usize) < ALPHABET.len() * 8).map(|&x| ALPHABET[x as usize % ALPHABET.len()] as char));
    }
    out.truncate(12);
    Ok(out)
}

/// La contraseña guardada (cifrada con DPAPI) o una nueva; con `regenerate`, siempre una nueva.
pub fn password(regenerate: bool) -> Result<String, String> {
    if !regenerate && let Ok(p) = crate::secret::load(SECRET) {
        return Ok(p);
    }
    let p = new_password()?;
    crate::secret::save(SECRET, &p)?;
    Ok(p)
}

/// IP de este PC en la red local (la de la ruta por defecto). Conectar un UDP no envía nada.
pub fn lan_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|u| {
            u.connect("192.0.2.1:9")?;
            u.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "la IP de este PC".into())
}

// ---------------------------------------------------------------- comandos y estado

/// Si un comando se puede mandar desde fuera: de la lista de permitidos, con la escena existente y bien escrito.
pub fn check_command(line: &str, scenes: &[String]) -> Result<(), String> {
    if line.chars().any(char::is_control) {
        return Err("el comando no puede llevar saltos de línea".into());
    }
    let word = line.split_whitespace().next().unwrap_or("");
    if word.starts_with("destino") || word == "salir" {
        return Err(format!("«{word}» no se permite por control remoto: toca claves o direcciones de emisión, o cierra la app"));
    }
    if !ALLOWED.contains(&word) {
        return Err(format!("«{word}» no está disponible por control remoto"));
    }
    if word == "escena"
        && let Some(name) = line.split_whitespace().nth(1)
        && !scenes.iter().any(|s| s == name)
    {
        return Err(format!("no hay ninguna escena «{name}»"));
    }
    crate::parse_command(line).map(|_| ())
}

fn live(s: &Shared) -> bool {
    s.dests.iter().any(|d| d.3 && d.2)
}

fn recording(s: &Shared) -> bool {
    s.dests.iter().any(|d| !d.3 && d.2)
}

/// Estado para fuera: sin URLs, claves ni la línea de estado de cada destino (lleva el servidor de emisión).
pub fn state(s: &Shared) -> Value {
    let dests: Vec<Value> = s
        .dests
        .iter()
        .map(|d| {
            let keyless = s.keyless.contains(&d.0);
            let estado = match (keyless, d.2, d.3) {
                (true, _, _) => "sin clave",
                (_, true, true) => "emitiendo",
                (_, true, false) => "grabando",
                _ => "parado",
            };
            json!({ "id": d.0, "emision": d.3, "en_directo": d.2, "estado": estado, "incluido": !keyless && !s.off_dests.contains(&d.0) })
        })
        .collect();
    let audio: Vec<Value> = s.audio.iter().map(|a| json!({ "id": a.id, "volumen": (a.volume * 100.0).round(), "silenciado": a.muted })).collect();
    json!({
        "escenas": s.scenes,
        "escena": s.scene,
        "destinos": dests,
        "audio": audio,
        "en_directo": live(s),
        "grabando": recording(s),
        "replay": s.replay,
        "fps": s.bar.fps,
        "cpu": s.bar.sys_cpu.round(),
        "cpu_app": (s.bar.cpu * 10.0).round() / 10.0,
        "gpu": s.bar.gpu.map(|g| g.0.round()),
        "gpu_codificador": s.bar.gpu.map(|g| g.1.round()),
    })
}

// ---------------------------------------------------------------- servidor

/// Intentos fallidos por IP: a los 5, 60 s sin poder intentarlo.
#[derive(Default)]
struct Guard(Mutex<HashMap<IpAddr, (u32, Instant)>>);

impl Guard {
    fn blocked(&self, ip: IpAddr) -> bool {
        let mut m = self.0.lock().unwrap();
        match m.get(&ip) {
            Some(&(n, at)) if n >= MAX_FAILS && at.elapsed() < BLOCK => true,
            Some(&(n, _)) if n >= MAX_FAILS => {
                m.remove(&ip);
                false
            }
            _ => false,
        }
    }

    fn failed(&self, ip: IpAddr) {
        let mut m = self.0.lock().unwrap();
        let e = m.entry(ip).or_insert((0, Instant::now()));
        // fallos sueltos de hace más de un minuto no cuentan
        let n = if e.1.elapsed() >= BLOCK { 1 } else { e.0 + 1 };
        *e = (n, Instant::now());
    }

    fn passed(&self, ip: IpAddr) {
        self.0.lock().unwrap().remove(&ip);
    }
}

struct Ctx {
    password: String,
    shared: Arc<Mutex<Shared>>,
    tx: Sender<String>,
    guard: Guard,
    conns: AtomicUsize,
    stop: AtomicBool,
}

/// Servidor en marcha; al soltarlo deja de escuchar y cierra las conexiones (en menos de medio segundo).
pub struct Server {
    ctx: Arc<Ctx>,
    thread: Option<thread::JoinHandle<()>>,
    #[cfg(test)]
    addr: SocketAddr,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.ctx.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn start(port: u16, lan: bool, password: String, shared: Arc<Mutex<Shared>>, tx: Sender<String>) -> Result<Server, String> {
    if password.is_empty() {
        return Err("el control remoto necesita una contraseña".into());
    }
    let ip = std::net::Ipv4Addr::from(if lan { [0, 0, 0, 0] } else { [127, 0, 0, 1] });
    let listener = TcpListener::bind((ip, port)).map_err(|e| format!("no se pudo abrir el puerto {port} del control remoto: {e}"))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let addr: SocketAddr = listener.local_addr().map_err(|e| e.to_string())?;
    let ctx = Arc::new(Ctx { password, shared, tx, guard: Guard::default(), conns: AtomicUsize::new(0), stop: AtomicBool::new(false) });
    let c = ctx.clone();
    let thread = thread::Builder::new()
        .name("control-remoto".into())
        .spawn(move || {
            while !c.stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((s, peer)) if c.conns.load(Ordering::Relaxed) < MAX_CONNS => {
                        c.conns.fetch_add(1, Ordering::Relaxed);
                        let c = c.clone();
                        thread::spawn(move || {
                            let _ = client(s, peer.ip(), &c);
                            c.conns.fetch_sub(1, Ordering::Relaxed);
                        });
                    }
                    Ok(_) => {} // demasiadas conexiones: se cierra sin más
                    Err(_) => thread::sleep(Duration::from_millis(100)),
                }
            }
        })
        .map_err(|e| e.to_string())?;
    info!("Control remoto escuchando en {addr}");
    Ok(Server {
        ctx,
        thread: Some(thread),
        #[cfg(test)]
        addr,
    })
}

/// Cabeceras de la petición HTTP, byte a byte para no comerse nada de después.
fn read_request(s: &mut TcpStream) -> io::Result<String> {
    let mut req = Vec::new();
    let mut b = [0u8; 1];
    while !req.ends_with(b"\r\n\r\n") {
        if req.len() > MAX_HEADER || s.read(&mut b)? == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "petición no válida"));
        }
        req.push(b[0]);
    }
    Ok(String::from_utf8_lossy(&req).into_owned())
}

/// La `Sec-WebSocket-Key` si es un GET que pide pasar a WebSocket.
fn ws_key(req: &str) -> Option<String> {
    let mut lines = req.lines();
    if !lines.next()?.starts_with("GET ") {
        return None;
    }
    let headers: HashMap<String, &str> = lines.filter_map(|l| l.split_once(':')).map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim())).collect();
    headers.get("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket")).then(|| headers.get("sec-websocket-key").map(|k| k.to_string()))?
}

fn frame(out: &Mutex<TcpStream>, op: u8, data: &[u8]) -> io::Result<()> {
    let mut f = vec![0x80 | op];
    match data.len() {
        n if n < 126 => f.push(n as u8),
        n if n <= 0xffff => {
            f.push(126);
            f.extend_from_slice(&(n as u16).to_be_bytes());
        }
        n => {
            f.push(127);
            f.extend_from_slice(&(n as u64).to_be_bytes());
        }
    }
    f.extend_from_slice(data);
    out.lock().unwrap().write_all(&f)
}

fn send(out: &Mutex<TcpStream>, v: &Value) -> io::Result<()> {
    frame(out, 1, v.to_string().as_bytes())
}

fn close(out: &Mutex<TcpStream>, code: u16) -> io::Result<()> {
    frame(out, 8, &code.to_be_bytes())
}

/// El siguiente mensaje de texto; None si el cliente cerró o se cortó. Responde a los ping y rechaza (cerrando)
/// los mensajes sin máscara, fragmentados, binarios o de más de `MAX_MSG`.
fn read_text(s: &mut TcpStream, out: &Mutex<TcpStream>) -> io::Result<Option<String>> {
    loop {
        let mut h = [0u8; 2];
        if s.read_exact(&mut h).is_err() {
            return Ok(None);
        }
        let (fin, op, masked) = (h[0] & 0x80 != 0, h[0] & 0x0f, h[1] & 0x80 != 0);
        let mut len = u64::from(h[1] & 0x7f);
        if len == 126 {
            let mut b = [0u8; 2];
            s.read_exact(&mut b)?;
            len = u64::from(u16::from_be_bytes(b));
        } else if len == 127 {
            let mut b = [0u8; 8];
            s.read_exact(&mut b)?;
            len = u64::from_be_bytes(b);
        }
        if len > MAX_MSG as u64 {
            close(out, 1009)?;
            return Err(io::Error::new(io::ErrorKind::InvalidData, "mensaje demasiado grande"));
        }
        if !masked || !fin || !matches!(op, 1 | 8 | 9 | 10) {
            close(out, 1002)?;
            return Err(io::Error::new(io::ErrorKind::InvalidData, "trama no admitida"));
        }
        let mut mask = [0u8; 4];
        s.read_exact(&mut mask)?;
        let mut data = vec![0u8; len as usize];
        s.read_exact(&mut data)?;
        for (i, b) in data.iter_mut().enumerate() {
            *b ^= mask[i % 4];
        }
        match op {
            1 => return String::from_utf8(data).map(Some).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "texto no válido")),
            8 => {
                let _ = close(out, 1000);
                return Ok(None);
            }
            9 => frame(out, 10, &data)?,
            _ => {} // pong
        }
    }
}

fn client(mut s: TcpStream, ip: IpAddr, ctx: &Arc<Ctx>) -> io::Result<()> {
    s.set_nonblocking(false)?;
    s.set_nodelay(true)?;
    // sin autenticarse en 10 s, fuera; un cliente que no lee no bloquea para siempre los eventos
    s.set_read_timeout(Some(Duration::from_secs(10)))?;
    s.set_write_timeout(Some(Duration::from_secs(5)))?;
    let req = read_request(&mut s)?;
    let Some(key) = ws_key(&req) else {
        let page = req.starts_with("GET / ") || req.starts_with("GET /?");
        let (status, ctype, body) = if page { ("200 OK", "text/html; charset=utf-8", PAGE) } else { ("404 Not Found", "text/plain; charset=utf-8", "no existe") };
        return write!(s, "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nConnection: close\r\n\r\n{body}", body.len());
    };
    write!(s, "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept_key(&key))?;
    let out = Arc::new(Mutex::new(s.try_clone()?));
    if ctx.guard.blocked(ip) {
        send(&out, &json!({ "error": format!("demasiados intentos fallidos: espera {} s", BLOCK.as_secs()) }))?;
        return close(&out, 1008);
    }
    let mut nonce = [0u8; 16];
    random(&mut nonce).map_err(io::Error::other)?;
    let nonce = hex(&nonce);
    send(&out, &json!({ "reto": nonce }))?;
    let Some(msg) = read_text(&mut s, &out)? else { return Ok(()) };
    let got = serde_json::from_str::<Value>(&msg).ok().and_then(|v| v.get("auth")?.as_str().map(str::to_string)).unwrap_or_default();
    if !same(got.as_bytes(), answer(&ctx.password, &nonce).as_bytes()) {
        ctx.guard.failed(ip);
        warn!("Control remoto: contraseña incorrecta desde {ip}");
        send(&out, &json!({ "error": "contraseña incorrecta" }))?;
        return close(&out, 1008);
    }
    ctx.guard.passed(ip);
    info!("Control remoto: conectado desde {ip}");
    send(&out, &json!({ "ok": true }))?;
    s.set_read_timeout(None)?;
    let done = Arc::new(AtomicBool::new(false));
    {
        let (out, done, ctx) = (out.clone(), done.clone(), ctx.clone());
        thread::spawn(move || events(&out, &done, &ctx));
    }
    while let Ok(Some(msg)) = read_text(&mut s, &out) {
        if send(&out, &handle(&msg, ctx)).is_err() {
            break;
        }
    }
    done.store(true, Ordering::Relaxed);
    Ok(())
}

fn handle(msg: &str, ctx: &Ctx) -> Value {
    let Ok(v) = serde_json::from_str::<Value>(msg) else { return json!({ "error": "JSON no válido" }) };
    if let Some(cmd) = v.get("cmd").and_then(Value::as_str) {
        let scenes = ctx.shared.lock().unwrap().scenes.clone();
        // «ok» = el motor lo recibió bien escrito; lo que pase al aplicarlo sale en el log de la app
        return match check_command(cmd, &scenes).and_then(|()| ctx.tx.send(cmd.trim().to_string()).map_err(|_| "la app se está cerrando".to_string())) {
            Ok(()) => json!({ "ok": true }),
            Err(e) => json!({ "error": e }),
        };
    }
    match v.get("get").and_then(Value::as_str) {
        Some("estado") => json!({ "estado": state(&ctx.shared.lock().unwrap()) }),
        _ => json!({ "error": "usa {\"cmd\": \"…\"} o {\"get\": \"estado\"}" }),
    }
}

/// Empuja `escena`, `emision` y `grabacion` cuando cambian; al parar el servidor cierra la conexión.
fn events(out: &Mutex<TcpStream>, done: &AtomicBool, ctx: &Ctx) {
    let mut last: Option<(String, bool, bool)> = None;
    while !done.load(Ordering::Relaxed) {
        if ctx.stop.load(Ordering::Relaxed) {
            let _ = close(out, 1001);
            let _ = out.lock().unwrap().shutdown(Shutdown::Both);
            return;
        }
        let now = {
            let s = ctx.shared.lock().unwrap();
            (s.scene.clone(), live(&s), recording(&s))
        };
        if let Some(prev) = &last {
            let mut evs = Vec::new();
            if prev.0 != now.0 {
                evs.push(json!({ "evento": "escena", "escena": now.0 }));
            }
            if prev.1 != now.1 {
                evs.push(json!({ "evento": "emision", "en_directo": now.1 }));
            }
            if prev.2 != now.2 {
                evs.push(json!({ "evento": "grabacion", "grabando": now.2 }));
            }
            if evs.iter().any(|e| send(out, e).is_err()) {
                return;
            }
        }
        last = Some(now);
        thread::sleep(Duration::from_millis(250));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    fn h1(s: &str) -> String {
        hex(&sha1(s.as_bytes()))
    }
    fn h256(s: &str) -> String {
        hex(&sha256(s.as_bytes()))
    }

    #[test]
    fn sha1_vectores_fips() {
        assert_eq!(h1("abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(h1(""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(h1("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "84983e441c3bd26ebaae4aa1f95129e5e54670f1");
        assert_eq!(hex(&sha1(&vec![b'a'; 1_000_000])), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }

    #[test]
    fn sha256_vectores_fips() {
        assert_eq!(h256("abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        assert_eq!(h256(""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(h256("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }

    #[test]
    fn base64_vectores_rfc4648() {
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foob", "Zm9vYg=="), ("fooba", "Zm9vYmE="), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o);
        }
    }

    #[test]
    fn handshake_del_rfc6455() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        let req = "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n";
        assert_eq!(ws_key(req).as_deref(), Some("dGhlIHNhbXBsZSBub25jZQ=="));
        assert_eq!(ws_key("GET / HTTP/1.1\r\nHost: x\r\n\r\n"), None);
        assert_eq!(ws_key("POST / HTTP/1.1\r\nUpgrade: websocket\r\nSec-WebSocket-Key: a\r\n\r\n"), None);
    }

    #[test]
    fn comandos_peligrosos_rechazados() {
        let scenes = vec!["principal".to_string()];
        assert!(check_command("escena principal", &scenes).is_ok());
        assert!(check_command("escena otra", &scenes).is_err());
        assert!(check_command("silenciar mic", &scenes).is_ok());
        assert!(check_command("iniciar todo", &scenes).is_ok());
        for bad in ["destino-quitar twitch", "destino-clave twitch", "destino-nuevo x horizontal", "salir", "auto x cuando abre a haz salir", "atajo Ctrl+F1 salir", "remux C:/x.mkv", "comando-inventado", "escena principal\nsalir"] {
            assert!(check_command(bad, &scenes).is_err(), "{bad} debería rechazarse");
        }
        assert!(check_command("vol mic", &scenes).is_err(), "mal escrito");
    }

    #[test]
    fn estado_sin_secretos() {
        let s = Shared {
            scenes: vec!["principal".into()],
            scene: "principal".into(),
            dests: vec![("twitch".into(), "twitch (horizontal 1280x720 60 FPS) → rtmp://live.twitch.tv/app/live_SECRETO: emitiendo".into(), true, true, "twitch".into(), 0)],
            ..Default::default()
        };
        let text = state(&s).to_string();
        assert!(!text.contains("SECRETO") && !text.contains("rtmp"), "{text}");
        assert!(text.contains("\"en_directo\":true") && text.contains("\"emitiendo\""), "{text}");
    }

    #[test]
    fn el_bloqueo_caduca() {
        let g = Guard::default();
        let ip: IpAddr = [10, 0, 0, 1].into();
        for _ in 0..MAX_FAILS {
            assert!(!g.blocked(ip));
            g.failed(ip);
        }
        assert!(g.blocked(ip));
        g.0.lock().unwrap().get_mut(&ip).unwrap().1 = Instant::now() - BLOCK;
        assert!(!g.blocked(ip));
    }

    // ------------------------------------------------ cliente de prueba (solo 127.0.0.1, puerto 0)

    struct Client {
        s: TcpStream,
    }

    impl Client {
        fn connect(addr: SocketAddr) -> (Self, String) {
            let mut s = TcpStream::connect(addr).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            write!(s, "GET / HTTP/1.1\r\nHost: x\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n").unwrap();
            let head = read_request(&mut s).unwrap();
            assert!(head.starts_with("HTTP/1.1 101") && head.contains("s3pPLMBiTxaQ9kYGzzhZRbK+xOo="), "{head}");
            (Self { s }, head)
        }
        fn send(&mut self, text: &str) {
            let mask = [1u8, 2, 3, 4];
            let mut f = vec![0x81, 0x80 | text.len() as u8];
            f.extend_from_slice(&mask);
            f.extend(text.bytes().enumerate().map(|(i, b)| b ^ mask[i % 4]));
            self.s.write_all(&f).unwrap();
        }
        /// Siguiente trama de texto del servidor (None si cierra).
        fn recv(&mut self) -> Option<Value> {
            let mut h = [0u8; 2];
            self.s.read_exact(&mut h).ok()?;
            let mut len = (h[1] & 0x7f) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.s.read_exact(&mut b).ok()?;
                len = u16::from_be_bytes(b) as usize;
            }
            let mut data = vec![0u8; len];
            self.s.read_exact(&mut data).ok()?;
            (h[0] & 0x0f == 1).then(|| serde_json::from_slice(&data).unwrap())
        }
        fn login(addr: SocketAddr, password: &str) -> (Self, Value) {
            let (mut c, _) = Self::connect(addr);
            let reto = c.recv().unwrap();
            let Some(nonce) = reto["reto"].as_str() else { return (c, reto) };
            c.send(&json!({ "auth": answer(password, nonce) }).to_string());
            let r = c.recv().unwrap();
            (c, r)
        }
    }

    fn server() -> (Server, mpsc::Receiver<String>) {
        let sh = Shared { scenes: vec!["principal".into(), "pausa".into()], scene: "principal".into(), ..Default::default() };
        let (tx, rx) = mpsc::channel();
        (start(0, false, "clave-de-prueba".into(), Arc::new(Mutex::new(sh)), tx).unwrap(), rx)
    }

    #[test]
    fn autenticacion_y_comandos() {
        let (srv, rx) = server();
        let (mut c, r) = Client::login(srv.addr, "clave-de-prueba");
        assert_eq!(r, json!({ "ok": true }));
        c.send(r#"{"cmd":"escena pausa"}"#);
        assert_eq!(c.recv().unwrap(), json!({ "ok": true }));
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).unwrap(), "escena pausa");
        c.send(r#"{"cmd":"destino-quitar twitch"}"#);
        assert!(c.recv().unwrap()["error"].is_string());
        c.send(r#"{"get":"estado"}"#);
        assert_eq!(c.recv().unwrap()["estado"]["escenas"], json!(["principal", "pausa"]));
        assert!(rx.try_recv().is_err(), "lo rechazado no llega al motor");
        // la página del móvil, por HTTP normal
        let mut s = TcpStream::connect(srv.addr).unwrap();
        write!(s, "GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut page = String::new();
        s.read_to_string(&mut page).unwrap();
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("<html"));
    }

    #[test]
    fn contrasena_incorrecta_y_bloqueo() {
        let (srv, _rx) = server();
        for _ in 0..MAX_FAILS {
            let (mut c, r) = Client::login(srv.addr, "mala");
            assert_eq!(r, json!({ "error": "contraseña incorrecta" }));
            assert!(c.recv().is_none(), "se cierra tras fallar");
        }
        // bloqueada: ni con la buena se le da reto
        let (_, r) = Client::login(srv.addr, "clave-de-prueba");
        assert!(r["error"].as_str().unwrap().contains("demasiados intentos"), "{r}");
    }

    #[test]
    fn mensaje_demasiado_grande_cierra() {
        let (srv, _rx) = server();
        let (mut c, _) = Client::login(srv.addr, "clave-de-prueba");
        let mut f = vec![0x81, 0x80 | 127];
        f.extend_from_slice(&(MAX_MSG as u64 + 1).to_be_bytes());
        c.s.write_all(&f).unwrap();
        assert!(c.recv().is_none());
    }
}
