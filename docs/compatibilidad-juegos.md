# Matriz de compatibilidad de juegos (NEW-05)

Cómo se captura cada juego con la app. La captura usa **Windows Graphics Capture**: no inyecta nada en el juego,
así que no debería activar ningún antitrampas. A cambio, no ve los juegos en **pantalla completa exclusiva**.

Para añadir un juego: pruébalo con `multistream <juego.exe> 30` (ventana) y `multistream monitor:<juego.exe> 30` (monitor),
mira el `capture-probe.bmp` o el vídeo resultante y añade una fila. `diag` da el hardware para la columna «Equipo».

| Juego | Modo de pantalla | Antitrampas | Captura de ventana | Captura de monitor | Notas | Equipo | Fecha |
|---|---|---|---|---|---|---|---|
| osu!lazer | Ventana / sin bordes | Propio de osu! (sin conflicto: no hay inyección) | ✅ ~59 FPS | ✅ ~59 FPS; 1 h estable | El juego siguió a ~1000 FPS mientras se capturaba (una sola medida). Probado en directo real en Twitch. | GTX 1660 Super, Ryzen 7 5700X | 2026-12-09 |
| osu!stable | Pantalla completa exclusiva | Propio de osu! | ❌ imagen congelada | ❌ imagen congelada | Límite de Windows Graphics Capture. Solución: jugar en ventana sin bordes (sin probar todavía en stable). | GTX 1660 Super, Ryzen 7 5700X | 2026-12-09 |

## Pendientes de probar
- osu!stable en modo ventana / sin bordes.
- League of Legends (Vanguard): con Windows Graphics Capture no debería haber conflicto, pero hay que comprobarlo.
- Juegos de los amigos, en sus PC (AMD e Intel).
