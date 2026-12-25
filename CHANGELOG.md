# Cambios

## Sin publicar (camino a 0.2.0)

### Fluidez y facilidad de uso (diciembre)
- Vista previa a los FPS del lienzo (hasta 60; 30 en el perfil Rendimiento) y sin saltos: tres copias en cola y se leen en orden. Medido: 60 de 60 imágenes por segundo, hueco máximo 18 ms.
- Con la ventana minimizada (sin proyector abierto) la vista previa se para: unos 2–6 % de CPU en vez de 15–19 %.
- Nuevo menú «Añadir fuente», agrupado (Capturar, Archivos, Otros) y con una línea de ayuda en cada opción.
- Elegir ventana con miniaturas en vivo (de Windows, sin tocar el juego), buscador y doble clic para añadir; pantallas en un esquema de monitores clicable.
- Una cámara nueva sobre otras capas va sola a una esquina (abajo a la derecha en horizontal, arriba en vertical).
- «Colocar» en el menú de una capa: esquinas y mitades en un clic.
- Mezclador: elegir el micrófono en la propia fila, añadir micros o apps con «+» y quitar fuentes, todo en marcha, sin reiniciar y con Deshacer (comandos `micros`, `micro`, `audio-nueva`, `audio-quitar`).
- Arreglado: tras mover una fuente de audio, los medidores podían verse en la fila equivocada.
- Grupos de destinos en un botón: la columna ya no se ensancha ni corta los botones «Conectar».
- Arreglado: la webcam salía boca abajo. Si la habías girado 180° para compensarlo, ese giro se quita solo al abrir la nueva versión (queda con espejo, como la veías).
- La webcam gasta menos (procesado de vídeo avanzado de Windows): medido 13–15 % de un núcleo en vez de 21 %, y da sus 30 FPS en vez de ~24.
- Un lienzo vacío tiene su botón «+ Añadir fuente»; Esc cierra Ajustes, Añadir, Propiedades y demás ventanas.
- La cámara colocada en su esquina la llena recortando (una 4:3 ya no deja franjas ni un margen distinto).
- Las páginas locales se ven por su archivo en Fuentes («Navegador · alertas.html»); las de internet, por el servidor.
- Ajustes › General empieza por lo de cada día (transición, grabación); diagnóstico y actualizaciones, al final.
- «Grupos…» de destinos solo aparece con dos destinos o más; con ninguno, «Iniciar transmisión» dice qué hacer.
- El «+» del mezclador marca los micros que ya tienes.
- El aviso «el juego va a tirones» ya no salta con capturas que no son el juego (el escritorio, un navegador).
- El asistente, sin destinos, deja conectar Twitch, YouTube, Kick o TikTok desde el último paso; el enlace a speedtest.net se puede pulsar.
- La ventana de un destino sin clave pone la clave arriba (con enlace a la página de Twitch o YouTube donde se copia) y se desplaza si no cabe.

### Emisión y multistream
- Bitrate adaptativo por emisión: baja en escalones si la red no da abasto y vuelve a subir solo (MUL-13).
- Prioridad por destino y límite total de subida (MUL-14, MUL-15).
- Destinos nuevos o con perfil cambiado se aplican en caliente, sin reiniciar (MUL-04).
- Grupos de destinos («Solo Twitch», «Todo») y perfiles de delay; al parar con delay, «Enviar lo que falta» o «Cortar ya» (MUL-20, DEL-10, DEL-12).
- HEVC y AV1 por destino: en grabaciones .mkv y hacia YouTube por Enhanced RTMP (SAL-07, SAL-08).
- Comprobación antes de emitir: sin clave, más de 60 FPS, escena vacía, todo silenciado, motor sin llegar a sus FPS.
- Escena de respaldo si se pierde la captura en directo (SEG-13).
- El codificador usa la GPU de alto rendimiento, sin B-frames, con el de software de Windows si la GPU no tiene.

### Grabación
- Dividir por tiempo o tamaño, pausar y reanudar, marcadores, grabar con el directo (GRA-07, 11, 14, 16).
- Convertir MKV a MP4 sin recodificar (GRA-12) y parada limpia con menos de 1 GB libre (GRA-15).
- Repetir la jugada en el directo con `repetir` (REP-07).

