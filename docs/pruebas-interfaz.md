# Pruebas de interfaz pendientes

Lo que solo se puede comprobar mirando la pantalla. El motor (emisión, grabación, audio por destino, replay)
ya se probó por línea de comandos contra MediaMTX; ver «Probado sin interfaz» al final.

Antes: sin juego ni directo en marcha, copia de `blackorbit.json` y de `ventana.ron` (skill `bol-test-seguro`).
Unos 30–40 minutos en total. Marca cada punto con ✓ o anota lo que falle.

## 1. Ventana principal (5 min)
- [ ] Abre sin avisos raros; la barra de estado muestra CPU, GPU, VRAM y RAM.
- [ ] Multiview: las miniaturas de las escenas se ven y se actualizan; clic en una cambia de escena.
- [ ] Áreas seguras de TikTok/Shorts sobre el lienzo vertical (Ajustes › Vídeo).
- [ ] Ventana a 1366×768: nada se corta ni se solapa.

## 2. Escenas y fuentes (10 min)
- [ ] Carpetas de escenas: crear, meter una escena, plegar.
- [ ] Texto con `{hora}`, `{en-directo}` y un contador; texto leído de un .txt (cambia el archivo y mira que se actualiza).
- [ ] Presentación de imágenes con una carpeta; lista de reproducción con dos vídeos y uno borrado (debe saltarlo).
- [ ] Captura de una región de pantalla; dos cámaras a la vez (si hay dos).
- [ ] Filtros nuevos en Propiedades: color key, luma key, nitidez, desenfoque, pixelado, LUT, máscara, modos de fusión.
- [ ] Copiar y pegar filtros y transformación entre dos capas.
- [ ] Alt + arrastrar un tirador recorta (la imagen no se deforma); hacia fuera deshace el recorte. Con la capa girada, estira normal.
- [ ] Exportar la colección a .bolcol e importarla; importar una colección de OBS.

## 3. Transiciones (5 min)
- [ ] Stinger con un vídeo, luma con una imagen, movimiento entre dos escenas con capas comunes.
- [ ] Transición propia de una escena y del lienzo vertical.

## 4. Destinos y emisión (10 min, contra MediaMTX)
- [ ] Añadir un destino con la app abierta: aparece y se puede iniciar sin reiniciar.
- [ ] Grupos de destinos («Torneo»: dos cuentas) y perfil de delay.
- [ ] Parar con delay: diálogo «Enviar lo que falta» / «Cortar ya».
- [ ] Comprobación antes de emitir: sin clave y con escena vacía, avisa.
- [ ] Prueba de subida de Twitch en el asistente (se puede probar contra Twitch: no emite en público).
- [ ] «Aplicar ahora» al cambiar la resolución del lienzo, con el replay encendido.

## 5. Chat, control remoto y paneles (5 min)
- [ ] Chat de Twitch: emotes, insignias, BTTV/FFZ/7TV, menciones resaltadas; el chat en pantalla como fuente web.
- [ ] Control remoto desde el móvil con contraseña (puede saltar el aviso del firewall de Windows).
- [ ] Panel web en su ventana: se guarda su posición; la URL ya no aparece en claro en `ventana.ron`.

## 6. Rendimiento y seguridad (5 min)
- [ ] «Medir impacto» con osu! abierto; perfil de rendimiento «Ligero».
- [ ] Modo seguro: matar la app con el Administrador de tareas durante el arranque y volver a abrir.

## Probado sin interfaz (2026-12-18, contra MediaMTX en 127.0.0.1)
- Torneo: dos emisiones del mismo lienzo con un solo codificador; la fuente «casters» suena en una (−12 dBFS) y en la
  otra no (−120 dBFS). Una con 10 s de delay: envía el final antes de cerrar.
- Grabación dividida cada minuto: 130 s en 60 + 60 + 10 s, sin fotogramas perdidos (3900 = 1800 + 1800 + 300).
- Pausa de 7 s: el archivo dura 17,9 s de 25; marcador en su sitio; MKV → MP4 con las 5 pistas.
- Replay de 10 s guardado y repetido en el directo con `repetir`.
- 15 minutos con dos emisiones y una grabación: RAM estable, sin retrasos salvo mientras se compilaba.
