//! Chat unificado (CHA-01, CHA-02, CHA-06, CHA-07, CHA-15): lectores de chat que dejan los mensajes en el estado
//! compartido de la ventana, emotes (de Twitch, BTTV, FFZ y 7TV) y el servidor local del chat en pantalla.
//! Twitch se lee por IRC sin iniciar sesión (usuario anónimo «justinfan»): no hace falta ninguna clave.
//! Kick: ver `kick`. YouTube y escribir o moderar necesitan OAuth con una app registrada: aún no.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use log::{info, warn};
use serde_json::Value;

use crate::ui::{ChatLine, Shared};

/// Mensajes que se guardan como mucho (los más viejos se descartan).
const KEEP: usize = 150;

/// Insignias de Twitch que se enseñan, en este orden.
const BADGES: [&str; 4] = ["broadcaster", "moderator", "vip", "subscriber"];

/// Lo que se ve en el estado de un chat de Kick mientras Kick no deje leerlo sin navegador.
pub const KICK_BLOCKED: &str = "Kick bloquea la lectura sin navegador";

/// Un chat abierto; al soltarlo su hilo se cierra solo (en medio segundo como mucho).
pub struct Reader {
    stop: Arc<AtomicBool>,
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Clave del chat en `Shared::chat_status`: «twitch/canal».
pub fn key(platform: &str, channel: &str) -> String {
    format!("{platform}/{channel}")
}

/// Emotes de terceros del canal: nombre → enlace de la imagen. None = aún no se pidieron.
type Emotes = Arc<Mutex<Option<HashMap<String, String>>>>;

/// Lee el chat de un canal de Twitch hasta soltar el `Reader`; si se corta, reconecta esperando cada vez más (hasta 30 s).
pub fn twitch(channel: String, shared: Arc<Mutex<Shared>>) -> Reader {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let k = key("twitch", &channel);
    let status = move |sh: &Arc<Mutex<Shared>>, s: &str| {
        sh.lock().unwrap().chat_status.insert(k.clone(), s.to_string());
    };
    let _ = thread::Builder::new().name(format!("chat twitch {channel}")).spawn(move || {
        let mut wait = 1u64;
        let emotes: Emotes = Arc::default();
        while !flag.load(Ordering::Relaxed) {
            status(&shared, "conectando…");
            let r = session(&channel, &flag, &shared, &emotes, &mut || {
                wait = 1;
                status(&shared, "conectado");
            });
            if flag.load(Ordering::Relaxed) {
                break;
            }
            match r {
                Ok(()) => status(&shared, "reconectando…"),
                Err(e) => status(&shared, &format!("sin conexión ({e}); reintento en {wait} s")),
            }
            for _ in 0..wait * 10 {
                if flag.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(100));
            }
            wait = (wait * 2).min(30);
        }
        shared.lock().unwrap().chat_status.remove(&key("twitch", &channel));
    });
    Reader { stop }
}