### Escenas, fuentes y edición
- Importar escenas de OBS, exportar e importar colecciones (.bolcol), carpetas y plantillas de escena, Multiview.
- Texto dinámico (hora, contadores, tiempo en directo, cuenta atrás) y texto leído de archivo.
- Presentación de imágenes, listas de reproducción, varias cámaras o capturadoras a la vez, captura de una región.
- Filtros de vídeo: color key, luma key, nitidez, desenfoque, pixelado, desplazamiento, LUT, máscara, modos de fusión, «Rellenar»; copiar y pegar filtros y transformación.
- Transiciones stinger, luma y de movimiento; por escena y por lienzo; `transicion-ya`; animaciones con `animar`.
- Recortar arrastrando un tirador con Alt, como en OBS.
- Resolución de los lienzos en Ajustes y áreas seguras de TikTok/Shorts en la vista previa.
- «Aplicar ahora» reinicia el motor sin cerrar la ventana (se pierde el historial de deshacer).

### Audio
- Expansor, ecualizador de 3 bandas, polaridad, ganancia automática y ducking; filtros activables, reordenables y copiables.
- Presets de micro, «Escuchar sin filtros», «Solo», volumen por escena, adelanto del audio ajustable.

### Chat y control
- Chat de Twitch con emotes, insignias, BTTV/FFZ/7TV, menciones y palabras resaltadas; chat y mensaje destacado en pantalla.
- Control remoto por WebSocket con contraseña y página para el móvil (ver `docs/control-remoto.md`); paneles web.

### Estabilidad, rendimiento y diagnóstico
- Modo seguro tras un cierre inesperado, con volcado de memoria.
- Fuentes web con permisos, ventanas emergentes y descargas bloqueadas.
- Automatizaciones con condiciones Y/O/NO y eventos nuevos; importar y exportar.
- Historial de estadísticas (CSV), frame pacing del juego, «Medir impacto», perfiles de rendimiento y recorte automático por sobrecarga.
- Asistente: medir el codificador y la subida; comprobación de los ajustes de Windows.
- Paquete de diagnóstico desde Ajustes, aviso de versión nueva (desactivable), VRAM y CPU del equipo en la barra.
- CI en GitHub Actions y plantillas de issues.

### Arreglos
- Una lista de reproducción salta el archivo que no abre en vez de pararse.
- Un vídeo que no existe se reintenta cada 10 s con un solo aviso (antes, 10 avisos por segundo en el registro).
- Si la app se cierra durante una repetición, al volver se abre en la escena de antes y no en la del clip.
- Un destino borrado a mano en `blackorbit.json` ya no impide abrir la app si una fuente estaba silenciada en él.
- Textos leídos de archivo en UTF-16 o ANSI (el Bloc de notas antiguo y algunos programas de música).
- Las URL de los paneles web se guardan cifradas en `ventana.ron`; un panel en un monitor que ya no está vuelve al principal.
- El MP4 convertido lleva el nombre de cada pista («Mezcla», «mic»…).
- Las grabaciones ya no comparten codificador con una emisión: el bitrate adaptativo no les baja la calidad.
- Los cambios de bitrate por la red o el límite de subida quedan en el registro.
- Sin el aviso «no acepta 0 B-frames» en NVIDIA, que ya va sin B-frames.

### Fluidez y consumo
- La vista previa ya no se congela con algunos tamaños de ventana: con lienzos de 1920×1080, 22 anchos daban un píxel menos y el motor la rehacía sin parar (se quedaba la última imagen, como una capa ya quitada).
- Aviso en el log si la cámara da menos de la mitad de sus FPS (suele ser poca luz con la exposición automática).
- Los logs nuevos ya no se borran al abrir la app (se ordenaban por nombre y los antiguos «multistream-…» se quedaban).
- La ventana se dibuja justo cuando llega cada imagen de la vista previa (antes, con su propio reloj desfasado: tirones).
- Medidores de audio a 30 Hz en vez de 10.
- Emitiendo, la ventana ya no se redibuja a la frecuencia del monitor: 26 % → 10 % de un núcleo con la app abierta.

### Código
- `main.rs` y `ui.rs` repartidos en módulos: `commands`, `compose`, `outputs` y `ui/{canvas,panels,settings}`.

## 0.1.0
- Primera versión.
