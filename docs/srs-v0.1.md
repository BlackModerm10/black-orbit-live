<!-- Catálogo de requerimientos original (SRS v0.1), tal como se pasó al empezar el proyecto. El estado está en checklist-v0.2.md. -->

Catálogo de requerimientos — Aplicación de multistreaming en Rust
La idea sería desarrollar una alternativa a OBS Studio orientada principalmente al gaming y al multistreaming, manteniendo su flexibilidad y mejorando cuatro aspectos fundamentales:
- Rendimiento: minimizar el consumo de CPU, GPU y RAM, priorizando el rendimiento del videojuego.
- Multistreaming nativo: transmitir a múltiples plataformas sin depender de complementos externos.
- Personalización: disponer de distintas composiciones, resoluciones, FPS y configuraciones por plataforma.
- Usabilidad: simplificar las configuraciones sin sacrificar las posibilidades que tiene un usuario avanzado.
He tomado como referencia las funcionalidades documentadas de OBS Studio, pero también he incorporado características que normalmente requieren plugins o aplicaciones externas. 

OBS+3

Cada requerimiento tendrá un identificador permanente para que posteriormente podamos revisarlo, modificarlo, descartarlo y comprobar su implementación.

Prioridades propuestas:

P0
 Esencial
P1
 Importante
P2
 Mejora futura

Las prioridades son preliminares; no representan funcionalidades descartadas.
1. Requerimientos funcionales
1.1. Escenas
ID	Requerimiento	Prioridad
ESC-01	Crear, eliminar, renombrar y duplicar escenas.	P0
ESC-02	Reordenar escenas arrastrándolas.	P0
ESC-03	Crear colecciones de escenas.	P0
ESC-04	Importar y exportar colecciones.	P1
ESC-05	Agrupar escenas en carpetas.	P1
ESC-06	Incorporar escenas dentro de otras escenas.	P1
ESC-07	Configurar transiciones individuales por escena.	P1
ESC-08	Cambiar de escena automáticamente según el juego o aplicación activa.	P1
ESC-09	Asignar escenas independientes a cada lienzo.	P0
ESC-10	Vincular escenas horizontales y verticales para cambiarlas simultáneamente.	P0
ESC-11	Deshacer y rehacer modificaciones.	P0
ESC-12	Importar colecciones de escenas desde OBS, considerando las incompatibilidades.	P1
ESC-13	Guardar escenas como plantillas reutilizables.	P2

1.2. Fuentes
Debe cubrir los tipos de fuentes nativas de OBS relevantes para Windows, aunque su implementación interna sea diferente. 

OBS

ID	Tipo de fuente	Prioridad
FUE-01	Captura de videojuegos.	P0
FUE-02	Captura de pantalla completa.	P0
FUE-03	Captura de ventana específica.	P0
FUE-04	Captura de región de pantalla.	P1
FUE-05	Dispositivo de captura de video (webcam).	P0
FUE-06	Capturadoras de video externas.	P1
FUE-07	Captura de entrada de audio (micrófono).	P0
FUE-08	Captura de salida de audio (escritorio).	P0
FUE-09	Captura de audio por aplicación.	P0
FUE-10	Imagen estática.	P0
FUE-11	Presentación de imágenes.	P1
FUE-12	Fuente multimedia: video, audio y GIF.	P0
FUE-13	Fuente multimedia con listas de reproducción, equivalente a VLC Source.	P1
FUE-14	Fuente de navegador con HTML, CSS y JavaScript.	P0
FUE-15	Fuente de texto personalizable.	P0
FUE-16	Fuente de texto vinculada a un archivo.	P1
FUE-17	Fuente de color sólido.	P0
FUE-18	Fuente de tipo escena.	P1
FUE-19	Grupos de fuentes.	P0
FUE-20	Dispositivos profesionales de captura, como Blackmagic.	P2
FUE-21	Fuentes de red mediante SRT, RTSP, NDI o protocolos compatibles.	P2
FUE-22	Fuente de chat integrada.	P1
FUE-23	Fuente de alertas de streaming integrada.	P1
FUE-24	Fuente de estadísticas, contadores y temporizadores.	P1

La captura de videojuegos utilizaría inicialmente Windows Graphics Capture en lugar de inyección de código dentro del juego, tal como planteaste.
1.3. Dinamismo y manipulación de fuentes
El editor de fuentes debería tener, como mínimo, la misma libertad de manipulación que OBS.
ID	Requerimiento	Prioridad
DIN-01	Mover fuentes libremente dentro del lienzo.	P0
DIN-02	Redimensionar fuentes.	P0
DIN-03	Recortar fuentes mediante el mouse.	P0
DIN-04	Rotar fuentes libremente.	P0
DIN-05	Voltear horizontal y verticalmente.	P0
DIN-06	Bloquear y desbloquear fuentes.	P0
DIN-07	Mostrar y ocultar fuentes.	P0
DIN-08	Modificar el orden de las capas.	P0
DIN-09	Ajustar posición, tamaño y rotación mediante valores numéricos.	P0
DIN-10	Ajustar, estirar y centrar respecto al lienzo.	P0
DIN-11	Alineación automática mediante guías magnéticas.	P0
DIN-12	Selección y edición simultánea de múltiples fuentes.	P1
DIN-13	Copiar y pegar fuentes, referencias, filtros y transformaciones.	P0
DIN-14	Compartir una misma captura entre escenas y lienzos.	P0
DIN-15	Controlar opacidad y modos de fusión.	P1
DIN-16	Animar posición, escala, rotación y opacidad.	P1
DIN-17	Activar animaciones mediante eventos o atajos.	P1
DIN-18	Crear máscaras y bordes personalizados.	P1
DIN-19	Cambiar automáticamente las propiedades según la escena.	P1
DIN-20	Interactuar directamente con fuentes de navegador.	P1
DIN-21	Suspender fuentes que no estén siendo utilizadas cuando sea posible.	P0
DIN-22	Detectar y recuperar fuentes desconectadas o cerradas.	P0

1.4. Transiciones
ID	Requerimiento	Prioridad
TRA-01	Corte directo.	P0
TRA-02	Desvanecimiento (Fade).	P0
TRA-03	Deslizamiento (Slide).	P1
TRA-04	Barrido (Wipe).	P1
TRA-05	Transiciones mediante video (Stinger).	P1
TRA-06	Transición mediante imágenes o máscaras (Luma Wipe).	P1
TRA-07	Duración configurable en milisegundos.	P0
TRA-08	Transiciones rápidas mediante atajos.	P1
TRA-09	Transiciones animadas entre posiciones de fuentes, estilo Move Transition.	P1
TRA-10	Transiciones independientes por lienzo.	P1

