---
name: bol-test-seguro
description: Procedimiento seguro para probar Black Orbit Live (UI, captura, encoding, emisión o instalador) sin estropear la sesión ni la configuración del usuario. Úsala antes de lanzar blackorbit.exe, abrir la ventana, emitir a MediaMTX o probar el instalador.
---

# Prueba segura de BOL

1. **¿Está el usuario jugando o emitiendo?** Mira si `osu!` (lazer) u OBS están en marcha, o si `blackorbit.exe` tiene destinos en vivo (`Get-Process`). Si es así, pregunta antes de seguir: una prueba que codifica le roba GPU a su stream.
2. **Instancia del usuario abierta:** no la cierres, porque retiene la webcam. Compila en otra carpeta: `cargo build -p app --release --target-dir target/prueba`.
3. **Copia de seguridad** de `blackorbit.json` y `ventana.ron` (y de `Desktop\Multistream.lnk` si pruebas el instalador) en el scratchpad.
4. **Lanza** la app con `Start-Process` y guarda el PID. **Nunca** con computer-use `open_application`, que abre una instancia con la configuración vacía.
5. **Objetivo de captura:** cualquier ventana menos Notepad, que restaura `.env.local` en pantalla.
6. **Emisión de prueba:** solo a MediaMTX local (`tools/mediamtx`, en 127.0.0.1), nunca a Twitch, YouTube ni Kick sin permiso del usuario.
7. **Al cerrar:** si tienes Ajustes abierto, `CloseMainWindow` puede cerrar la ventana hija y no la app. Espera a que el PID termine de verdad (la app guarda la configuración al salir) y solo entonces restaura las copias.
8. **Informe:** qué probaste, qué no, y la evidencia (logs en `logs/`, `blackorbit revisar <mkv> sincro`).