/// Una conexión: termina con Ok si Twitch pide reconectar o se suelta el lector, y con error si se corta.
fn session(channel: &str, stop: &AtomicBool, shared: &Arc<Mutex<Shared>>, emotes: &Emotes, joined: &mut dyn FnMut()) -> io::Result<()> {
    const HOST: &str = "irc.chat.twitch.tv";
    let addr = (HOST, 6697).to_socket_addrs()?.next().ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no se encuentra el servidor"))?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
    // lecturas cortas para mirar a menudo si hay que cerrar
    tcp.set_read_timeout(Some(Duration::from_millis(500)))?;
    tcp.set_write_timeout(Some(Duration::from_secs(10)))?;
    let tls = native_tls::TlsConnector::new().map_err(io::Error::other)?.connect(HOST, tcp).map_err(io::Error::other)?;
    let mut r = BufReader::new(tls);
    let nick = format!("justinfan{}", 10_000 + std::process::id() % 80_000);
    write!(r.get_mut(), "CAP REQ :twitch.tv/tags twitch.tv/commands\r\nPASS SCHMOOPIIE\r\nNICK {nick}\r\nJOIN #{channel}\r\n")?;
    r.get_mut().flush()?;
    let (mut buf, mut silent) = (Vec::new(), 0u32);
    while !stop.load(Ordering::Relaxed) {
        match r.read_until(b'\n', &mut buf) {
            Ok(0) => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Twitch cerró la conexión")),
            Ok(_) => {}
            // sin datos todavía: lo leído a medias se queda en `buf`
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                silent += 1;
                // Twitch manda PING cada ~5 min: 7 min sin nada es una conexión muerta
                if silent > 2 * 60 * 7 {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "sin respuesta"));
                }
                continue;
            }
            Err(e) => return Err(e),
        }
        silent = 0;
        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
        buf.clear();
        if let Some(rest) = line.strip_prefix("PING") {
            write!(r.get_mut(), "PONG{rest}\r\n")?;
            r.get_mut().flush()?;
        } else if line.contains(" 366 ") {
            // fin de la lista de nombres: ya se está dentro del canal
            info!("Chat de Twitch: conectado a #{channel}");
            joined();
        } else if line.contains(" RECONNECT") && !line.contains(" PRIVMSG ") {
            return Ok(());
        } else if line.contains(" ROOMSTATE ") {
            // el id del canal llega aquí: con él se piden sus emotes de BTTV, FFZ y 7TV (una vez por lector)
            let tags = line.strip_prefix('@').and_then(|l| l.split_once(' ')).map_or("", |t| t.0);
            let mut set = emotes.lock().unwrap();
            if let Some(id) = tag(tags, "room-id").filter(|id| id.bytes().all(|b| b.is_ascii_digit()))
                && set.is_none()
            {
                *set = Some(HashMap::new());
                let (id, login, emotes) = (id.to_string(), channel.to_string(), emotes.clone());
                thread::spawn(move || *emotes.lock().unwrap() = Some(third_party(&id, &login)));
            }
        } else if let Some(mut msg) = parse_privmsg(&line, channel) {
            if let Some(set) = &*emotes.lock().unwrap() {
                add_emotes(&mut msg, set);
            }
            let mut sh = shared.lock().unwrap();
            if sh.chat.len() >= KEEP {
                sh.chat.pop_front();
            }
            sh.chat_seq += 1;
            msg.id = sh.chat_seq;
            sh.chat.push_back(msg);
        }
    }
    Ok(())
}

/// El valor de una etiqueta IRCv3 (`a=1;b=2`), si no está vacía.
fn tag<'a>(tags: &'a str, name: &str) -> Option<&'a str> {
    tags.split(';').find_map(|t| t.strip_prefix(name)?.strip_prefix('=')).filter(|v| !v.is_empty())
}

/// `@tags :usuario!usuario@usuario.tmi.twitch.tv PRIVMSG #canal :texto` → mensaje; el resto de líneas, None.
pub fn parse_privmsg(line: &str, channel: &str) -> Option<ChatLine> {
    let (tags, rest) = match line.strip_prefix('@') {
        Some(l) => l.split_once(' ')?,
        None => ("", line),
    };
    let rest = rest.strip_prefix(':')?;
    let (prefix, rest) = rest.split_once(' ')?;
    let rest = rest.strip_prefix("PRIVMSG ")?;
    let (_, text) = rest.split_once(" :")?;
    let login = prefix.split('!').next().unwrap_or(prefix);
    let color = tag(tags, "color").and_then(|c| {
        let v = u32::from_str_radix(c.strip_prefix('#')?, 16).ok()?;
        Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
    });
    // «/me texto» llega como ACTION entre caracteres \x01; las posiciones de los emotes cuentan sin él
    let (text, action) = match text.strip_prefix("\u{1}ACTION ") {
        Some(t) => (t.trim_end_matches('\u{1}'), true),
        None => (text, false),
    };
    let badges = tag(tags, "badges").unwrap_or("");
    Some(ChatLine {
        platform: "twitch",
        channel: channel.to_string(),
        user: tag(tags, "display-name").unwrap_or(login).to_string(),
        color,
        text: text.to_string(),
        action,
        badges: BADGES.into_iter().filter(|b| badges.split(',').any(|x| x.split('/').next() == Some(b))).collect(),
        emotes: tag(tags, "emotes").map_or_else(Vec::new, |e| twitch_emotes(e, text)),
        highlighted: tag(tags, "msg-id") == Some("highlighted-message"),
        id: 0,
    })
}