1.5. Modo estudio y previsualización
ID	Requerimiento	Prioridad
EST-01	Modo estudio con previsualización y señal en directo separadas.	P1
EST-02	Editar escenas sin modificar inmediatamente la emisión.	P1
EST-03	Previsualización simultánea horizontal y vertical.	P0
EST-04	Ampliar o reducir el zoom de la previsualización.	P0
EST-05	Desactivar la previsualización para ahorrar recursos.	P0
EST-06	Proyectar escenas en monitores externos.	P1
EST-07	Multiview con varias escenas visibles.	P1
EST-08	Mostrar áreas seguras para interfaces de TikTok, Shorts y otras plataformas.	P1
EST-09	Limitar independientemente los FPS de la previsualización.	P0
EST-10	Visualizar qué fuentes aparecen realmente en cada emisión.	P1

1.6. Filtros de video
Los filtros deberían poder aplicarse tanto a fuentes individuales como a escenas completas.
ID	Requerimiento	Prioridad
FVI-01	Corrección de color.	P0
FVI-02	Brillo, contraste, saturación y gamma.	P0
FVI-03	Chroma Key (pantalla verde).	P0
FVI-04	Color Key.	P1
FVI-05	Luma Key.	P1
FVI-06	Máscaras de imagen y mezcla.	P1
FVI-07	Recorte y expansión.	P0
FVI-08	Escalado y modificación de relación de aspecto.	P0
FVI-09	Aplicación de LUT.	P1
FVI-10	Nitidez (Sharpen).	P1
FVI-11	Desplazamiento continuo (Scroll).	P1
FVI-12	Retardo de renderizado y delay de video.	P0
FVI-13	Desenfoque (Blur).	P1
FVI-14	Eliminación de fondo mediante IA local.	P2
FVI-15	Pixelado y censura de regiones.	P1
FVI-16	Shaders y efectos personalizados.	P2
FVI-17	Filtros HDR, tone mapping y conversión de color.	P2
FVI-18	Activar, desactivar, reordenar, duplicar y guardar filtros como presets.	P0

Los filtros visuales deberían ejecutarse preferentemente mediante shaders en la GPU para evitar transferencias innecesarias de imágenes a la CPU.
1.7. Mezclador de audio
Mezclador de audio


Micrófono

-4.2 dB


Videojuego

-12.0 dB


Discord

-16.5 dB


Spotify

-24.0 dB



Frecuencia48 kHz

CanalesEstéreo

EnrutamientoPor plataforma


Propuesta conceptual del mezclador, con datos ilustrativos.
ID	Requerimiento	Prioridad
MIX-01	Control de volumen individual.	P0
MIX-02	Silenciar y reactivar fuentes.	P0
MIX-03	Medidores de volumen en tiempo real.	P0
MIX-04	Indicadores de saturación y clipping.	P0
MIX-05	Control de balance estéreo.	P0
MIX-06	Conversión de estéreo a mono.	P0
MIX-07	Monitorización de audio mediante auriculares.	P0
MIX-08	Escuchar una fuente sin enviarla al directo.	P0
MIX-09	Separar audio de juego, Discord, música y micrófono.	P0
MIX-10	Detección de aplicaciones que reproducen audio.	P0
MIX-11	Agrupar canales de audio.	P1
MIX-12	Reordenar y ocultar canales.	P1
MIX-13	Configurar volumen específico por escena.	P1
MIX-14	Función Solo para escuchar un canal aisladamente.	P1
MIX-15	Disponer de múltiples pistas de grabación.	P0
MIX-16	Configurar una mezcla diferente para cada plataforma.	P0
MIX-17	Configurar una pista específica para los VOD de Twitch.	P1
MIX-18	Cambiar dispositivos automáticamente cuando se desconecten.	P0
MIX-19	Control de volumen maestro.	P0
MIX-20	Guardar perfiles y presets de audio.	P1

La posibilidad de separar el audio por aplicación es compatible con la arquitectura WASAPI que planteaste, mediante la captura loopback por proceso en versiones compatibles de Windows. 

Microsoft Learn

1.8. Propiedades y filtros de audio
ID	Requerimiento	Prioridad
FAU-01	Ganancia.	P0
FAU-02	Compresor.	P0
FAU-03	Limitador.	P0
FAU-04	Expansor.	P0
FAU-05	Puerta de ruido (Noise Gate).	P0
FAU-06	Supresión de ruido mediante RNNoise.	P0
FAU-07	Ecualizador de tres bandas.	P1
FAU-08	Ecualizador paramétrico.	P1
FAU-09	Ducking: reducir música cuando se habla.	P1
FAU-10	Control automático de ganancia.	P1
FAU-11	Reducción de sonidos sibilantes (De-Esser).	P2
FAU-12	Eliminación de eco.	P2
FAU-13	Inversión de polaridad.	P1
FAU-14	Ajuste de sincronización de audio.	P0
FAU-15	Compatibilidad con plugins VST2/VST3, según viabilidad técnica y licencias.	P2
FAU-16	Presets para distintos tipos de micrófonos.	P1
FAU-17	Escuchar los filtros antes y después de aplicarlos.	P1
FAU-18	Reordenar, activar, desactivar y copiar filtros.	P0

1.9. Sistema de delay
Esta funcionalidad merece una sección propia porque puede diferenciar bastante tu aplicación de OBS.
ID	Requerimiento	Prioridad
DEL-01	Activar y desactivar el delay desde la interfaz principal.	P0
DEL-02	Configurar delay independiente por plataforma.	P0
DEL-03	Modificar el delay durante una transmisión.	P1
DEL-04	Presets de 0, 5, 10, 30, 60, 120 y 180 segundos.	P0
DEL-05	Introducir valores personalizados.	P0
DEL-06	Mostrar el delay efectivo de cada salida.	P0
DEL-07	Conservar la sincronización entre audio y video.	P0
DEL-08	Ajustar delay de audio por fuente en milisegundos.	P0
DEL-09	Ajustar delay de video por fuente.	P0
DEL-10	Guardar perfiles de delay para partidas competitivas y torneos.	P1
DEL-11	Gestionar el consumo de memoria del búfer.	P0
DEL-12	Seleccionar cómo finalizar una emisión con contenido todavía almacenado en el búfer.	P1

