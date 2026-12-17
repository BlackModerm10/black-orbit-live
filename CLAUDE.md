# Black Orbit Live (BOL) — multistream-app

App nativa de streaming para Windows en Rust (estilo OBS): captura de juego, lienzos 16:9 + 9:16 y emisión a varios destinos a la vez. Para el usuario y sus amigos, algunos con PCs modestos (GPUs NVIDIA, AMD o Intel).

## Stack
- Workspace de Cargo, edition 2024, `crates/*`. El binario es `blackorbit` (crate `app`).
- windows-rs, D3D11, Windows Graphics Capture, Media Foundation (H.264 por hardware y AAC), WASAPI, RTMP/FLV y MKV propios, egui/eframe 0.38, WebView2 para las fuentes web.
- Crates: `app` (CLI + ventana + motor), `capture`, `audio`, `encode`, `render`, `output`, `core` (config, acciones), `web`, `installer`.
- CRT estático (`.cargo/config.toml`): el .exe funciona sin el redistribuible de VC++.

## Comandos
- Compilar: `cargo build -p app --release`. Si el usuario tiene abierto `target/release/blackorbit.exe`, compila en `--target-dir target/prueba`.
- Tests: `cargo test --workspace`
- Lint: `cargo clippy --workspace -- -D warnings`
- Instalador: `powershell -ExecutionPolicy Bypass -File scripts\empaquetar.ps1` → `dist\` (con la app cerrada).
- Diagnóstico: `blackorbit diag` · revisar una grabación: `blackorbit revisar <mkv> sincro`
- Servidor RTMP local para pruebas: `tools/mediamtx`, con variables MTX_* para que escuche solo en 127.0.0.1.

## Reglas
- **Pregunta antes de cada commit y de cada push.** Rama `master`, publicada en GitHub (`BlackModerm10/black-orbit-live`, GPL-3.0): nada privado en commits; autor con el correo noreply de GitHub.
- Código, comentarios y textos de la UI en español.
- Nunca leas ni muestres `.env*`, `secrets/` ni las claves de stream de `blackorbit.json`.
- Nada de inyección ni hooks en los juegos (riesgo de anti-cheat): usa Windows Graphics Capture.
- La UI nunca debe retener el mutex `Shared` mientras dibuja (dibuja desde un clon).
- En egui: `selectable_labels = false` en las filas clicables.

## Pruebas seguras (importante)
- Antes de una prueba de UI o de encoding, comprueba que el usuario no esté jugando ni emitiendo: competir por la GPU le arruina el stream.
- No abras BOL con computer-use `open_application`: lanza una instancia con la configuración vacía.
- Haz copia de `blackorbit.json` y `ventana.ron` antes de las pruebas de UI, y restáuralas solo cuando el PID de prueba haya terminado de verdad.
- No uses Notepad como objetivo de captura (restaura `.env.local` en pantalla).
- El usuario suele tener su propia instancia abierta, que retiene la webcam: no la cierres.
- Skill de apoyo: `/bol-test-seguro`.

## Docs
`docs/checklist-v0.2.md` (hitos), `docs/srs-v0.1.md` (requisitos), `docs/compatibilidad-juegos.md`.