/// `25:0-4,12-16/1902:6-10` (posiciones en caracteres, inclusivas) → (bytes [inicio, fin), enlace), en orden.
fn twitch_emotes(spec: &str, text: &str) -> Vec<(usize, usize, String)> {
    let at: Vec<usize> = text.char_indices().map(|(i, _)| i).chain([text.len()]).collect();
    let mut v = Vec::new();
    for e in spec.split('/') {
        let Some((id, ranges)) = e.split_once(':') else { continue };
        if !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            continue;
        }
        for r in ranges.split(',') {
            if let Some((a, b)) = r.split_once('-')
                && let (Ok(a), Ok(b)) = (a.parse::<usize>(), b.parse::<usize>())
                && a <= b
                && b + 1 < at.len()
                && !v.iter().any(|e: &(usize, usize, String)| e.0 < at[b + 1] && at[a] < e.1)
            {
                v.push((at[a], at[b + 1], format!("https://static-cdn.jtvnw.net/emoticons/v2/{id}/default/dark/1.0")));
            }
        }
    }
    v.sort_by_key(|e| e.0);
    v
}

/// Sustituye por su imagen las palabras que sean un emote de terceros (sin pisar los de Twitch).
pub fn add_emotes(m: &mut ChatLine, set: &HashMap<String, String>) {
    let mut at = 0;
    for w in m.text.split(' ') {
        let (a, b) = (at, at + w.len());
        at = b + 1;
        if let Some(url) = set.get(w)
            && !m.emotes.iter().any(|e| e.0 < b && a < e.1)
        {
            m.emotes.push((a, b, url.clone()));
        }
    }
    m.emotes.sort_by_key(|e| e.0);
}

/// El texto en trozos: (texto, enlace del emote si lo es).
pub fn segments(m: &ChatLine) -> Vec<(&str, Option<&str>)> {
    let mut v = Vec::new();
    let mut at = 0;
    for (a, b, url) in &m.emotes {
        if let (Some(before), Some(name)) = (m.text.get(at..*a), m.text.get(*a..*b)) {
            if !before.is_empty() {
                v.push((before, None));
            }
            v.push((name, Some(url.as_str())));
            at = *b;
        }
    }
    if let Some(rest) = m.text.get(at..).filter(|r| !r.is_empty()) {
        v.push((rest, None));
    }
    v
}

/// Emotes de BTTV (globales y del canal), FFZ y 7TV; la API que falle se salta.
fn third_party(room_id: &str, login: &str) -> HashMap<String, String> {
    let mut set = HashMap::new();
    for (api, url) in [
        ("bttv", "https://api.betterttv.net/3/cached/emotes/global".to_string()),
        ("bttv", format!("https://api.betterttv.net/3/cached/users/twitch/{room_id}")),
        ("ffz", format!("https://api.frankerfacez.com/v1/room/{login}")),
        ("7tv", format!("https://7tv.io/v3/users/twitch/{room_id}")),
    ] {
        match http_get(&url).and_then(|(code, body)| if code == 200 { serde_json::from_slice::<Value>(&body).map_err(|e| e.to_string()) } else { Err(format!("respuesta {code}")) }) {
            Ok(v) => set.extend(emotes_from(api, &v)),
            Err(e) => info!("Chat: sin emotes de {api} para #{login} ({e})"),
        }
    }
    info!("Chat: {} emotes de BTTV, FFZ y 7TV para #{login}", set.len());
    set
}

/// (nombre, enlace) de los emotes de la respuesta de una API.
fn emotes_from(api: &str, v: &Value) -> Vec<(String, String)> {
    let list = |v: &Value| v.as_array().cloned().unwrap_or_default();
    let ok_id = |id: &str| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric());
    let mut out = Vec::new();
    match api {
        "bttv" => {
            // globales: una lista; del canal: los suyos y los compartidos
            let all = if v.is_array() { list(v) } else { [list(&v["channelEmotes"]), list(&v["sharedEmotes"])].concat() };
            for e in all {
                if let (Some(id), Some(code)) = (e["id"].as_str().filter(|i| ok_id(i)), e["code"].as_str()) {
                    out.push((code.to_string(), format!("https://cdn.betterttv.net/emote/{id}/1x")));
                }
            }
        }
        "ffz" => {
            for set in v["sets"].as_object().into_iter().flat_map(|s| s.values()) {
                for e in list(&set["emoticons"]) {
                    if let (Some(name), Some(url)) = (e["name"].as_str(), e["urls"]["1"].as_str().filter(|u| u.starts_with("https://"))) {
                        out.push((name.to_string(), url.to_string()));
                    }
                }
            }
        }
        _ => {
            for e in list(&v["emote_set"]["emotes"]) {
                if let (Some(id), Some(name)) = (e["id"].as_str().filter(|i| ok_id(i)), e["name"].as_str()) {
                    out.push((name.to_string(), format!("https://cdn.7tv.app/emote/{id}/1x.webp")));
                }
            }
        }
    }
    out
}