Al cambiar el delay durante un directo, necesariamente habrá que gestionar saltos de contenido, pausas o una transición controlada. No es posible eliminar varios minutos de retardo instantáneamente manteniendo intacta toda la continuidad temporal.
1.10. Multistreaming
Este sería el núcleo diferenciador de la aplicación. No debería funcionar como un complemento, sino como parte del motor principal.
ID	Requerimiento	Prioridad
MUL-01	Transmitir simultáneamente a múltiples plataformas.	P0
MUL-02	Iniciar y detener todas las emisiones simultáneamente.	P0
MUL-03	Iniciar y detener plataformas individualmente.	P0
MUL-04	Incorporar destinos durante una transmisión.	P1
MUL-05	Asignar un lienzo diferente a cada plataforma.	P0
MUL-06	Configurar resolución independiente por destino.	P0
MUL-07	Configurar FPS independientes por destino.	P0
MUL-08	Configurar bitrate independiente por destino.	P0
MUL-09	Configurar códec independiente por destino.	P1
MUL-10	Compartir codificadores entre salidas compatibles.	P0
MUL-11	Seleccionar qué fuentes de audio recibe cada plataforma.	P0
MUL-12	Reconexión automática e independiente.	P0
MUL-13	Adaptación dinámica del bitrate ante problemas de conexión.	P1
MUL-14	Establecer prioridad entre plataformas cuando faltan recursos.	P1
MUL-15	Limitar el ancho de banda total utilizado.	P1
MUL-16	Comprobar la conexión antes de iniciar la emisión.	P0
MUL-17	Mostrar el estado individual de cada transmisión.	P0
MUL-18	Detectar configuraciones incompatibles con cada servicio.	P0
MUL-19	Soportar múltiples cuentas de una misma plataforma.	P1
MUL-20	Guardar grupos de destinos como perfiles.	P1
MUL-21	Utilizar un servidor intermedio de redistribución opcional.	P2
MUL-22	Permitir emisión directa sin depender de servidores propios.	P0
MUL-23	Soportar múltiples calidades para una misma plataforma cuando esta lo permita.	P2

Panel de emisiones

En directo

Destino	Calidad	Bitrate	Estado
Twitch	1080p60	6 Mbps	
Kick	1080p60	6 Mbps	
YouTube	1080p60	6 Mbps	
TikTok	Vertical 60 FPS	4 Mbps	
YouTube Shorts	Vertical 60 FPS	4 Mbps	


Destinos5

Codificadores de video2

Subida de video26 Mbps


Ejemplo conceptual con tres destinos horizontales y dos verticales que comparten dos codificaciones compatibles. No incluye audio ni sobrecarga de red.
1.11. Paneles de streaming (Docks)
ID	Requerimiento	Prioridad
PAN-01	Panel de escenas.	P0
PAN-02	Panel de fuentes.	P0
PAN-03	Panel del mezclador de audio.	P0
PAN-04	Panel de transiciones.	P0
PAN-05	Panel de controles de emisión.	P0
PAN-06	Panel de chat unificado.	P0
PAN-07	Panel de chat individual por plataforma.	P1
PAN-08	Panel de información de la transmisión.	P0
PAN-09	Panel de actividad: seguidores, suscripciones y donaciones.	P1
PAN-10	Panel de estadísticas de rendimiento.	P0
PAN-11	Panel de estados de las plataformas.	P0
PAN-12	Panel de espectadores por plataforma.	P1
PAN-13	Panel de gestión de clips.	P1
PAN-14	Panel de moderación.	P1
PAN-15	Panel de notificaciones y errores.	P0
PAN-16	Añadir paneles personalizados mediante URL.	P0
PAN-17	Acoplar, desacoplar, mover y redimensionar paneles.	P0
PAN-18	Utilizar paneles en monitores secundarios.	P1
PAN-19	Guardar distintas distribuciones de paneles.	P1
PAN-20	Panel de widgets y herramientas personalizadas.	P2

1.12. Chat unificado e integración de plataformas
ID	Requerimiento	Prioridad
CHA-01	Visualizar mensajes de múltiples plataformas en un solo panel privado.	P0
CHA-02	Identificar la plataforma de procedencia de cada mensaje.	P0
CHA-03	Filtrar mensajes según plataforma.	P0
CHA-04	Responder seleccionando la plataforma correspondiente.	P1
CHA-05	Mostrar insignias, roles y emotes.	P1
CHA-06	Compatibilidad con BTTV, FFZ y 7TV, según sus integraciones disponibles.	P1
CHA-07	Destacar mensajes y menciones.	P1
CHA-08	Crear comandos personalizados.	P2
CHA-09	Gestionar baneos, timeouts y moderación.	P1
CHA-10	Mostrar alertas de seguidores, donaciones y suscripciones.	P1
CHA-11	Integración con StreamElements y Streamlabs.	P1
CHA-12	Cambiar título, categoría y descripción de los directos.	P0
CHA-13	Actualizar información en múltiples plataformas simultáneamente.	P1
CHA-14	Incorporar respuestas rápidas predefinidas.	P2
CHA-15	Mostrar mensajes seleccionados como overlay.	P1
CHA-16	Incorporar encuestas, predicciones y puntos de canal cuando exista una API compatible.	P2

Se deben respetar las políticas de cada plataforma. Por ejemplo, Twitch permite utilizar un chat combinado para uso personal, pero restringe ciertas formas de mostrar actividad combinada de otras plataformas dentro de su emisión. 

help.twitch.tv

1.13. Grabación local
ID	Requerimiento	Prioridad
GRA-01	Grabar sin necesidad de transmitir.	P0
GRA-02	Grabar y transmitir simultáneamente.	P0
GRA-03	Grabar reutilizando la codificación de la emisión.	P0
GRA-04	Grabar con un codificador y calidad independientes.	P1
GRA-05	Grabar los lienzos horizontal y vertical simultáneamente.	P1
GRA-06	Soportar MP4, MKV, MP4 fragmentado o híbrido y MOV.	P0
GRA-07	Pausar y reanudar grabaciones cuando el modo lo permita.	P1
GRA-08	Grabar múltiples pistas de audio.	P0
GRA-09	Grabar fuentes individuales de manera independiente.	P1
GRA-10	Seleccionar carpeta y formato del nombre de archivo.	P0
GRA-11	Dividir archivos por tiempo o tamaño.	P1
GRA-12	Convertir contenedores sin recodificar (remux).	P1
GRA-13	Recuperar grabaciones tras cierres inesperados, cuando el formato lo permita.	P0
GRA-14	Iniciar automáticamente al comenzar un directo.	P1
GRA-15	Detectar espacio insuficiente en el disco.	P0
GRA-16	Añadir marcadores de momentos destacados.	P1
GRA-17	Biblioteca de grabaciones integrada.	P2

No recomendaría utilizar exclusivamente MP4 tradicional, porque una interrupción inesperada puede dejar la grabación inutilizable. MKV o MP4 híbrido son alternativas más resistentes. 

