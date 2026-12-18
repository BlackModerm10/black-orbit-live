//! Asistente de configuración (AUT-*): reglas fijas a partir del equipo, el uso y la subida; sin IA.
//! Solo recomienda: la ventana enseña cada cambio y se aplica lo que el usuario marque (AUT-14, AUT-15).

use crate::diag::Hardware;

/// Para qué se va a emitir (AUT-11).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Content {
    /// Juego rápido (osu!, shooters): FPS altos.
    Competitive,
    Game,
    /// Charla, pantalla, cámara: con 30 FPS basta.
    Talk,
}

impl Content {
    pub const ALL: [(Content, &'static str, &'static str); 3] = [
        (Content::Competitive, "Juego competitivo", "osu!, shooters, ritmo: lo importante es la fluidez"),
        (Content::Game, "Juego normal", "aventuras, estrategia, casual"),
        (Content::Talk, "Charla o pantalla", "cámara, Just Chatting, tutoriales"),
    ];
}

/// Lo que el asistente propone.
#[derive(Debug, PartialEq)]
pub struct Plan {
    pub fps: u32,
    /// Por emisión: id, perfil y kbps de vídeo.
    pub profiles: Vec<(String, &'static str, u32)>,
    /// Vídeo más audio de todas las emisiones (AUT-07).
    pub total_kbps: u32,
    pub warnings: Vec<String>,
}

/// Bitrate de audio de cada emisión (AAC).
const AUDIO_KBPS: u32 = 160;
/// Sesiones de NVENC a la vez en las GeForce (límite del driver).
const NVENC_SESSIONS: usize = 8;

/// Perfil de cada emisión según la plataforma que indica su nombre.
fn profile_for(id: &str) -> &'static str {
    let l = id.to_lowercase();
    if l.contains("youtube") || l.contains("yt") {
        "youtube"
    } else if l.contains("tiktok") {
        "tiktok"
    } else {
        "twitch" // Twitch, Kick y servidores propios: 6000 kbps es lo que aceptan casi todos
    }
}

