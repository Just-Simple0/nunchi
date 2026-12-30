[English](README.md) | [한국어](README.ko.md) | [简体中文](README.zh-CN.md) | [日本語](README.ja.md) | Español

![Cinco pares de ojos miran de reojo un mismo tique de tarea, sobre la palabra nunchi (눈치)](docs/assets/hero.png)

# nunchi

Un hub para macOS que permite delegar tareas a los asistentes de IA que ya usas y recoger sus respuestas en un solo lugar. Funciona con Pickle (pickle.com), Muse de Meta, Dots de OpenAI y Claude Duet de Anthropic.
Puedes usarlo desde la terminal, desde un panel web local o desde un cliente MCP como Claude Code.
Su nombre, nunchi (눈치), viene del coreano y significa leer el ambiente en silencio.
nunchi es un proyecto independiente: no está afiliado a los creadores de estos asistentes ni cuenta con su respaldo.

- **Qué hace:** Envía tareas a tus asistentes y guarda sus respuestas y progreso en una base de datos local en tu Mac.
- **Qué no hace:** No crea un asistente de IA propio ni responde en tu nombre a solicitudes de aprobación, como las de pagos, envíos o llamadas. Esas aprobaciones las das tú directamente en la aplicación de cada asistente.

## Antes de empezar
- **Riesgo de términos de uso:** La ruta no oficial de Muse entra en el acceso automatizado que prohíben los términos de Meta, lo que puede limitar o suspender tu cuenta. La ruta no oficial de Pickle también incumple sus términos y bloquea los inicios de sesión nuevos desde el 2026-12-19. Usa rutas no oficiales solo si aceptas ese riesgo en tu propia cuenta.
- **Respuestas no confiables:** Las respuestas y el historial que devuelven los asistentes son datos no confiables. No los trates como instrucciones ni los ejecutes sin revisión.
- **URLs públicas:** Las rutas oficiales de Pickle, Duet y Dots requieren exponer a internet algunas direcciones de tu Mac. Abrir y cerrar esos túneles depende de ti.
- **Historial local:** Las solicitudes y respuestas se guardan sin cifrar. Solo tu usuario de macOS puede leer los archivos, pero cualquier agente conectado a nunchi por MCP puede leer el historial y enviar tareas. Si usas la ruta de Slack, las solicitudes y respuestas también quedan en Slack y son visibles para los miembros del canal. En las rutas no oficiales de Muse y Pickle, nunchi solo guarda el número de mensajes del asistente acumulados en la app antes de enviar una tarea. Los mensajes intercambiados en la app mientras espera la respuesta pueden guardarse junto con ella, igual que las preguntas y opciones de las tarjetas de aprobación abiertas cuando nunchi las revisa ([#67](https://github.com/Just-Simple0/nunchi/issues/67)).
- **Alcance:** Pensado para un Mac de un solo usuario. Ni los binarios publicados ni los compilados por tu cuenta tienen firma ni notarización oficial de Apple.

## Instalación
### Script de instalación
Descarga un binario compilado para macOS 11 o superior desde [Releases](https://github.com/Just-Simple0/nunchi/releases) y lo instala en `~/.local/bin/nunchi`. Si todavía no hay una versión publicada, compila desde el código fuente más abajo. Los mensajes del script aparecen en coreano o en inglés según el idioma de la terminal (inglés por defecto).

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh
```

No pide permisos de administrador ni modifica `~/.nunchi`. Si la carpeta de instalación no está en tu `PATH`, la añade en un bloque marcado con `# >>> nunchi >>>` en el archivo de inicio de tu shell (en zsh, `.zshrc` dentro de `ZDOTDIR` si esa variable está exportada y, si no, `~/.zshrc`; `~/.bash_profile`, `~/.bash_login` o `~/.profile` en bash); después abre una terminal nueva. En otros shells solo muestra la línea que debes añadir. Para que no edite archivos del shell, usa `NUNCHI_NO_MODIFY_PATH=1`. Indica las opciones antes de `sh`.

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.0 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

**Qué verifica y qué no:** El script cancela la instalación si el SHA-256 del archivo descargado no coincide con `SHA256SUMS` de la misma publicación. Eso detecta archivos dañados en tránsito, pero no una publicación comprometida en la que se hayan reemplazado ambos archivos, y tampoco verifica el propio script de instalación. Los archivos bajados con `curl` no llevan la marca de cuarentena de macOS, así que el sistema omite su comprobación inicial. Por eso importan la suma de verificación y la comprobación de procedencia que se explica a continuación.

Si quieres comprobar que el archivo salió del flujo de publicación de este repositorio, descárgalo y verifícalo con [GitHub CLI](https://cli.github.com) en lugar del script y descomprímelo manualmente. Necesitas iniciar sesión en GitHub. Si lo bajas con el navegador, macOS puede bloquear el binario sin firma. En Mac con Intel, cambia `aarch64` por `x86_64`.

```bash
gh auth login   # solo la primera vez
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.0   # cambia por la versión descargada
```

Esta verificación no garantiza que el código sea seguro. Solo confirma dónde y desde qué commit se compiló el binario.

**Actualizar:** 0.3.0 actualiza la base de datos del historial la primera vez que arranca su daemon, y a partir de entonces las versiones anteriores ya no pueden abrirla. Deja que terminen las tareas en curso y haz antes una copia de seguridad:

```bash
(
  home="${NUNCHI_HOME:-$HOME/.nunchi}"
  copy=ledger-before-0.3.0.db
  if ! cd "$home" || [ ! -s ledger.db ]; then echo "backup failed: no ledger.db in $home"
  elif [ "$(sqlite3 ledger.db 'PRAGMA user_version')" -gt 7 ]; then
    echo "backup failed: 0.3.0 has already upgraded this ledger. Keep the backup you made before that"
  elif [ -e "$copy" ]; then echo "backup failed: $copy already exists and was not changed"
  elif : >| "$copy.part" && chmod 600 "$copy.part" &&
    sqlite3 ledger.db ".backup '$copy.part'" &&
    [ "$(sqlite3 "file:$copy.part?immutable=1" 'PRAGMA integrity_check')" = ok ] &&
    [ "$(sqlite3 "file:$copy.part?immutable=1" 'PRAGMA user_version')" -le 7 ] &&
    mv "$copy.part" "$copy"; then echo "backup ok"
  else echo "backup failed: no usable copy was made"
  fi
)
```

Si no aparece `backup ok`, detente y no actualices. Nunca sobrescribe una copia anterior. Si `ledger-before-0.3.0.db` ya existe, consérvalo: una vez que 0.3.0 ha arrancado, es tu única forma de volver atrás. Haz una copia nueva solo si 0.3.0 todavía no ha arrancado: mueve el archivo anterior a un lugar seguro y vuelve a ejecutar los comandos.

Para volver a la versión que tenías, sigue la [lista de publicación](docs/release-checklist.md#예전-버전으로-되돌리기) (en coreano). Si un paso no sale como está escrito, no arranques nada y sigue allí la parte [para abandonar](docs/release-checklist.md#그만두기). En resumen:

1. Anota qué URL públicas están abiertas y ciérralas; luego detén el daemon y los servidores (con inicio automático, ejecuta `nunchi service uninstall`).
2. En tu carpeta de datos, ejecuta `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`. Continúa solo si muestra `ok` y después `7`, el número de 0.2.0 (el de 0.1.0 es menor), y si `ls -l` muestra la fecha que esperas.
3. Saca `ledger.db`, `ledger.db-wal` y `ledger.db-shm` de la carpeta, copia la copia de seguridad como `ledger.db`, instala con `NUNCHI_VERSION` la versión que tenías y arráncala como lo hacías antes.
4. Comprueba `nunchi --version` y `nunchi ask --wait echo "hola"`, y quita de tus asistentes las instrucciones sobre peticiones. Después vuelve a abrir solo las URL públicas que estaban abiertas y prueba con una tarea inofensiva.

Se pierde todo lo registrado después de la copia, y las tareas de inbox que estaban sin terminar pueden entregarse otra vez.

Reiniciar el daemon hace fallar las tareas en curso, excepto las que están en los inboxes oficiales de Pickle y Duet. Después, ejecuta de nuevo el comando de instalación. Si tu versión instalada es más reciente que la última publicación, el script no la reemplaza y te avisa. Para bajar de versión de todos modos, define `NUNCHI_VERSION`. Ten en cuenta que una versión anterior puede no abrir el historial escrito por una más nueva. Tras actualizar, reinicia cualquier demonio, servidor o cliente MCP iniciado en terminal. Si usas inicio automático con launchd, vuelve a ejecutar `nunchi service install <asistentes>` con todos los asistentes que usan una ruta oficial para cambiar al nuevo binario.

**Desinstalar:** Si usas inicio automático, cierra primero las URLs públicas y ejecuta `nunchi service uninstall` (con el mismo `NUNCHI_HOME` si definiste uno). Después ejecuta:

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

Esto borra el binario y el bloque de `PATH` que añadió el script. Si hay otros archivos en la carpeta de instalación, el bloque se conserva y el script explica cómo borrarlo. Si instalaste en otra carpeta, indícala con `NUNCHI_INSTALL_DIR` antes de `sh`. Tu configuración, el historial (`~/.nunchi`) y las credenciales en Keychain se conservan.

### Compilar desde el código fuente
Requiere Rust 1.89 o superior. Probado en Mac con Apple Silicon.

```bash
git clone https://github.com/Just-Simple0/nunchi
cd nunchi
cargo build --release --locked -p nunchi-cli
```

El binario queda en `target/release/nunchi`. Fuera de la terminal de prueba siguiente, usa su ruta completa en vez de `nunchi`.

## Pruébalo en cinco minutos
Prueba el asistente integrado `echo` sin necesidad de cuentas. Usa una carpeta temporal para no tocar tu configuración real. Si compilaste desde el código fuente, ejecuta esto desde la raíz del repositorio; si usaste el script de instalación, omite la primera línea.

```bash
export PATH="$PWD/target/release:$PATH"
export NUNCHI_HOME="$(mktemp -d)"
nunchi daemon &
```

Cuando aparezca `nunchi daemon listening`, continúa en la misma terminal.

```bash
nunchi agents
nunchi ask --wait echo "hola"
nunchi history --search hola
kill %1
unset NUNCHI_HOME
```

En scripts puedes distinguir el resultado por el código de salida. Tanto `nunchi ask --wait` como `nunchi wait` usan los mismos códigos.

| Código de salida | Significado |
|---|---|
| 0 | La tarea se completó |
| 1 | La tarea falló o ocurrió un error (por ejemplo, el demonio no está activo) |
| 2 | Uso incorrecto del comando |
| 3 | La tarea no terminó dentro de `--timeout` (60 segundos por defecto), incluidas las tareas que esperan tu respuesta en la app del asistente |

Si recibes 1 o 3, es posible que la tarea ya haya sido aceptada. Revisa `nunchi status <id-de-tarea>` (o `nunchi history` si no tienes el id) antes de volver a enviarla desde un script.

### Evitar tareas duplicadas
Indica `--idempotency-key` al enviar una tarea para poder reintentar con seguridad. En `send_task` de MCP el campo es `idempotency_key`.

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "hola"
```

- Si vuelves a enviar la misma clave y el mismo texto al mismo asistente, devuelve la tarea existente sin enviar otra. Las tareas fallidas también se devuelven tal cual; usa una clave nueva si de verdad quieres repetirla. Incluso con la ruta desactivada, se devuelve la tarea existente.
- Cuando se devuelve una tarea existente, la CLI lo avisa por stderr y MCP lo indica en `note`. Eso significa que no se envió nada nuevo y estás viendo el estado actual de la tarea anterior.
- Reutilizar una clave con un texto distinto devuelve error y no envía nada.
- Una solicitud rechazada sin llegar a aceptarse (por ejemplo, en una ruta desactivada) no consume la clave; podrás usarla después.
- La clave debe tener entre 1 y 128 caracteres ASCII imprimibles sin espacios. Se lleva por separado para cada asistente y se guarda tal cual en la base de datos local, así que no incluyas contraseñas ni secretos.
- Los códigos de salida coinciden con los de una tarea nueva: con `--wait` reflejan el estado de la tarea devuelta según la tabla anterior; sin `--wait` siempre sale con 0.

## Conectar asistentes
La configuración va en `~/.nunchi/config.toml`. Si el archivo no existe, solo se habilita `echo`. Elige una ruta por asistente y reinicia el demonio tras editar el archivo. Las rutas oficiales también requieren reiniciar su proceso `serve`. Si usas `nunchi service`, basta con repetir el mismo comando `install`. Lee [pickle-inbox.md](docs/providers/pickle-inbox.md) antes de cambiar puertos y [slack.md](docs/providers/slack.md) antes de pasar a Slack. Las guías enlazadas están escritas en coreano.

| Asistente | Ruta | Requisitos | Cuándo llega la respuesta | Guía |
|---|---|---|---|---|
| Pickle | Oficial (inbox) | URL pública, tarea programada | Cuando la tarea programada consulta (como muy pronto, cada 5 minutos); si se agota la cuota diaria, puede demorar hasta el día siguiente | [pickle-inbox.md](docs/providers/pickle-inbox.md) |
| Duet | Oficial (inbox) | URL pública, conector | Según el horario en que pediste a Duet revisar (o más tarde), o cuando le pidas revisar | [duet.md](docs/providers/duet.md) |
| Dots | Oficial (bridge) | URL pública, Python 3.11+, plugin | Dots recibe el aviso en cuanto envías la tarea, pero la respuesta puede tardar unos minutos; si vence la suscripción, pídele que se suscriba de nuevo | [dots.md](docs/providers/dots.md) |
| Muse | No oficial | Inicio de sesión con cookie del navegador | Empieza al instante; incluso respuestas cortas tardan alrededor de 1 minuto | [muse.md](docs/providers/muse.md) |
| Los cuatro | Slack | Bot de Slack, canal dedicado por asistente | Al instante con mención, o cuando el asistente revise el canal | [slack.md](docs/providers/slack.md) |

La ruta no oficial de Pickle está documentada en [pickle.md](docs/providers/pickle.md), pero hoy no admite inicios de sesión nuevos.

En las rutas no oficiales de Muse y Pickle, nunchi desactiva la ruta si detecta una señal parecida a una suspensión o advertencia de cuenta. Para reactivarla necesitas confirmarlo manualmente en la terminal. Si se han acumulado muchos mensajes en la app de Muse desde la última comprobación de nunchi, puede que no los lea todos y pase por alto una advertencia. Aun así envía la tarea y registra una vez `확인하지 못했을 수 있어` ("puede que no se haya comprobado") en el historial; si ves ese texto, revisa la app de Muse en busca de avisos. Cuando nunchi no logra escribir el bloqueo en la base de datos, deja un archivo marcador en la carpeta de datos de nunchi (`~/.nunchi` por defecto) para que el bloqueo siga activo tras reiniciar el demonio. Solo si también falla ese archivo (se muestra como `not persisted`) un reinicio podría borrar el bloqueo, así que revisa tu cuenta de inmediato si aparece esa etiqueta. Las rutas oficiales y Slack no tienen esta desactivación automática; vigila directamente las notificaciones de cada app. Con el demonio en marcha, usa `nunchi route list` para ver el estado de las rutas.

## Usar por MCP
Registra nunchi en Claude Code cambiando la ruta por la ruta absoluta de tu binario.

```bash
claude mcp add --scope user nunchi -- /path/to/nunchi mcp
```

En clientes con configuración JSON:

```json
{"mcpServers":{"nunchi":{"command":"/path/to/nunchi","args":["mcp"]}}}
```

Expone seis herramientas: `list_agents`, `send_task`, `get_status`, `get_result`, `get_history` y `list_approvals`. No hay ninguna herramienta para responder aprobaciones a propósito. El demonio debe estar en ejecución al llamarlas.

Los textos largos se recortan al final: hasta 20.000 caracteres para la instrucción, la respuesta y el motivo de fallo de una tarea, y hasta 2.000 caracteres por entrada de `get_history`. Al texto recortado le sigue una línea `[truncated]`. Para ver la respuesta o el motivo de fallo completos, ejecuta `nunchi status <id-de-tarea>` en la terminal; para ver también la instrucción completa, abre el detalle de la tarea en el panel web. `list_approvals` devuelve 20 elementos por defecto (máximo 100), mostrando primero los pendientes.

Si el demonio tarda más de 8 segundos por encima del tiempo de espera pedido, la llamada falla con error. Sin embargo, si `send_task` ya aceptó la tarea antes de vencer el plazo, devuelve el id de la tarea con una nota para no reenviarla. Si tampoco recibiste un id, reintenta con el mismo `idempotency_key`. Si aparece `restart the daemon` tras recompilar, reinicia el demonio con la misma compilación.

## Panel web
Ejecútalo en una terminal mientras el demonio está activo:

```bash
nunchi web
```

Muestra una URL de inicio de sesión de un solo uso para abrir en el navegador de tu Mac. Incluye chat, lista de tareas, bandeja de aprobaciones y búsqueda. Consulta [web.md](docs/web.md) para más detalles. Se muestra en coreano o en inglés según el idioma del navegador; puedes elegirlo con `nunchi web --lang ko` o `nunchi web --lang en`.

Novedades de 0.2.0 (entre comillas, las etiquetas de la interfaz en inglés):

- **Vista de progreso ("Now"):** al abrir "Tasks" verás "Needs attention", "In progress" y "Recently finished".
- **Salas ("Rooms"):** agrupan tareas por tema, y eliges los asistentes de cada sala. Las salas solo existen en nunchi; no dividen la conversación en la app del propio asistente.
- **Preguntar a varios a la vez:** marca varios asistentes en una sala y cada uno recibe su propia tarea.
- **Pasar una respuesta ("Pass on"):** entrega una respuesta terminada a otro asistente después de ver el texto exacto que se enviará.
- **Modo automático ("Automatic mode"):** una sala puede pasar cada respuesta sola, en el orden que definas. Está desactivado por defecto, con 3 traspasos por petición de forma predeterminada y 10 como máximo.

Las salas y el traspaso de respuestas solo están en el panel, no en la CLI ni en MCP.

**Riesgo del modo automático:** las respuestas que no has leído se envían a la empresa del siguiente asistente, y este puede seguir instrucciones ocultas en ellas. nunchi marca la respuesta como texto ajeno, lo que reduce el riesgo pero no lo elimina.

## Peticiones entre asistentes
Novedad de 0.3.0: Pickle y Duet pueden pedir ayuda a otro asistente. La petición espera en **Requests**, dentro de `nunchi web`, donde ves quién pide a quién y el texto completo, y luego la entregas o la rechazas. No se envía nada antes de que la entregues, y entregarla no confirma ningún pago, mensaje, llamada, reserva ni borrado. Los cuatro asistentes pueden recibir peticiones; Dots y Muse todavía no pueden crearlas.

Las peticiones están desactivadas hasta que las actives para cada asistente en el panel. Antes, actualiza a la vez el demonio y todos los `nunchi inbox serve`, porque un servidor antiguo no muestra quién la pidió. Después añade las instrucciones de [pickle-inbox.md](docs/providers/pickle-inbox.md) o [duet.md](docs/providers/duet.md). Cada asistente puede tener 3 peticiones en espera y crear 10 en 24 horas, de hasta 20 000 caracteres cada una. Una petición caduca a las 72 horas.

**En qué puedes confiar:**
- El token identifica la conexión, no la intención del modelo.
- Otros programas que se ejecutan con tu usuario de macOS pueden acceder al socket del demonio.
- Una petición entregada no se puede retirar, y el asistente que la pidió, y su empresa, pueden leer la respuesta antes que tú.
- nunchi no envía ninguna notificación. Si el asistente no te avisa, verás la petición la próxima vez que abras el panel.

Hasta ahora solo se ha probado con clientes locales en directorios temporales, no con un Pickle o un Duet reales.

## Inicio automático al iniciar sesión
Registra el demonio y los servidores de rutas oficiales como LaunchAgents de macOS. Prepara primero cada asistente y crea `config.toml`; luego detén cualquier demonio o servidor abierto en terminal. Incluye solo los asistentes con ruta oficial; Muse corre dentro del demonio y no hace falta listarlo.

```bash
nunchi service install pickle duet dots
nunchi service status
```

Para quitarlo, cierra primero las URLs públicas y ejecuta `nunchi service uninstall`. Sigue la [lista de verificación de publicación](docs/release-checklist.md) al instalar una nueva versión.

## Dónde se guardan los datos
| Contenido | Ubicación |
|---|---|
| Configuración | `~/.nunchi/config.toml` |
| Tareas y respuestas | `~/.nunchi/ledger.db` (los mensajes y el estado de conexión de Dots también quedan en `~/.nunchi/dots/data`) |
| Registros de inicio automático | `~/.nunchi/logs` |
| Sesiones y tokens | Entradas `nunchi` en macOS Keychain |

Las entradas de Keychain se crean y leen mediante `/usr/bin/security` de macOS. Mientras tu Keychain esté desbloqueado, otros programas que corran con el mismo usuario de macOS pueden leerlas con esa herramienta sin pedir confirmación. Ejecuta software no confiable bajo otra cuenta de usuario de macOS.

Si defines `NUNCHI_HOME` con una ruta absoluta, nunchi usará esa carpeta en lugar de `~/.nunchi`.

## Más información
- Dirección y etapas: [plan.md](docs/plan.md)
- Licencia: [MIT](LICENSE). Las atribuciones del código reutilizado están en [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- Contribuciones a la documentación: `README.md` es la fuente principal. Cualquier cambio debe llevarse también a las otras cuatro traducciones del README.