OBS+1

1.14. Replay Buffer y clips
Especialmente útil para una aplicación enfocada en videojuegos.
ID	Requerimiento	Prioridad
REP-01	Guardar los últimos segundos o minutos de una partida.	P0
REP-02	Configurar la duración del búfer.	P0
REP-03	Guardar clips mediante atajos.	P0
REP-04	Limitar la memoria utilizada.	P0
REP-05	Reutilizar los datos de video previamente codificados.	P0
REP-06	Generar clips horizontales y verticales.	P1
REP-07	Mostrar una repetición instantánea dentro del directo.	P1
REP-08	Reproducir y recortar clips dentro de la aplicación.	P2
REP-09	Publicar clips en plataformas compatibles.	P2
REP-10	Detectar automáticamente momentos destacados mediante eventos del juego o integraciones.	P2

2. Requerimientos de configuración
Mantendría una estructura similar a los ajustes de OBS, para que cualquier usuario que migre desde ese programa pueda adaptarse rápidamente, pero incorporando opciones simplificadas.
2.1. Ajustes generales
ID	Requerimiento
GEN-01	Selección de idioma.
GEN-02	Buscar actualizaciones automáticamente.
GEN-03	Seleccionar canal de actualizaciones estable o experimental.
GEN-04	Iniciar la aplicación con Windows.
GEN-05	Minimizar a la bandeja del sistema.
GEN-06	Solicitar confirmación antes de iniciar o detener emisiones.
GEN-07	Iniciar grabación automáticamente al transmitir.
GEN-08	Iniciar Replay Buffer automáticamente.
GEN-09	Configurar notificaciones visuales y sonoras.
GEN-10	Guardar configuraciones automáticamente.
GEN-11	Restaurar la última sesión de trabajo.
GEN-12	Restablecer configuraciones predeterminadas.
GEN-13	Exportar e importar ajustes.
GEN-14	Configurar copias de seguridad automáticas.
GEN-15	Buscador global dentro de los ajustes.
GEN-16	Modo principiante y modo avanzado.
GEN-17	Mostrar ayudas y explicaciones contextuales.
GEN-18	Modo portátil.
GEN-19	Configurar comportamiento al cerrar durante una emisión.
GEN-20	Configurar ajuste magnético de las fuentes.

2.2. Apariencia
ID	Requerimiento
APA-01	Tema oscuro.
APA-02	Tema claro.
APA-03	Tema OLED completamente negro.
APA-04	Tema clásico similar a OBS.
APA-05	Tema moderno minimalista.
APA-06	Utilizar el tema del sistema operativo.
APA-07	Personalizar colores de acento.
APA-08	Modificar tamaño de texto e interfaz.
APA-09	Modo de alto contraste.
APA-10	Personalizar distribución de paneles.
APA-11	Modo compacto.
APA-12	Modo de rendimiento sin animaciones.
APA-13	Importar y exportar temas personalizados.
APA-14	Mostrar u ocultar etiquetas e iconos de interfaz.

Modern Dark

OLED Black

Light

Classic

Midnight

Graphite


2.3. Emisión y servicios
ID	Requerimiento
EMI-01	Conexión a Twitch.
EMI-02	Conexión a YouTube.
EMI-03	Conexión a Kick.
EMI-04	Conexión a TikTok Live mediante credenciales autorizadas.
EMI-05	Conexión a Facebook Live.
EMI-06	Conexión a Instagram Live cuando la cuenta y plataforma lo permitan.
EMI-07	Servidores RTMP personalizados.
EMI-08	Compatibilidad con RTMPS.
EMI-09	Compatibilidad con Enhanced RTMP.
EMI-10	Compatibilidad con SRT como salida avanzada.
EMI-11	Inicio de sesión mediante OAuth.
EMI-12	Conexión manual mediante Stream Key.
EMI-13	Almacenamiento seguro de credenciales.
EMI-14	Selección automática del servidor de ingestión.
EMI-15	Selección manual del servidor.
EMI-16	Pruebas de conexión a distintos servidores.
EMI-17	Modo de prueba sin iniciar un directo público, si el servicio lo permite.
EMI-18	Gestionar múltiples servicios desde una misma ventana.
EMI-19	Configurar parámetros de red y reconexión por servicio.
EMI-20	Desconectar cuentas y revocar credenciales cuando sea posible.

YouTube dispone de mecanismos para recibir una composición horizontal y otra vertical desde un codificador externo, por lo que tu arquitectura de doble lienzo tiene una aplicación directa. 

YouTube Help

2.4. Salida
Modo simplificado
La aplicación debería ofrecer perfiles predeterminados que eviten tener que entender todos los parámetros de codificación para comenzar a transmitir.
Perfil	Horizontal	Vertical	Objetivo
Rendimiento máximo	720p30	720×1280, 30 FPS	Menor consumo
Gaming ligero	720p60	720×1280, 30 FPS	Priorizar el juego
Equilibrado	1080p60	720×1280, 60 FPS	Calidad y rendimiento
Alta calidad	1080p60	1080×1920, 60 FPS	Multistreaming
Ultra	1440p60	1080×1920, 60 FPS	Hardware potente
Personalizado	Libre	Libre	Control completo

Estos valores serían editables y estarían sujetos a las capacidades del equipo y de las plataformas.
Modo avanzado
ID	Requerimiento
SAL-01	Seleccionar codificador automáticamente.
SAL-02	NVIDIA NVENC.
SAL-03	AMD AMF.
SAL-04	Intel Quick Sync.
SAL-05	Codificación por software mediante x264.
SAL-06	Códec H.264.
SAL-07	Códec H.265/HEVC.
SAL-08	Códec AV1.
SAL-09	Control de tasa CBR, VBR, CQP, CRF y otros compatibles.
SAL-10	Bitrate configurable.
SAL-11	Intervalo de fotogramas clave (keyframes).
SAL-12	Presets de velocidad y calidad del codificador.
SAL-13	Configuración de perfiles y niveles del códec.
SAL-14	Configuración de B-frames.
SAL-15	Look-ahead y cuantización adaptativa cuando estén disponibles.
SAL-16	Seleccionar GPU de codificación.
SAL-17	Configurar parámetros de latencia.
SAL-18	Configurar bitrate y códec de audio.
SAL-19	Escalado independiente por salida.
SAL-20	Asignación y reutilización automática de codificadores.
SAL-21	Configuración independiente para grabaciones.
SAL-22	Configuración independiente para Replay Buffer.
SAL-23	Detectar parámetros no soportados por el hardware.
SAL-24	Mostrar el consumo estimado de cada configuración.
SAL-25	Restaurar valores recomendados.
SAL-26	Guardar presets personalizados.
SAL-27	Configurar múltiples pistas de video cuando el servicio lo admita.