/// GET por HTTPS sin seguir redirecciones: (código, cuerpo). HTTP/1.0 para que no llegue en trozos («chunked»);
/// como mucho 4 MB.
pub fn http_get(url: &str) -> Result<(u16, Vec<u8>), String> {
    let rest = url.strip_prefix("https://").ok_or("solo https")?;
    // nada que pueda colarse en la petición
    if rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("enlace no válido".into());
    }
    let (host, path) = rest.split_once('/').map_or((rest, "/".to_string()), |(h, p)| (h, format!("/{p}")));
    let addr = (host, 443).to_socket_addrs().map_err(|e| e.to_string())?.next().ok_or("no se encuentra el servidor")?;
    let tcp = TcpStream::connect_timeout(&addr, Duration::from_secs(10)).map_err(|e| e.to_string())?;
    tcp.set_read_timeout(Some(Duration::from_secs(15))).map_err(|e| e.to_string())?;
    let mut s = native_tls::TlsConnector::new().map_err(|e| e.to_string())?.connect(host, tcp).map_err(|e| e.to_string())?;
    // un User-Agent genérico, sin datos del equipo
    write!(s, "GET {path} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: BlackOrbitLive\r\nAccept: */*\r\n\r\n").map_err(|e| e.to_string())?;
    let mut buf = Vec::new();
    // hay servidores que cierran sin despedirse del TLS: vale lo leído
    if let Err(e) = s.take(4 << 20).read_to_end(&mut buf)
        && buf.is_empty()
    {
        return Err(e.to_string());
    }
    let end = buf.windows(4).position(|w| w == b"\r\n\r\n").ok_or("respuesta incompleta")?;
    let code = String::from_utf8_lossy(&buf[..end]).split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or("respuesta no válida")?;
    Ok((code, buf[end + 4..].to_vec()))
}

/// Imagen de un emote: ancho, alto y píxeles RGBA premultiplicados.
pub type EmoteImage = Arc<(u32, u32, Vec<u8>)>;

/// Enlace → imagen; None = descargándose o falló (se ve el texto).
static IMAGES: LazyLock<Mutex<HashMap<String, Option<EmoteImage>>>> = LazyLock::new(Default::default);

/// Cola del hilo que descarga y decodifica los emotes, uno detrás de otro.
static QUEUE: LazyLock<Mutex<mpsc::Sender<String>>> = LazyLock::new(|| {
    let (tx, rx) = mpsc::channel::<String>();
    let _ = thread::Builder::new().name("emotes".into()).spawn(move || {
        for url in rx {
            let img = fetch_image(&url).map_err(|e| info!("emote {url}: {e}")).ok();
            IMAGES.lock().unwrap().insert(url, img);
        }
    });
    Mutex::new(tx)
});

/// La imagen de un emote si ya está; si no, se pide (la ventana la verá en un fotograma posterior).
pub fn emote_image(url: &str) -> Option<EmoteImage> {
    let mut map = IMAGES.lock().unwrap();
    if let Some(img) = map.get(url) {
        return img.clone();
    }
    map.insert(url.to_string(), None);
    drop(map);
    let _ = QUEUE.lock().unwrap().send(url.to_string());
    None
}

