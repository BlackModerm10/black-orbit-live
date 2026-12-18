# Control remoto (EXT-03, EXT-04, EXT-06, SEG-05)

Black Orbit Live puede controlarse desde fuera (Stream Deck, bots, scripts o el móvil) con un servidor
WebSocket propio. Está **apagado por defecto**: se enciende en *Ajustes › Control remoto*.

## Ajustes

- **Puerto**: 4466 por defecto.
- **Contraseña**: obligatoria. Se genera al encenderlo (12 letras y números), se puede ver, copiar y
  regenerar, y se guarda cifrada con DPAPI en `secrets/control-remoto.bin`, como las claves de emisión.
  Al regenerarla se cierran las conexiones abiertas.
- **Permitir desde la red local**: por defecto solo escucha en `127.0.0.1` (este PC). Con la casilla
  escucha en `0.0.0.0`, y cualquier aparato de la red puede intentar entrar; solo lo frena la contraseña.
  El tráfico no va cifrado (no hay TLS): la contraseña no viaja nunca, pero los comandos y el estado sí se
  ven en la red. Úsalo solo en redes de confianza.

## Conexión y autenticación

1. Conecta a `ws://<ip>:<puerto>/` (cualquier ruta vale para el WebSocket).
2. El servidor manda un reto: `{"reto":"<32 caracteres hexadecimales>"}`.
3. Responde con `{"auth":"<sha256(contraseña + reto) en hexadecimal, minúsculas>"}`.
   La contraseña y el reto se concatenan como texto UTF-8, sin separador.
4. El servidor responde `{"ok":true}`, o `{"error":"contraseña incorrecta"}` y cierra.

Hay 10 s para autenticarse. Tras **5 fallos** desde una IP, esa IP queda bloqueada **60 s**: recibe
`{"error":"demasiados intentos fallidos: espera 60 s"}` y se cierra la conexión sin reto.

Ejemplo de respuesta en JavaScript (en Node o en una página servida por https/localhost):

```js
const hex = b => [...new Uint8Array(b)].map(x => x.toString(16).padStart(2, "0")).join("");
const auth = hex(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(password + reto)));
ws.send(JSON.stringify({ auth }));
```

## Mensajes (tras autenticarse)

| Envía | Recibe |
| --- | --- |
| `{"cmd":"escena principal"}` | `{"ok":true}` o `{"error":"…"}` |
| `{"get":"estado"}` | `{"estado":{…}}` |

`ok` significa que el comando está permitido, bien escrito y que el motor lo recibió; lo que pase al
aplicarlo (por ejemplo, un destino que no conecta) sale en el log de la app.

### Comandos permitidos

Los mismos comandos de texto que la consola, pero solo estos:

| Comando | Qué hace |
| --- | --- |
| `escena <nombre>` | Cambia de escena (la escena tiene que existir) |
| `iniciar <destino\|todo>` · `parar <destino\|todo>` | Emitir o grabar con un destino |
| `silenciar <fuente>` · `mute <fuente>` · `unmute <fuente>` | Silencio de una fuente de audio |
| `vol <fuente> <0-200>` · `maestro <0-200>` | Volumen |
| `guardar` | Guarda el replay |
| `pausar` · `reanudar` · `marcador [texto]` | Grabación |
| `transicion <ms\|fundido\|deslizar\|barrido>` | Transición entre escenas |
| `vista-previa si\|no` | Vista previa de la app |
| `deshacer` · `rehacer` | Historial |

Todo lo demás se rechaza. En particular `destino-*` (crean destinos o tocan claves y direcciones de
emisión) y `salir` (cierra la app), y también `auto` y `atajo`, que podrían colar cualquier otro comando.
No se admiten saltos de línea dentro de un comando.

### Estado

```json
{"estado": {
  "escenas": ["principal", "pausa"],
  "escena": "principal",
  "destinos": [{"id": "twitch", "emision": true, "en_directo": false, "estado": "parado", "incluido": true}],
  "audio": [{"id": "mic", "volumen": 100, "silenciado": false}],
  "en_directo": false, "grabando": false, "replay": true,
  "fps": 60, "cpu": 12, "cpu_app": 8.5, "gpu": 30, "gpu_codificador": 12
}}
```

- `destinos[].estado`: `emitiendo`, `grabando`, `parado` o `sin clave`.
- `destinos[].incluido`: lo incluye «Iniciar transmisión» (encendido en el panel Destinos y con clave).
- `emision`: `true` para emisiones, `false` para grabaciones y replay.
- `cpu` es la del equipo en %; `cpu_app`, la de la app en % de un núcleo; `gpu` y `gpu_codificador`
  pueden ser `null`.
- **Nunca** lleva URLs, claves ni servidores de emisión.

### Eventos

El servidor los empuja cuando cambian (se comprueba cada 250 ms):

```json
{"evento": "escena", "escena": "pausa"}
{"evento": "emision", "en_directo": true}
{"evento": "grabacion", "grabando": true}
```

## Límites

- Mensajes de hasta 16 KiB (si no, se cierra con 1009), solo texto y sin fragmentar.
- Como mucho 8 conexiones a la vez.

## Desde el móvil (EXT-06)

El mismo servidor sirve en `http://<ip>:<puerto>/` una página con botones de escenas, iniciar y parar la
transmisión y la grabación, silenciar fuentes y guardar el replay. Solo sirve desde el móvil con
«Permitir desde la red local»; *Ajustes › Control remoto* muestra la dirección con la IP del PC.