La interfaz debe mostrar únicamente las opciones compatibles con el codificador seleccionado, evitando presentar parámetros que el hardware no puede utilizar.
2.5. Asistente inteligente de configuración
ID	Requerimiento
AUT-01	Detectar CPU, GPU, RAM y VRAM.
AUT-02	Detectar codificadores disponibles.
AUT-03	Detectar códecs soportados por hardware.
AUT-04	Comprobar capacidad de sesiones simultáneas de codificación.
AUT-05	Realizar pruebas de velocidad de subida.
AUT-06	Medir estabilidad, latencia y variabilidad de la conexión.
AUT-07	Calcular el ancho de banda total requerido.
AUT-08	Recomendar resolución, bitrate y FPS.
AUT-09	Recomendar configuraciones según el número de destinos.
AUT-10	Realizar pruebas de rendimiento del codificador.
AUT-11	Ofrecer perfiles según el tipo de contenido.
AUT-12	Advertir cuando una configuración puede afectar al videojuego.
AUT-13	Recomendar ajustes cuando se detecten problemas durante un directo.
AUT-14	Permitir optimización automática con autorización del usuario.
AUT-15	Conservar siempre la posibilidad de editar los parámetros recomendados.

No es necesario utilizar inteligencia artificial generativa para implementar este asistente. Un sistema basado en detección de hardware, pruebas de rendimiento y reglas de optimización sería inicialmente más liviano y predecible.
Calculadora de ancho de banda
Esta herramienta también podría estar integrada en los ajustes de emisión.
Destinos horizontales
3



Bitrate horizontal
6000 kbps





Destinos verticales
2



Bitrate vertical
4000 kbps






Bitrate de audio por destino
160 kbps


Subida mínima de audio y video26.80 Mbps

Subida recomendada34.84 Mbps


Horizontal
18.48 Mbps


Vertical
8.32 Mbps



Estimación para emisiones directas con un margen recomendado del 30%. No representa una medición de la conexión.
2.6. Audio
ID	Requerimiento
AUD-01	Frecuencia de muestreo de 44,1 y 48 kHz.
AUD-02	Frecuencias adicionales para grabaciones compatibles.
AUD-03	Configuración mono y estéreo.
AUD-04	Audio multicanal para usos avanzados.
AUD-05	Selección de dispositivos globales.
AUD-06	Selección de dispositivo de monitorización.
AUD-07	Detección automática de nuevos dispositivos.
AUD-08	Configurar número de pistas.
AUD-09	Configurar nombres y bitrate de pistas.
AUD-10	Matriz de enrutamiento de audio.
AUD-11	Configurar latencia y tamaño de búfer.
AUD-12	Compensación automática de desviaciones de sincronización.
AUD-13	Push-to-talk.
AUD-14	Push-to-mute.
AUD-15	Asistente de calibración del micrófono.
AUD-16	Advertencias de audio duplicado o saturado.

Una de las mejores mejoras respecto a la interfaz tradicional de OBS sería utilizar una matriz visual de audio, donde resulte evidente qué escucha cada plataforma.
Matriz de enrutamiento de audio
Fuente	Twitch	Kick	YouTube	TikTok	Grabación
Micrófono	[x]	[x]	[x]	[x]	[x]
Videojuego	[x]	[x]	[x]	[x]	[x]
Discord	[x]	[x]	[x]	[ ]	[x]
Spotify	[ ]	[x]	[ ]	[ ]	[x]

16 conexiones de audio activas
Seleccionar todo
Prototipo interactivo del sistema de enrutamiento. Las selecciones son ilustrativas.
2.7. Video
ID	Requerimiento
VID-01	Resolución base configurable.
VID-02	Resolución de salida configurable.
VID-03	Resolución independiente por plataforma.
VID-04	Lienzos horizontales y verticales simultáneos.
VID-05	Relaciones de aspecto personalizadas: 16:9, 9:16, 1:1, 21:9, etc.
VID-06	Presets de FPS: 24, 30, 48, 60, 90, 120, 144, 165 y 240.
VID-07	FPS personalizados enteros y fraccionarios.
VID-08	FPS independientes por salida.
VID-09	FPS independientes de captura, composición y previsualización.
VID-10	Ausencia de límites artificiales de FPS en el motor.
VID-11	Escalado bilineal, bicúbico y Lanczos.
VID-12	Escalado avanzado mediante GPU.
VID-13	Selección de GPU de renderizado.
VID-14	Configuración de formato y espacio de color.
VID-15	Soporte SDR y HDR.
VID-16	Selección de rango de color completo o limitado.
VID-17	Conversión de HDR a SDR.
VID-18	Gestión de fotogramas perdidos y duplicados.
VID-19	Control de pacing y estabilidad temporal de fotogramas.
VID-20	Validación de resolución y FPS según el destino.

Importante: OBS también permite configurar FPS personalizados superiores a 60. La ventaja de tu aplicación no sería únicamente admitir 120 o 240 FPS, sino conseguir procesarlos eficientemente sin afectar tanto al videojuego. Además, las plataformas pueden imponer sus propios límites de FPS. 

OBS Forums+1

2.8. Atajos de teclado
ID	Requerimiento
ATA-01	Iniciar y detener todas las emisiones.
ATA-02	Iniciar y detener emisiones individuales.
ATA-03	Iniciar, detener y pausar grabaciones.
ATA-04	Guardar clips y repeticiones.
ATA-05	Cambiar escenas.
ATA-06	Mostrar y ocultar fuentes.
ATA-07	Activar y desactivar filtros.
ATA-08	Silenciar y reactivar audio.
ATA-09	Modificar volumen.
ATA-10	Activar y desactivar delay.
ATA-11	Ejecutar transiciones.
ATA-12	Activar modo estudio.
ATA-13	Atajos globales mientras el juego tiene el foco.
ATA-14	Detectar conflictos entre atajos.
ATA-15	Asignar múltiples combinaciones a una acción.
ATA-16	Importar y exportar perfiles de atajos.
ATA-17	Compatibilidad con Stream Deck.
ATA-18	Compatibilidad con dispositivos MIDI.
ATA-19	Ejecutar múltiples acciones con un único atajo (macros).
ATA-20	Activar una escena de emergencia y silenciar audio sensible.