/// `streams`: ids de las emisiones; `recordings`: cuántas grabaciones; `upload_kbps`: 0 = no se sabe;
/// `kbps_of(perfil)`: el bitrate de vídeo del perfil.
pub fn plan(hw: &Hardware, content: Content, upload_kbps: u32, streams: &[String], recordings: usize, kbps_of: impl Fn(&str) -> u32) -> Plan {
    let mut warnings = Vec::new();
    // más de 60 FPS solo los aprovecha un juego rápido, y cuesta codificador y bitrate
    let fps = match content {
        Content::Competitive | Content::Game => 60,
        Content::Talk => 30,
    };
    let mut profiles: Vec<(String, &'static str, u32)> = streams.iter().map(|id| (id.clone(), profile_for(id), 0)).collect();
    let total = |p: &[(String, &'static str, u32)]| p.iter().map(|x| kbps_of(x.1) + AUDIO_KBPS).sum::<u32>();
    if upload_kbps == 0 {
        warnings.push("No sé tu velocidad de subida: mídela (por ejemplo en speedtest.net) y escríbela para comprobar que te llega.".into());
    } else {
        // un cuarto de la subida queda libre: el juego, Discord y los picos del bitrate también la usan (AUT-07, AUT-09)
        let budget = upload_kbps * 3 / 4;
        for i in (0..profiles.len()).rev() {
            if total(&profiles) <= budget {
                break;
            }
            profiles[i].1 = "ligero";
        }
        if total(&profiles) > budget {
            warnings.push(format!(
                "Tu subida ({:.1} Mbps) no alcanza para {} emisiones ni en calidad ligera: emite a menos destinos a la vez.",
                upload_kbps as f64 / 1000.0,
                profiles.len()
            ));
        } else if profiles.iter().any(|p| p.1 == "ligero") {
            warnings.push("Con tu subida, alguna emisión va en calidad ligera (720p a 30 FPS) para que no se corte.".into());
        }
    }
    for p in &mut profiles {
        p.2 = kbps_of(p.1);
    }
    match &hw.encoders {
        Ok(v) if v.is_empty() => warnings.push("No hay codificador por hardware: se usará el de software de Windows, que gasta mucha CPU. Usa calidad ligera.".into()),
        Err(e) => warnings.push(format!("No se pudieron leer los codificadores: {e}")),
        Ok(_) => {}
    }
    // AUT-04: cada emisión y cada grabación es una sesión del codificador
    let sessions = streams.len() + recordings;
    if hw.gpus.iter().any(|g| g.2 == 0x10DE) && sessions > NVENC_SESSIONS {
        warnings.push(format!("{sessions} codificaciones a la vez: las GeForce admiten {NVENC_SESSIONS}. Quita alguna emisión o grabación."));
    }
    // AUT-12: lo que puede quitarle rendimiento al juego
    if hw.gpus.iter().map(|g| g.1).fold(0.0, f64::max) < 4.0 && !hw.gpus.is_empty() {
        warnings.push("La gráfica tiene menos de 4 GB de VRAM: el juego y la app se la disputan; baja la calidad del juego si notas tirones.".into());
    }
    if hw.ram_gb > 0.0 && hw.ram_gb < 8.5 {
        warnings.push("Con 8 GB de RAM o menos, cierra el navegador mientras juegas y emites.".into());
    }
    if hw.gpus.len() > 1 {
        warnings.push("Hay dos gráficas (portátil): en Windows, Configuración › Pantalla › Gráficos, pon la app y el juego en la misma, la potente.".into());
    }
    if content == Content::Competitive {
        warnings.push("Más de 60 FPS solo lo ve quien elige «Fuente» en Twitch y gasta el doble de codificador: 60 es lo más estable.".into());
    }
    Plan { fps, total_kbps: total(&profiles), profiles, warnings }
}

/// FPS a los que codificó cada bitrate (AUT-05): (kbps, FPS).
pub type EncoderBench = Vec<(u32, f64)>;

/// Mide el codificador (AUT-05, AUT-10): crea un H264Encoder a 1080p60 y codifica 120 fotogramas en negro con
/// cada bitrate. Tarda unos segundos y usa la GPU: va en su propio hilo, nunca en el del reloj.
pub fn bench_encoder() -> Result<EncoderBench, String> {
    let _ = unsafe { windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED) };
    // Media Foundation cuenta los arranques: aquí hace falta aunque el motor no esté en marcha (p. ej. en tests)
    unsafe { windows::Win32::Media::MediaFoundation::MFStartup(windows::Win32::Media::MediaFoundation::MF_VERSION, windows::Win32::Media::MediaFoundation::MFSTARTUP_FULL) }.map_err(|e| e.message())?;
    let (device, _ctx) = encode::create_device().map_err(|e| e.message())?;
    let tex = encode::create_nv12(&device, 1920, 1080).map_err(|e| e.message())?;
    let mut out = Vec::new();
    for kbps in [6000, 12_000, 20_000] {
        let mut enc = encode::H264Encoder::new(&device, 1920, 1080, 60, kbps).map_err(|e| format!("no se pudo crear el codificador: {}", e.message()))?;
        let t = std::time::Instant::now();
        // la textura no se reescribe nunca: vale la misma para todos los fotogramas
        for n in 0..120 {
            enc.encode(&tex, n * 10_000_000 / 60, &mut |_| {}).map_err(|e| e.message())?;
        }
        enc.finish(&mut |_| {}).map_err(|e| e.message())?;
        out.push((kbps, 120.0 / t.elapsed().as_secs_f64()));
    }
    Ok(out)
}

/// El resultado en palabras: llega a 1080p60 si codifica al menos un 50 % más rápido que el tiempo real
/// (en directo comparte la GPU con el juego y con otras emisiones).
pub fn bench_text(b: &EncoderBench) -> Vec<String> {
    b.iter()
        .map(|(kbps, fps)| {
            let verdict = if *fps >= 90.0 { "llega de sobra" } else if *fps >= 60.0 { "llega justo: con el juego puede ir tarde" } else { "no llega: usa 720p o 30 FPS" };
            format!("{:.0} Mbps: {fps:.0} FPS a 1080p, {verdict}", *kbps as f64 / 1000.0)
        })
        .collect()
}

/// La clave con la prueba de ancho de banda de Twitch: emite sin salir en directo (AUT-06).
pub fn bandwidth_url(url: &str) -> String {
    format!("{url}{}bandwidthtest=true", if url.contains('?') { '&' } else { '?' })
}

/// Mide la subida contra el ingest de Twitch durante `secs` (AUT-06) enviando datos de relleno como vídeo, tan
/// rápido como deje la conexión, en modo `bandwidthtest` (nadie lo ve). Devuelve kbps.
pub fn bandwidth_test(url: &str, secs: u64) -> Result<u32, String> {
    let mut p = output::Publisher::connect(&bandwidth_url(url)).map_err(|e| e.to_string())?;
    p.send_metadata(1920, 1080, 60, 6000, 48_000, 160).map_err(|e| e.to_string())?;
    // SPS/PPS mínimos para que el servidor acepte los fotogramas; el contenido es relleno
    let mut frame = vec![0, 0, 0, 1, 0x67, 0x64, 0, 0x28, 0xAC, 0, 0, 0, 1, 0x68, 0xEE, 0x3C, 0x80, 0, 0, 0, 1, 0x65];
    frame.extend((0..64 * 1024u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as u8 | 1));
    let t = std::time::Instant::now();
    let mut bytes = 0u64;
    while t.elapsed().as_secs() < secs {
        p.send_video(&frame, t.elapsed().as_millis() as u32, bytes == 0).map_err(|e| e.to_string())?;
        bytes += frame.len() as u64;
    }
    Ok((bytes * 8 / 1000 / t.elapsed().as_secs().max(1)) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pc(vram: f64, vendor: u32) -> Hardware {
        Hardware { cpu: "CPU".into(), threads: 16, ram_gb: 16.0, ram_load: 40, gpus: vec![("GPU".into(), vram, vendor)], encoders: Ok(vec!["NVENC".into()]) }
    }
    fn kbps(p: &str) -> u32 {
        match p {
            "twitch" => 6000,
            "youtube" => 9000,
            "tiktok" => 4000,
            _ => 3000,
        }
    }

    #[test]
    fn fits_the_streams_in_the_upload() {
        let ids = vec!["twitch".to_string(), "tiktok".to_string()];
        // 20 Mbps: todo en su calidad
        let p = plan(&pc(6.0, 0x10DE), Content::Game, 20_000, &ids, 1, kbps);
        assert_eq!(p.profiles, vec![("twitch".into(), "twitch", 6000), ("tiktok".into(), "tiktok", 4000)]);
        assert_eq!((p.fps, p.total_kbps), (60, 10_320));
        assert!(p.warnings.is_empty(), "{:?}", p.warnings);
        // 13 Mbps (9,75 utilizables): solo la segunda baja a ligero
        let p = plan(&pc(6.0, 0x10DE), Content::Talk, 13_000, &ids, 0, kbps);
        assert_eq!((p.profiles[0].1, p.profiles[1].1), ("twitch", "ligero"));
        assert_eq!((p.fps, p.total_kbps), (30, 9_320));
        // 4 Mbps: ni en ligero
        let p = plan(&pc(6.0, 0x10DE), Content::Game, 4_000, &ids, 0, kbps);
        assert!(p.warnings.iter().any(|w| w.contains("no alcanza")));
    }

    #[test]
    fn warns_about_the_hardware() {
        let ids: Vec<String> = (0..9).map(|i| format!("twitch{i}")).collect();
        let w = plan(&pc(2.0, 0x10DE), Content::Game, 0, &ids, 0, kbps).warnings;
        assert!(w.iter().any(|w| w.contains("GeForce admiten 8")) && w.iter().any(|w| w.contains("VRAM")) && w.iter().any(|w| w.contains("subida")));
        // en AMD no hay límite de sesiones
        assert!(!plan(&pc(8.0, 0x1002), Content::Game, 0, &ids, 0, kbps).warnings.iter().any(|w| w.contains("GeForce")));
    }

    #[test]
    fn bench_words_and_bandwidth_url() {
        let t = bench_text(&vec![(6000, 240.0), (12_000, 70.0), (20_000, 40.0)]);
        assert!(t[0].contains("de sobra") && t[1].contains("justo") && t[2].contains("no llega"), "{t:?}");
        assert_eq!(bandwidth_url("rtmp://live.twitch.tv/app/live_1_abc"), "rtmp://live.twitch.tv/app/live_1_abc?bandwidthtest=true");
        assert_eq!(bandwidth_url("rtmp://x/app/k?a=1"), "rtmp://x/app/k?a=1&bandwidthtest=true");
    }

    #[test]
    #[ignore = "usa la GPU"]
    fn measures_the_encoder() {
        let b = bench_encoder().unwrap();
        assert_eq!(b.len(), 3);
        assert!(b.iter().all(|(_, fps)| *fps > 1.0), "{b:?}");
    }
}