/// Descarga (o lee de la caché en disco, en la carpeta de datos) y decodifica con WIC.
/// shortcut: los animados se ven quietos (primer fotograma); animarlos si se echa en falta.
fn fetch_image(url: &str) -> Result<EmoteImage, String> {
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    let path = std::path::Path::new("emotes").join(format!("{hash:016x}"));
    if !path.exists() {
        let (code, body) = http_get(url)?;
        if code != 200 || body.is_empty() {
            return Err(format!("respuesta {code}"));
        }
        std::fs::create_dir_all("emotes").map_err(|e| e.to_string())?;
        // a medio escribir no se deja: se escribe aparte y se renombra
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &body).and_then(|()| std::fs::rename(&tmp, &path)).map_err(|e| e.to_string())?;
    }
    let (w, h, mut px) = render::decode_image(&path.to_string_lossy()).map_err(|e| e.to_string())?;
    if w == 0 || h == 0 || w > 512 || h > 512 {
        return Err(format!("tamaño raro ({w}×{h})"));
    }
    px.as_chunks_mut::<4>().0.iter_mut().for_each(|p| p.swap(0, 2));
    Ok(Arc::new((w, h, px)))
}

/// Palabras que resaltan un mensaje: los canales propios y las de la config, en minúsculas.
pub fn highlight_words(sh: &Shared) -> Vec<String> {
    sh.chat_channels.iter().map(|c| &c.1).chain(&sh.chat_highlight).map(|w| w.trim_start_matches('@').to_lowercase()).collect()
}

/// Destacado por Twitch o menciona alguna de las palabras (palabra entera, sin mayúsculas).
pub fn is_highlight(m: &ChatLine, words: &[String]) -> bool {
    m.highlighted || (!words.is_empty() && m.text.to_lowercase().split(|c: char| !c.is_alphanumeric() && c != '_').any(|t| words.iter().any(|w| w == t)))
}

/// Elige el mensaje que sale en `/destacado` (CHA-15).
pub fn feature(sh: &Arc<Mutex<Shared>>, id: u64) -> Result<(), String> {
    let mut g = sh.lock().unwrap();
    let m = g.chat.iter().find(|m| m.id == id).cloned().ok_or("ese mensaje ya no está en el chat")?;
    info!("  en el directo: {}: {}", m.user, m.text);
    g.chat_featured = Some((m, Instant::now()));
    Ok(())
}

/// Kick (lectura sin login): el chat llega por un WebSocket de Pusher cuya configuración (clave y sala) se pide a
/// websockets.kick.com, y ese servicio responde 403 («blocked by security policy») a lo que no sea un navegador.
/// No se fuerza (nada de imitar navegadores): se comprueba y se deja dicho en el estado del chat.
/// shortcut: si algún día responde, falta el cliente WebSocket (suscribirse a `chatrooms.<id>.v2`).
pub fn kick(channel: String, shared: Arc<Mutex<Shared>>) -> Reader {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let _ = thread::Builder::new().name(format!("chat kick {channel}")).spawn(move || {
        let k = key("kick", &channel);
        shared.lock().unwrap().chat_status.insert(k.clone(), "conectando…".into());
        let st = kick_probe(&channel);
        warn!("Chat de Kick ({channel}): {st}");
        shared.lock().unwrap().chat_status.insert(k.clone(), st);
        while !flag.load(Ordering::Relaxed) {
            thread::sleep(Duration::from_millis(500));
        }
        shared.lock().unwrap().chat_status.remove(&k);
    });
    Reader { stop }
}

fn kick_probe(channel: &str) -> String {
    let room = match http_get(&format!("https://kick.com/api/v2/channels/{channel}")) {
        Err(e) => return format!("sin conexión ({e})"),
        Ok((403, _)) => return KICK_BLOCKED.into(),
        Ok((404, _)) => return "no existe ese canal de Kick".into(),
        Ok((200, body)) => serde_json::from_slice::<Value>(&body).ok().and_then(|v| v["chatroom"]["id"].as_u64()),
        Ok((code, _)) => return format!("Kick respondió {code}"),
    };
    let Some(room) = room else { return "Kick no dio la sala de chat del canal".into() };
    match http_get(&format!("https://websockets.kick.com/v1/realtime/channels/{room}/chat/connection")) {
        Err(e) => format!("sin conexión ({e})"),
        Ok((403, _)) => KICK_BLOCKED.into(),
        Ok((code, _)) => format!("Kick respondió {code}: la lectura de Kick aún no está lista"),
    }
}

static SERVING: AtomicBool = AtomicBool::new(false);