2.9. Ajustes avanzados
ID	Requerimiento
AVA-01	Prioridad del proceso.
AVA-02	Configuración de prioridades de procesamiento cuando el sistema lo permita.
AVA-03	Selección de GPU en equipos con múltiples tarjetas.
AVA-04	Configuración de color y renderizado.
AVA-05	Configuración de búferes de audio y video.
AVA-06	Límite de memoria RAM utilizada por búferes.
AVA-07	Límite o presupuesto de VRAM.
AVA-08	Selección de interfaz de red.
AVA-09	Configuración IPv4 e IPv6.
AVA-10	Intervalo de reconexión.
AVA-11	Número máximo de intentos de reconexión.
AVA-12	Bitrate dinámico.
AVA-13	Configuración avanzada de latencia.
AVA-14	Configuración de niveles de logs.
AVA-15	Activar modo diagnóstico.
AVA-16	Activar aceleración por hardware del navegador.
AVA-17	Desactivar módulos que no estén en uso.
AVA-18	Configuración avanzada del procesamiento multimedia.
AVA-19	Gestión de funciones experimentales.
AVA-20	Configuración del servidor WebSocket.
AVA-21	Configurar parámetros personalizados del codificador.

3. Funcionalidades adicionales
Estas son las funcionalidades que incorporaría para que la aplicación no sea simplemente una recreación de OBS en Rust, sino una alternativa con ventajas propias.
3.1. Modo gaming y optimización de rendimiento
ID	Requerimiento	Prioridad
GAM-01	Modo gaming de alto rendimiento.	P0
GAM-02	Detectar automáticamente el videojuego activo.	P1
GAM-03	Guardar configuraciones específicas por videojuego.	P1
GAM-04	Reducir los FPS de la interfaz cuando esté minimizada.	P0
GAM-05	Desactivar renderizados innecesarios.	P0
GAM-06	Suspender fuentes inactivas.	P0
GAM-07	Reducir automáticamente la calidad de la previsualización.	P1
GAM-08	Detectar saturación de GPU y codificador.	P0
GAM-09	Medir el impacto de la aplicación sobre el rendimiento del videojuego.	P1
GAM-10	Detectar problemas de frame pacing.	P1
GAM-11	Modo de captura sin inyección de código.	P0
GAM-12	Reconocer y recuperar la captura al reiniciar un videojuego.	P0
GAM-13	Configurar perfiles de rendimiento según el contenido.	P1
GAM-14	Reducir efectos visuales secundarios ante una sobrecarga.	P1
GAM-15	Overlay privado de estadísticas mientras se juega, sin inyección en el juego.	P2

3.2. Estadísticas y monitorización
Monitor de rendimiento

Estable

CPU de la app1,8%

RAM de la app184 MB

FPS de salida60



GPU 3D total
76%




Motor de codificación
28%




VRAM total
62%




Red
14%





0204060800 s5 s10 s15 s20 s25 s30 s35 s40 s45 s50 s55 s















Frames perdidos0,00%

Tiempo de render0,8 ms

Reconexiones0


Diseño conceptual con valores simulados; no son mediciones ni resultados de rendimiento de la futura aplicación.
ID	Requerimiento	Prioridad
STA-01	Consumo de CPU de la aplicación y del sistema.	P0
STA-02	Consumo de GPU por motor de procesamiento.	P0
STA-03	Consumo de RAM.	P0
STA-04	Consumo de VRAM.	P0
STA-05	Uso del codificador de hardware.	P0
STA-06	FPS reales de captura.	P0
STA-07	FPS reales de composición.	P0
STA-08	FPS reales por salida.	P0
STA-09	Fotogramas perdidos por problemas de red.	P0
STA-10	Fotogramas perdidos por sobrecarga de renderizado.	P0
STA-11	Fotogramas omitidos por sobrecarga del codificador.	P0
STA-12	Bitrate real por plataforma.	P0
STA-13	Tiempo de renderizado por fotograma.	P0
STA-14	Tiempo de codificación.	P1
STA-15	Duración de la transmisión.	P0
STA-16	Tráfico total enviado.	P1
STA-17	Estado y cantidad de reconexiones.	P0
STA-18	Temperaturas del hardware cuando estén disponibles.	P1
STA-19	Espacio disponible para grabaciones.	P0
STA-20	Historial de estadísticas de una sesión.	P1
STA-21	Exportar informes de rendimiento.	P1
STA-22	Detectar qué fuentes o filtros consumen más recursos.	P1

3.3. Automatizaciones
Un sistema de condiciones y acciones permitiría reemplazar complementos como los utilizados para cambios avanzados de escenas.
ID	Requerimiento	Prioridad
MAC-01	Crear automatizaciones sin programar.	P1
MAC-02	Cambiar escena al abrir un videojuego.	P1
MAC-03	Cambiar escena según la ventana activa.	P1
MAC-04	Activar fuentes según horarios o temporizadores.	P1
MAC-05	Ejecutar acciones al iniciar o finalizar un directo.	P1
MAC-06	Activar acciones mediante eventos de plataformas.	P2
MAC-07	Ejecutar acciones según el estado de la conexión.	P1
MAC-08	Ejecutar acciones según el uso de hardware.	P1
MAC-09	Crear secuencias de acciones.	P1
MAC-10	Crear condiciones AND, OR y NOT.	P2
MAC-11	Importar y exportar automatizaciones.	P2

Por ejemplo:
Se abre osu!


Condición

El perfil competitivo está activo


Acciones automáticas
 Activar escena de gameplay

 Configurar delay de 120 segundos

 Silenciar Discord en la emisión

 Activar Replay Buffer

 Activar modo de rendimiento



3.4. Cámara virtual y conexiones externas
ID	Requerimiento	Prioridad
EXT-01	Cámara virtual para Discord, Meet, Zoom y otras aplicaciones.	P1
EXT-02	Seleccionar qué escena utiliza la cámara virtual.	P1
EXT-03	Servidor WebSocket para control remoto.	P1
EXT-04	API documentada de control de la aplicación.	P1
EXT-05	Compatibilidad parcial con el protocolo OBS WebSocket.	P2
EXT-06	Control remoto desde un navegador o teléfono.	P2
EXT-07	Recibir video desde otro computador mediante red local.	P2
EXT-08	Enviar video hacia otro computador.	P2
EXT-09	Utilizar teléfonos como cámaras mediante protocolos compatibles.	P2
EXT-10	Compatibilidad con herramientas de automatización externas.	P2

3.5. Sistema de plugins y complementos
ID	Requerimiento	Prioridad
PLU-01	Arquitectura modular extensible.	P0
PLU-02	SDK para desarrollar complementos.	P2
PLU-03	Complementos de fuentes.	P2
PLU-04	Complementos de filtros.	P2
PLU-05	Complementos de transiciones.	P2
PLU-06	Complementos de servicios de streaming.	P2
PLU-07	Complementos de chat.	P2
PLU-08	Complementos de interfaz y paneles.	P2
PLU-09	Ejecución de scripts de automatización.	P2
PLU-10	Gestor de complementos.	P2
PLU-11	Sistema de permisos para complementos.	P2
PLU-12	Aislamiento de complementos para evitar comprometer todo el programa.	P2

