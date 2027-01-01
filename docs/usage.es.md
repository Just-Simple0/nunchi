# Códigos de salida, reintentos y límites de MCP

[English](usage.md) | [한국어](usage.ko.md) | [简体中文](usage.zh-CN.md) | [日本語](usage.ja.md) | Español

## Códigos de salida

En scripts puedes distinguir el resultado por el código de salida. Tanto `nunchi ask --wait` como `nunchi wait` usan los mismos códigos.

| Código de salida | Significado |
|---|---|
| 0 | La tarea se completó |
| 1 | La tarea falló o ocurrió un error (por ejemplo, el demonio no está activo) |
| 2 | Uso incorrecto del comando |
| 3 | La tarea no terminó dentro de `--timeout` (60 segundos por defecto), incluidas las tareas que esperan tu respuesta en la app del asistente |

Si recibes 1 o 3, es posible que la tarea ya haya sido aceptada. Revisa `nunchi status <id-de-tarea>` (o `nunchi history` si no tienes el id) antes de volver a enviarla desde un script.

## Evitar tareas duplicadas
Indica `--idempotency-key` al enviar una tarea para poder reintentar con seguridad. En `send_task` de MCP el campo es `idempotency_key`.

```bash
nunchi ask --wait --idempotency-key trip-0412 echo "hola"
```

- Si vuelves a enviar la misma clave y el mismo texto al mismo asistente, devuelve la tarea existente sin enviar otra. Las tareas fallidas también se devuelven tal cual; usa una clave nueva si de verdad quieres repetirla. Incluso con la ruta desactivada, se devuelve la tarea existente.
- Cuando se devuelve una tarea existente, la CLI lo avisa por stderr y MCP lo indica en `note`. Eso significa que no se envió nada nuevo y estás viendo el estado actual de la tarea anterior.
- Aunque no se pueda confirmar que se guardó la tarea, puede que ya exista. Consulta primero `nunchi history` (en MCP, `get_history`). Si usaste una clave, vuelve a intentarlo con la misma clave y el mismo texto. Si la tarea falló con `not sent`, envíala con una clave nueva.
- Si el demonio se detuvo antes (`the daemon stopped before the agent finished; not re-sent`), pregunta al asistente si ya recibió la tarea antes de reenviarla con una clave nueva.
- Reutilizar una clave con un texto distinto devuelve error y no envía nada.
- Una solicitud rechazada sin llegar a aceptarse (por ejemplo, en una ruta desactivada) no consume la clave; podrás usarla después.
- La clave debe tener entre 1 y 128 caracteres ASCII imprimibles sin espacios. Se lleva por separado para cada asistente y se guarda tal cual en la base de datos local, así que no incluyas contraseñas ni secretos.
- Los códigos de salida coinciden con los de una tarea nueva: con `--wait` reflejan el estado de la tarea devuelta según la tabla anterior; sin `--wait` siempre sale con 0.

## Límites y tiempos de espera por MCP

Los textos largos se recortan al final: hasta 20.000 caracteres para la instrucción, la respuesta y el motivo de fallo de una tarea, y hasta 2.000 caracteres por entrada de `get_history`. Al texto recortado le sigue una línea `[truncated]`. Para ver la respuesta o el motivo de fallo completos, ejecuta `nunchi status <id-de-tarea>` en la terminal; para ver también la instrucción completa, abre el detalle de la tarea en el panel web. `list_approvals` devuelve 20 elementos por defecto (máximo 100), mostrando primero los pendientes. `nunchi approvals` y `nunchi history` tampoco muestran los detalles de las aprobaciones; consúltalos en la app del asistente o en `nunchi web`.

Si el demonio tarda más de 8 segundos por encima del tiempo de espera pedido, la llamada falla con error. Sin embargo, si `send_task` ya aceptó la tarea antes de vencer el plazo, devuelve el id de la tarea con una nota para no reenviarla. Si tampoco recibiste un id, consulta primero `get_history` y sigue los pasos anteriores para reintentar. Si aparece `restart the daemon` tras recompilar, reinicia el demonio con la misma compilación.