/// Abre el servidor del chat en pantalla una sola vez por proceso (los reinicios del motor no lo tocan).
pub fn serve_once(port: u16, shared: &Arc<Mutex<Shared>>) {
    if port == 0 || SERVING.swap(true, Ordering::Relaxed) {
        return;
    }
    match serve(port, shared.clone()) {
        Ok(p) => {
            info!("Chat en pantalla: http://127.0.0.1:{p}/chat y http://127.0.0.1:{p}/destacado");
            shared.lock().unwrap().chat_port = p;
        }
        Err(e) => warn!("no se pudo abrir el chat en pantalla en el puerto {port}: {e} (cámbialo en chat_overlay_port)"),
    }
}

/// Servidor HTTP mínimo, solo en 127.0.0.1 (CHA-15, FUE-22): `/chat`, `/destacado` y `/chat.json`. Devuelve el puerto.
pub fn serve(port: u16, shared: Arc<Mutex<Shared>>) -> io::Result<u16> {
    let l = TcpListener::bind(("127.0.0.1", port))?;
    let port = l.local_addr()?.port();
    thread::Builder::new().name("chat en pantalla".into()).spawn(move || {
        for s in l.incoming().flatten() {
            let _ = answer(s, &shared);
        }
    })?;
    Ok(port)
}

fn answer(mut s: TcpStream, shared: &Arc<Mutex<Shared>>) -> io::Result<()> {
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    // hasta el final de las cabeceras: cerrar con datos sin leer corta la respuesta (RST) en Windows
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 8192 {
        match s.read(&mut chunk)? {
            0 => break,
            n => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let req = String::from_utf8_lossy(&buf);
    let path = req.strip_prefix("GET ").and_then(|r| r.split([' ', '?']).next()).unwrap_or("");
    let (kind, body) = match path {
        "/chat" | "/destacado" => ("text/html; charset=utf-8", PAGE.replace("MODO", &path[1..])),
        "/chat.json" => ("application/json", state_json(shared)),
        _ => ("text/plain; charset=utf-8", String::new()),
    };
    let code = if body.is_empty() { "404 Not Found" } else { "200 OK" };
    write!(s, "HTTP/1.1 {code}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}", body.len())
}

/// Lo que pinta la página: los últimos mensajes y el destacado, ya en HTML escapado, y hace cuánto se eligió.
fn state_json(shared: &Arc<Mutex<Shared>>) -> String {
    let (lines, words, featured) = {
        let sh = shared.lock().unwrap();
        (sh.chat.iter().rev().take(15).rev().cloned().collect::<Vec<_>>(), highlight_words(&sh), sh.chat_featured.clone())
    };
    let chat: String = lines.iter().map(|m| line_html(m, is_highlight(m, &words))).collect();
    let (dest, age) = featured.map_or((String::new(), u64::MAX), |(m, t)| (line_html(&m, false), t.elapsed().as_millis() as u64));
    serde_json::json!({ "chat": chat, "destacado": dest, "edad": age }).to_string()
}

/// Un mensaje en HTML. Los textos son de desconocidos: todo lo que viene del chat va escapado.
pub fn line_html(m: &ChatLine, hl: bool) -> String {
    let mut h = format!("<div class=\"m{}\">", if hl { " hl" } else { "" });
    for b in &m.badges {
        // `b` es una de BADGES: texto propio
        h += &format!("<span class=\"b {b}\">{}</span>", badge_label(b));
    }
    let style = m.color.map_or(String::new(), |[r, g, b]| format!(" style=\"color:#{r:02x}{g:02x}{b:02x}\""));
    h += &format!("<span class=\"u\"{style}>{}</span>{}", escape_html(&m.user), if m.action { " " } else { ": " });
    for (text, url) in segments(m) {
        h += &match url {
            Some(u) => format!("<img src=\"{}\" alt=\"{}\">", escape_html(u), escape_html(text)),
            None => escape_html(text),
        };
    }
    h + "</div>"
}

/// Nombre corto de una insignia.
pub fn badge_label(b: &str) -> &'static str {
    match b {
        "broadcaster" => "EMISOR",
        "moderator" => "MOD",
        "vip" => "VIP",
        _ => "SUB",
    }
}

pub fn escape_html(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => o += "&amp;",
            '<' => o += "&lt;",
            '>' => o += "&gt;",
            '"' => o += "&quot;",
            '\'' => o += "&#39;",
            c => o.push(c),
        }
    }
    o
}