No intentaría implementar compatibilidad directa con todos los plugins de OBS. Muchos están vinculados a su arquitectura interna y a libobs. Sería mejor desarrollar un ecosistema propio y ofrecer compatibilidad con integraciones externas mediante protocolos conocidos.
3.6. Seguridad y privacidad
ID	Requerimiento	Prioridad
SEG-01	Botón de emergencia para ocultar información sensible.	P0
SEG-02	Ocultar claves de transmisión en la interfaz.	P0
SEG-03	Almacenar credenciales mediante mecanismos seguros de Windows.	P0
SEG-04	Evitar incluir credenciales en logs o archivos exportados.	P0
SEG-05	Autenticación del servidor WebSocket.	P1
SEG-06	Confirmación antes de transmitir una nueva pantalla.	P1
SEG-07	Protección contra cargas maliciosas en fuentes de navegador.	P0
SEG-08	Actualizaciones verificadas criptográficamente.	P0
SEG-09	Telemetría opcional y desactivable.	P1
SEG-10	Funcionamiento local sin una cuenta obligatoria.	P0
SEG-11	Gestión de permisos y acceso a dispositivos.	P0
SEG-12	Firma digital del ejecutable e instalador.	P1
SEG-13	Escena de respaldo ante pérdida inesperada de captura.	P1

4. Arquitectura técnica propuesta
Tu arquitectura inicial está bien encaminada, pero realizaría una modificación importante: separar el concepto de lienzo, perfil de codificación y destino.

Un lienzo representa una composición visual. Un perfil de codificación representa una versión comprimida de esa composición. Un destino representa el servidor al cual se envía.
Arquitectura para dos perfiles de video compartidos. El gestor puede crear perfiles adicionales cuando las salidas sean incompatibles.
4.1. Componentes internos
Módulo	Responsabilidad	Tecnología propuesta
Capture Engine	Captura de pantallas, ventanas y juegos	Windows Graphics Capture / DXGI
GPU Resource Manager	Gestión de texturas compartidas	Direct3D 11
Scene Engine	Escenas, jerarquía y fuentes	Rust
Compositor	Renderizado de lienzos	Direct3D 11 / HLSL
Filter Engine	Filtros y efectos visuales	Shaders GPU
Audio Engine	Captura, mezcla y procesamiento	WASAPI / RNNoise
Synchronization Engine	Sincronización de audio y video	Reloj monotónico / QPC
Encoder Manager	Gestión y reutilización de codificadores	Media Foundation / SDK de fabricantes
Output Manager	Emisiones independientes	Rust
Network Engine	RTMP, RTMPS y otros protocolos	Rust / Tokio
Delay Manager	Búferes de transmisión	Rust
Recording Engine	Grabaciones y contenedores	Muxer multimedia
Replay Engine	Almacenamiento circular de clips	Rust
Platform Manager	Integraciones con servicios	APIs / OAuth
Browser Engine	Overlays y paneles web	CEF o WebView2, sujeto a evaluación
Automation Engine	Condiciones, eventos y acciones	Rust
Plugin Manager	Extensiones de la aplicación	SDK propio / WASM u otras alternativas
Settings Manager	Perfiles, persistencia y respaldos	JSON / SQLite
Telemetry Engine	Estadísticas y diagnóstico	Rust / APIs de Windows
UI Engine	Interfaz gráfica	egui o GPUI

4.2. Consideraciones que corregiría de tu arquitectura original
1. Codificar una sola vez por formato no siempre será posible.

Dos plataformas pueden utilizar el mismo lienzo horizontal, pero requerir diferentes bitrates, códecs, resoluciones o FPS.
Destino	Configuración	Codificador
Twitch	1080p60, 6 Mbps, H.264	A
Kick	1080p60, 6 Mbps, H.264	A
Grabación	1080p60, 6 Mbps, H.264	A
YouTube	1440p60, 15 Mbps, AV1	B
TikTok	Vertical 1080p60, 4 Mbps, H.264	C

En este caso existirían dos lienzos, pero tres codificadores de video.

El sistema debe detectar automáticamente qué destinos pueden reutilizar una misma codificación.

2. El objetivo debe ser minimizar la CPU, no eliminar su utilización.

La composición y el procesamiento visual deberían mantenerse en la GPU cuando sea posible, pero el audio, la red, los contenedores multimedia, la interfaz y otros componentes seguirán utilizando CPU.

3. Emitir a cinco plataformas no cuesta exactamente lo mismo que emitir a dos.

Se puede conservar aproximadamente el mismo trabajo de codificación de video cuando las configuraciones son compatibles. Sin embargo, aumentarán el ancho de banda, el procesamiento de red, los búferes y posiblemente el procesamiento de audio.

4. Rust no garantiza automáticamente un mejor rendimiento que OBS.

OBS está desarrollado principalmente en C y C++, lenguajes igualmente capaces de ofrecer alto rendimiento. Tu ventaja estaría en una arquitectura más especializada, menos funcionalidades innecesarias ejecutándose y una gestión eficiente de los recursos.

5. Windows Graphics Capture no garantiza compatibilidad universal con videojuegos.

Evitar la inyección de código es una buena decisión, pero igualmente habrá que probar juegos, antitrampas, ventanas minimizadas, contenido protegido y distintos modos de pantalla. Microsoft documenta la captura mediante superficies Direct3D 11, aunque también existen condiciones en las que la captura no está disponible. 

Microsoft Learn

6. No todas las fuentes pueden permanecer exclusivamente en la GPU.

