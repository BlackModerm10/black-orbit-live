//! Chat unificado (CHA-01, CHA-02): lectores de chat que dejan los mensajes en el estado compartido de la ventana.
//! Twitch se lee por IRC sin iniciar sesión (usuario anónimo «justinfan»): no hace falta ninguna clave.

use std::io::{self, BufRead, BufReader, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use log::info;

use crate::ui::{ChatLine, Shared};

/// Mensajes que se guardan como mucho (los más viejos se descartan): la ventana los dibuja todos en cada
/// fotograma con el estado compartido cogido, y el motor espera a ese candado.
const KEEP: usize = 150;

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
        while !flag.load(Ordering::Relaxed) {
            status(&shared, "conectando…");
            let r = session(&channel, &flag, &shared, &mut || {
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
fn session(channel: &str, stop: &AtomicBool, shared: &Arc<Mutex<Shared>>, joined: &mut dyn FnMut()) -> io::Result<()> {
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
        } else if let Some(msg) = parse_privmsg(&line, channel) {
            let mut sh = shared.lock().unwrap();
            if sh.chat.len() >= KEEP {
                sh.chat.pop_front();
            }
            sh.chat.push_back(msg);
            sh.chat_seq += 1;
        }
    }
    Ok(())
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
    let tag = |name: &str| tags.split(';').find_map(|t| t.strip_prefix(name)?.strip_prefix('=')).filter(|v| !v.is_empty());
    let login = prefix.split('!').next().unwrap_or(prefix);
    let color = tag("color").and_then(|c| {
        let v = u32::from_str_radix(c.strip_prefix('#')?, 16).ok()?;
        Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
    });
    // «/me texto» llega como ACTION entre caracteres \x01
    let (text, action) = match text.strip_prefix("\u{1}ACTION ") {
        Some(t) => (t.trim_end_matches('\u{1}'), true),
        None => (text, false),
    };
    Some(ChatLine {
        platform: "twitch",
        channel: channel.to_string(),
        user: tag("display-name").unwrap_or(login).to_string(),
        color,
        text: text.to_string(),
        action,
    })
}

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
}