/// La página del chat en pantalla; «MODO» es `chat` o `destacado`. `?s=<segundos>` cambia cuánto se ve el destacado.
const PAGE: &str = r#"<!doctype html><html><head><meta charset="utf-8"><style>
html,body{margin:0;background:transparent;overflow:hidden;font:600 22px 'Segoe UI',sans-serif;color:#fff}
#c{position:fixed;left:0;right:0;bottom:0;padding:12px}
.m{margin:6px 0;padding:6px 10px;border-radius:8px;background:rgba(10,10,20,.6);text-shadow:0 1px 2px #000;overflow-wrap:anywhere}
.hl{background:rgba(145,70,255,.65)}
.m img{height:1.4em;vertical-align:middle}
.b{font-size:.55em;padding:2px 5px;border-radius:4px;margin-right:5px;vertical-align:middle}
.broadcaster{background:#e91916}.moderator{background:#00ad03}.vip{background:#e005b9}.subscriber{background:#8205b4}
.u{color:#bf94ff}
.destacado #c{top:35%;bottom:auto;text-align:center}.destacado .m{display:inline-block;font-size:1.4em;padding:12px 20px}
</style></head><body class="MODO"><div id="c"></div><script>
const destacado=document.body.className==='destacado',s=+(new URLSearchParams(location.search).get('s')||15),c=document.getElementById('c');let last=null;
async function tick(){try{const d=await(await fetch('/chat.json',{cache:'no-store'})).json();
// el HTML ya llega escapado desde la app
const h=destacado?(d.edad<s*1000?d.destacado:''):d.chat;if(h!==last){c.innerHTML=h;last=h}}catch(e){}}
setInterval(tick,1000);tick();
</script></body></html>"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_twitch_messages() {
        let m = parse_privmsg("@badge-info=;color=#1E90FF;display-name=Pepe_99;emotes= :pepe_99!pepe_99@pepe_99.tmi.twitch.tv PRIVMSG #canal :hola : qué tal", "canal").unwrap();
        assert_eq!((m.user.as_str(), m.color, m.text.as_str(), m.action), ("Pepe_99", Some([0x1e, 0x90, 0xff]), "hola : qué tal", false));
        // sin color ni nombre visible: el login
        let m = parse_privmsg("@color=;display-name= :ana!ana@ana.tmi.twitch.tv PRIVMSG #canal :\u{1}ACTION saluda\u{1}", "canal").unwrap();
        assert_eq!((m.user.as_str(), m.color, m.text.as_str(), m.action), ("ana", None, "saluda", true));
        assert!(parse_privmsg(":tmi.twitch.tv 366 justinfan1 #canal :End of /NAMES list", "canal").is_none());
        assert!(parse_privmsg("PING :tmi.twitch.tv", "canal").is_none());
    }

    #[test]
    fn reads_emotes_badges_and_highlights() {
        // «ñ» ocupa 2 bytes: las posiciones de Twitch son en caracteres
        let line = "@badges=moderator/1,subscriber/12,glhf-pledge/1;display-name=Ñu;emotes=25:5-9,17-21/1902:11-15;msg-id=highlighted-message :nu!nu@nu.tmi.twitch.tv PRIVMSG #canal :ñañá Kappa Keepo Kappa";
        let m = parse_privmsg(line, "canal").unwrap();
        assert_eq!(m.badges, ["moderator", "subscriber"]);
        assert!(m.highlighted);
        let s = segments(&m);
        assert_eq!(s.iter().map(|x| x.0).collect::<Vec<_>>(), ["ñañá ", "Kappa", " ", "Keepo", " ", "Kappa"]);
        assert_eq!(s[1].1, Some("https://static-cdn.jtvnw.net/emoticons/v2/25/default/dark/1.0"));
        assert!(s[3].1.unwrap().contains("/1902/"));
        // fuera del texto o con id raro: se ignoran
        let m = parse_privmsg("@emotes=25:0-99/x\"y:0-1 :a!a@a PRIVMSG #c :hola", "c").unwrap();
        assert!(m.emotes.is_empty() && m.badges.is_empty() && !m.highlighted);
        // menciones: palabra entera y sin mayúsculas
        let words = ["mi_canal".to_string(), "sorteo".into()];
        let m = parse_privmsg(":a!a@a PRIVMSG #c :hola @Mi_Canal!", "c").unwrap();
        assert!(is_highlight(&m, &words));
        let m = parse_privmsg(":a!a@a PRIVMSG #c :sorteos mi_canalx", "c").unwrap();
        assert!(!is_highlight(&m, &words));
    }

    #[test]
    fn replaces_third_party_emotes() {
        let bttv = serde_json::json!({"channelEmotes": [{"id": "abc123", "code": "catJAM"}], "sharedEmotes": [{"id": "bad/../x", "code": "Malo"}]});
        let ffz = serde_json::json!({"sets": {"1": {"emoticons": [{"name": "OMEGALUL", "urls": {"1": "https://cdn.frankerfacez.com/emote/1/1"}}]}}});
        let stv = serde_json::json!({"emote_set": {"emotes": [{"id": "01F6", "name": "Kappa"}]}});
        let set: HashMap<String, String> = [emotes_from("bttv", &bttv), emotes_from("ffz", &ffz), emotes_from("7tv", &stv)].concat().into_iter().collect();
        assert_eq!(set.len(), 3, "el id con «/» no vale");
        let mut m = parse_privmsg("@emotes=25:0-4 :a!a@a PRIVMSG #c :Kappa catJAM hola OMEGALUL catJAMs", "c").unwrap();
        add_emotes(&mut m, &set);
        let s = segments(&m);
        assert_eq!(s.iter().map(|x| (x.0, x.1.is_some())).collect::<Vec<_>>(), [("Kappa", true), (" ", false), ("catJAM", true), (" hola ", false), ("OMEGALUL", true), (" catJAMs", false)]);
        // el Kappa de Twitch se queda (no lo pisa el de 7TV)
        assert!(s[0].1.unwrap().contains("jtvnw"));
        assert_eq!(s[2].1, Some("https://cdn.betterttv.net/emote/abc123/1x"));
    }

    #[test]
    fn overlay_escapes_html() {
        let mut m = parse_privmsg("@color=#FF0000;display-name=<b>x</b>;badges=vip/1 :x!x@x PRIVMSG #c :<script>alert('hola')</script> & \"Kappa\"", "c").unwrap();
        m.emotes.push((m.text.len() - 6, m.text.len() - 1, "https://e.com/\"><script>".into()));
        let h = line_html(&m, true);
        assert!(!h.contains("<script>") && !h.contains("<b>"), "{h}");
        assert!(h.contains("&lt;script&gt;alert(&#39;hola&#39;)&lt;/script&gt; &amp; &quot;"), "{h}");
        assert!(h.contains("src=\"https://e.com/&quot;&gt;&lt;script&gt;\" alt=\"Kappa\""), "{h}");
        assert!(h.starts_with("<div class=\"m hl\"><span class=\"b vip\">VIP</span><span class=\"u\" style=\"color:#ff0000\">&lt;b&gt;x&lt;/b&gt;</span>: "), "{h}");
    }

    #[test]
    fn overlay_server_answers() {
        let shared = Arc::new(Mutex::new(Shared::default()));
        {
            let mut sh = shared.lock().unwrap();
            let mut m = parse_privmsg(":ana!ana@ana PRIVMSG #c :hola <i>", "c").unwrap();
            m.id = 7;
            sh.chat.push_back(m);
        }
        feature(&shared, 7).unwrap();
        assert!(feature(&shared, 8).is_err());
        let port = serve(0, shared).unwrap();
        let get = |path: &str| {
            let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
            write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
            let mut r = String::new();
            s.read_to_string(&mut r).unwrap();
            r
        };
        let page = get("/destacado?s=5");
        assert!(page.starts_with("HTTP/1.1 200") && page.contains("<body class=\"destacado\">"));
        let json = get("/chat.json");
        let body: Value = serde_json::from_str(json.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert!(body["chat"].as_str().unwrap().contains("hola &lt;i&gt;"));
        assert!(body["destacado"].as_str().unwrap().contains("ana"));
        assert!(body["edad"].as_u64().unwrap() < 60_000);
        assert!(get("/otra").starts_with("HTTP/1.1 404"));
    }

    #[test]
    #[ignore = "usa la red: comprueba qué responde Kick sin navegador"]
    fn kick_without_browser() {
        println!("{}", kick_probe("xqc"));
    }
}