Las cámaras, fuentes de navegador, decodificación multimedia y ciertos filtros pueden requerir transferencias adicionales dependiendo de su implementación. El objetivo debería ser conseguir un flujo zero-copy donde sea técnicamente viable.
5. Requerimientos no funcionales
Estos requerimientos son igual de importantes que las funcionalidades visibles, especialmente porque el principal objetivo es superar a OBS en eficiencia.
ID	Requerimiento
RNF-01	Motor principal desarrollado en Rust.
RNF-02	Compatibilidad inicial con Windows 11.
RNF-03	Evaluar compatibilidad con Windows 10.
RNF-04	Compatibilidad con GPU NVIDIA, AMD e Intel.
RNF-05	Arquitectura modular y desacoplada.
RNF-06	Minimizar operaciones de copia entre CPU y GPU.
RNF-07	Capturar cada fuente una sola vez cuando pueda compartirse.
RNF-08	Reutilizar texturas, búferes y recursos gráficos.
RNF-09	Evitar asignaciones de memoria innecesarias durante la emisión.
RNF-10	Mantener la interfaz independiente del procesamiento multimedia.
RNF-11	Evitar operaciones bloqueantes en los hilos críticos.
RNF-12	Utilizar colas con límites de memoria definidos.
RNF-13	Aislar fallos entre plataformas.
RNF-14	Evitar que una conexión lenta afecte las demás emisiones.
RNF-15	Recuperar dispositivos desconectados.
RNF-16	Recuperarse de errores del codificador cuando sea posible.
RNF-17	Mantener sincronización estable en transmisiones prolongadas.
RNF-18	Prevenir fugas de memoria.
RNF-19	Guardar configuraciones mediante escrituras atómicas.
RNF-20	Proporcionar logs útiles para depuración.
RNF-21	Funcionar sin servicios externos propios obligatorios.
RNF-22	Incorporar pruebas unitarias y de integración.
RNF-23	Incorporar pruebas automatizadas de estabilidad.
RNF-24	Mantener compatibilidad entre versiones de configuraciones.
RNF-25	Documentar las interfaces entre módulos.
RNF-26	Evitar reiniciar la aplicación por cambios que puedan realizarse dinámicamente.
RNF-27	Cumplir las licencias de todas las dependencias.
RNF-28	Validar seguridad de bloques unsafe e interfaces FFI.
RNF-29	Gestionar correctamente cambios de resolución y configuración de monitores.
RNF-30	Recuperar el contexto gráfico cuando sea técnicamente posible.

5.1. Objetivos de rendimiento
Establecería estas metas preliminares para una prueba de referencia con captura de juego, dos lienzos a 1080p60, codificación por hardware y multistreaming.
Indicador	Objetivo preliminar
CPU utilizada por la aplicación	Menos del 3% en un PC de referencia
RAM sin fuentes de navegador	Menos de 250 MB
RAM con chat y overlays web	Menos de 600 MB
Impacto sobre FPS medios del juego	Inferior al 5%
Fotogramas perdidos por procesamiento	Inferior al 0,1%
Tiempo de inicio	Menos de 3 segundos
Desviación de sincronización A/V	Inferior a 20 ms
Estabilidad de emisión	Prueba continua de 24 horas
Fugas de memoria	Sin crecimiento sostenido
Fallo de una plataforma	Sin interrumpir las restantes

Son metas de ingeniería propuestas, no resultados garantizados. Deberán ajustarse después de probar distintos equipos y cargas.
5.2. Comparativas obligatorias contra OBS
Para comprobar objetivamente si estamos cumpliendo el propósito de la aplicación, incorporaría un sistema de benchmarking.
ID	Prueba
BEN-01	Comparar consumo sin emitir.
BEN-02	Comparar captura y emisión a 1080p60.
BEN-03	Comparar captura y grabación a 120 y 240 FPS.
BEN-04	Comparar emisión a múltiples plataformas con configuraciones equivalentes.
BEN-05	Comparar doble lienzo utilizando las capacidades o complementos correspondientes de OBS.
BEN-06	Comparar rendimiento con cámara y overlays.
BEN-07	Comparar consumo con filtros de audio.
BEN-08	Comparar impacto en FPS medios y 1% lows del videojuego.
BEN-09	Comparar estabilidad durante emisiones prolongadas.
BEN-10	Comparar comportamiento cuando la GPU está cerca del 100% de uso.
BEN-11	Comparar recuperación ante pérdida de internet.
BEN-12	Comparar latencia de captura, composición y codificación.

Las pruebas deben utilizar las mismas configuraciones, escenas y calidad de codificación. De lo contrario, no sería una comparación válida.
6. Fases de desarrollo recomendadas
Modificaría ligeramente las fases que tienes preparadas para evitar que funciones complejas de interfaz retrasen la validación del motor principal.
00


 
Fundamentos y arquitectura

Workspace de Rust, módulos, interfaces internas, gestión de errores y sistema de diagnóstico.


01


 
Prueba de concepto

Windows Graphics Capture, texturas D3D11, codificación por hardware y emisión RTMP.


02


 
Motor gráfico y doble lienzo

Compositor GPU, escenas básicas, fuentes compartidas, formatos horizontal y vertical.


03


 
Motor de audio

WASAPI, captura por aplicación, mezcla, filtros y sincronización audiovisual.


04


 
Multistreaming

Gestión de codificadores, destinos independientes, reconexión, delay y grabación.


05


 
Interfaz gráfica

Editor visual, paneles, fuentes, escenas, mezclador y configuraciones.


06


 
Paridad funcional con OBS

Transiciones, filtros, modo estudio, atajos, perfiles y Replay Buffer.


07


 
Integración de plataformas

Chat, OAuth, alertas, información del directo y moderación.


08


 
Optimización y estabilidad

Asistente automático, perfiles de hardware, benchmarks y pruebas prolongadas.


09


 
Funciones diferenciadoras

Automatizaciones, cámara virtual, WebSocket, control remoto y plugins.


10


Distribución

Instalador, firma digital, actualizaciones y documentación.



7. Funcionalidades que considero más diferenciadoras
Si tuviera que seleccionar las 15 características que definirían la identidad de tu aplicación, serían las siguientes:
Validación de funcionalidades clave

0 de 15


[ ] Multistreaming nativo sin complementos
[ ] Captura compartida entre múltiples lienzos
[ ] Composición simultánea horizontal y vertical
[ ] Reutilización automática de codificadores
[ ] Resolución, FPS y bitrate independientes por destino
[ ] Matriz visual de audio por plataforma
[ ] Delay dinámico e independiente
[ ] Modo gaming optimizado
[ ] Asistente inteligente de configuración
[ ] Adaptación al hardware y a la conexión
[ ] Chat unificado nativo
[ ] Replay Buffer horizontal y vertical
[ ] Automatizaciones sin programación
[ ] Diagnóstico preciso de cuellos de botella
[ ] Interfaz moderna, modular y liviana
 Copiar checklist

8. Estado del catálogo de requerimientos
604
Requerimientos y pruebas identificadosRequerimientos funcionales

246




Configuraciones

173




Funcionalidades adicionales

82




Requerimientos no funcionales

30




Pruebas comparativas

12




Además de los módulos técnicos, objetivos de rendimiento, perfiles y decisiones de arquitectura.
Consideraría todo lo anterior como nuestro documento de especificación de requerimientos de software (SRS), versión 0.1. Todavía no como una especificación definitiva, porque debemos revisar posibles redundancias, dependencias, prioridades y criterios de aceptación.
