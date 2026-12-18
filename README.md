# Black Orbit Live

App de streaming para Windows escrita en Rust, pensada para gaming y multistream. Captura tu juego una sola vez, lo compone en dos lienzos (horizontal 16:9 y vertical 9:16) y emite a varias plataformas a la vez, sin plugins.

*A native Windows streaming app in Rust for gaming and multistreaming: one capture, two canvases (16:9 and 9:16), many destinations at once. The interface is in Spanish.*

> Estado: **versión temprana (0.1.0)**. Se usa en directos reales, pero solo se ha probado en un equipo con NVIDIA. Si algo falla en el tuyo, abre un issue.

## Qué hace

- **Captura** de pantalla, ventana o juego con Windows Graphics Capture (sin inyectar nada en el juego). Si el juego se cierra y vuelve a abrir, la captura se recupera sola.
- **Dos lienzos a la vez**, 16:9 y 9:16, con las mismas fuentes: imagen, color, texto, webcam y páginas web (alertas de Streamlabs y similares, con WebView2).
- **Multistream**: varios destinos RTMP/RTMPS con su propia resolución, FPS, bitrate y delay. Inicio y parada global o por destino, y reconexión automática.
- **Codificación por hardware** (H.264 vía Media Foundation) y audio AAC. Los destinos con los mismos ajustes comparten codificador.
- **Audio**: escritorio, micrófono y captura por aplicación; mezclador con medidores, monitorización, filtros (ganancia, compresor, limitador, puerta de ruido, supresión de ruido RNNoise) y enrutamiento por destino.
- **Grabación** en MKV o MP4 con varias pistas, y **Replay Buffer** de hasta 10 minutos.
- **Escenas** con deshacer, transiciones de corte y fundido, editor con el ratón (recorte, rotación, guías) y atajos globales.
- **Modo gaming**: con el juego en primer plano, la app reduce su propio consumo.
- **Chat unificado** en una ventana aparte (primera versión).
- **Claves seguras**: las claves de emisión se guardan cifradas con la protección de datos de Windows y nunca aparecen en los logs ni en el paquete de diagnóstico.

## Requisitos

- Windows 10 (versión 1903 o posterior) o Windows 11, de 64 bits.
- Una tarjeta gráfica con codificador H.264 por hardware. Probado en NVIDIA (NVENC); AMD e Intel deberían funcionar, pero aún no se han probado.
- WebView2 para las fuentes web (ya viene con Windows 11 y con Windows 10 actualizado).

## Instalación

1. Descarga `blackorbit-instalar-<versión>.exe` desde [Releases](../../releases).
2. Ábrelo. Crea un acceso directo en el escritorio.

El instalador no está firmado, así que Windows SmartScreen puede avisar de que es «una aplicación no reconocida». Pulsa **Más información → Ejecutar de todas formas**. Si prefieres no fiarte del ejecutable, puedes compilarlo tú (abajo): el resultado es el mismo.

Tus ajustes se guardan en `%APPDATA%\Black Orbit Live\blackorbit.json`, y las claves de emisión, cifradas, en la carpeta `secrets\` de ese mismo sitio. Las grabaciones van a `Vídeos\Black Orbit Live`.

## Compilar desde el código

Necesitas [Rust](https://www.rust-lang.org/tools/install) (Rust 1.95 o posterior, lo que pide egui 0.38) en Windows.

```powershell
cargo build --release
.\target\release\blackorbit.exe
```

Para generar el instalador:

```powershell
.\scripts\empaquetar.ps1
```

Lo deja en `dist\`.

## Cómo está hecho

Un workspace de Rust con un crate por módulo:

| Crate | Qué hace |
|---|---|
| `core` | Modelo de datos, configuración y bus de acciones |
| `capture` | Captura de pantalla, ventanas, juegos y webcam |
| `render` | Compositor D3D11 con los dos lienzos y sus fuentes |
| `encode` | Codificación H.264 y AAC con Media Foundation |
| `audio` | Captura, mezcla, filtros y sincronización de audio |
| `output` | RTMP/RTMPS, FLV, grabación MKV y MP4 |
| `web` | Fuentes web con WebView2 |
| `app` | La interfaz (egui) y la lógica de la app |
| `installer` | El instalador |

El plan de requerimientos y su estado están en [`docs/`](docs/).

## Contribuir

Los issues y pull requests son bienvenidos. Lo más útil ahora mismo:

- Probar en gráficas AMD e Intel y en portátiles con gráfica híbrida.
- Añadir juegos a [`docs/compatibilidad-juegos.md`](docs/compatibilidad-juegos.md).

Antes de abrir un issue, **no pegues tu `blackorbit.json` ni tus logs sin revisarlos**: aunque la app oculta las claves, comprueba que no haya nada privado.

## Licencia

[GPL-3.0](LICENSE). Puedes usar, estudiar, modificar y compartir Black Orbit Live. Si distribuyes una versión modificada, también tiene que ser GPL-3.0 y con su código disponible.

Las fuentes tipográficas (JetBrains Mono, Manrope y Unbounded) tienen licencia SIL Open Font License; sus textos están en `assets/fuentes/`. Los logotipos de Twitch, YouTube, Kick, TikTok, Instagram y X son marcas de sus dueños y se incluyen solo para identificar cada plataforma. El nombre y el logo de Black Orbit Live pertenecen a su autor.
