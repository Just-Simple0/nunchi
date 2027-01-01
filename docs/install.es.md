# Instalar, actualizar y desinstalar

[English](install.md) | [한국어](install.ko.md) | [简体中文](install.zh-CN.md) | [日本語](install.ja.md) | Español

El comando básico de instalación está en el [README](../README.es.md#instalación).

## Opciones

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.3 NUNCHI_INSTALL_DIR="$HOME/bin" sh
```

## Qué verifica y qué no

El script cancela la instalación si el SHA-256 del archivo descargado no coincide con `SHA256SUMS` de la misma publicación. Eso detecta archivos dañados en tránsito, pero no una publicación comprometida en la que se hayan reemplazado ambos archivos, y tampoco verifica el propio script de instalación. Los archivos bajados con `curl` no llevan la marca de cuarentena de macOS, así que el sistema omite su comprobación inicial. Por eso importan la suma de verificación y la comprobación de procedencia que se explica a continuación.

Si quieres comprobar que el archivo salió del flujo de publicación de este repositorio, descárgalo y verifícalo con [GitHub CLI](https://cli.github.com) en lugar del script y descomprímelo manualmente. Necesitas iniciar sesión en GitHub: la primera vez, ejecuta `gh auth login`. En la última línea, cambia `v0.3.3` por la versión que descargaste. Si lo bajas con el navegador, macOS puede bloquear el binario sin firma. En Mac con Intel, cambia `aarch64` por `x86_64`.

```bash
gh release download --repo Just-Simple0/nunchi --pattern nunchi-aarch64-apple-darwin.tar.gz
gh attestation verify nunchi-aarch64-apple-darwin.tar.gz --repo Just-Simple0/nunchi \
  --signer-workflow Just-Simple0/nunchi/.github/workflows/release.yml \
  --source-ref refs/tags/v0.3.3
```

Esta verificación no garantiza que el código sea seguro. Solo confirma dónde y desde qué commit se compiló el binario.

## Actualizar

Comprueba qué versión tienes con `nunchi --version` y sigue la parte que corresponda. Las dos terminan en "Instalar la versión nueva".

### Si vienes de 0.2.0 o anterior

Desde 0.3.0, la base de datos del historial se actualiza la primera vez que arranca el daemon, y a partir de entonces las versiones anteriores a 0.3.0 ya no pueden abrirla. Deja que terminen las tareas en curso y haz antes una copia de seguridad:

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

Si no aparece `backup ok`, detente y no actualices. Nunca sobrescribe una copia anterior. Si `ledger-before-0.3.0.db` ya existe, consérvalo: una vez que 0.3.0 o una versión más nueva ha arrancado, es tu única forma de volver atrás. Haz una copia nueva solo si ni 0.3.0 ni una versión más nueva ha arrancado todavía: mueve el archivo anterior a un lugar seguro y vuelve a ejecutar los comandos.

Para volver a la versión que tenías, sigue la [lista de publicación](release-checklist.md#예전-버전으로-되돌리기) (en coreano). Si un paso no sale como está escrito, no arranques nada y sigue allí la parte [para abandonar](release-checklist.md#그만두기). En resumen:

1. Anota qué URL públicas están abiertas y ciérralas; luego detén el daemon y los servidores (con inicio automático, ejecuta `nunchi service uninstall`).
2. En tu carpeta de datos, ejecuta `sqlite3 'file:ledger-before-0.3.0.db?immutable=1' 'PRAGMA integrity_check; PRAGMA user_version'`. Continúa solo si muestra `ok` y después `7`, el número de 0.2.0 (el de 0.1.0 es menor), y si `ls -l` muestra la fecha que esperas.
3. Saca `ledger.db`, `ledger.db-wal` y `ledger.db-shm` de la carpeta, copia la copia de seguridad como `ledger.db`, instala con `NUNCHI_VERSION` la versión que tenías y arráncala como lo hacías antes.
4. Comprueba `nunchi --version` y `nunchi ask --wait echo "hola"`, y quita de tus asistentes las instrucciones sobre peticiones. Después vuelve a abrir solo las URL públicas que estaban abiertas y prueba con una tarea inofensiva.

Se pierde todo lo registrado después de la copia, y las tareas de inbox que estaban sin terminar pueden entregarse otra vez.

### Si vienes de 0.3.0 o 0.3.1

Tu historial ya está en el formato que usa 0.3.3 (esquema 8 del registro), así que no hace falta una copia de seguridad. No ejecutes el comando de copia de arriba: rechaza este registro a propósito. Instala directamente la versión nueva.

Para volver atrás, instala de nuevo la versión que tenías y reinicia igual que después de actualizar. El comando de abajo es para 0.3.1; si tenías 0.3.0, pon ese número. Deja el registro donde está. Si instalaste en otra carpeta, indícala aquí también con `NUNCHI_INSTALL_DIR`.

```bash
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | NUNCHI_VERSION=0.3.1 sh
```

### Instalar la versión nueva

**Si usas la ruta oficial de Dots y vienes de 0.3.1 o anterior,** vuelve a crear una vez el entorno de Python del puente. Después de ejecutar el comando de instalación, haz los pasos 1 a 3 de «이미 있는 가상환경 다시 만들기» en la [sección 3 de dots.md](providers/dots.md) (en coreano), reinicia como se explica abajo y termina con el resto del paso 4 y el paso 5. El puente ya está en marcha, así que omite el inicio del paso 4. Si reinicias antes, es posible que nunchi no inicie el puente porque tiene versiones que no hemos probado. En ese caso te lo dice.

Ejecuta de nuevo el comando de instalación. Reiniciar el daemon hace fallar las tareas en curso, excepto las que están en los inboxes oficiales de Pickle y Duet, así que deja que terminen antes. Si tu versión instalada es más reciente que la última publicación, el script no la reemplaza y te avisa. Para bajar de versión de todos modos, define `NUNCHI_VERSION`. Ten en cuenta que una versión anterior puede no abrir el historial escrito por una más nueva. Tras actualizar, reinicia cualquier demonio, servidor o cliente MCP iniciado en terminal. Si usas inicio automático con launchd, vuelve a ejecutar `nunchi service install <asistentes>` con todos los asistentes que usan una ruta oficial para cambiar al nuevo binario.

## Desinstalar

Si usas inicio automático, cierra primero las URLs públicas y ejecuta `nunchi service uninstall` (con el mismo `NUNCHI_HOME` si definiste uno). Después ejecuta:

```sh
curl -fsSL https://raw.githubusercontent.com/Just-Simple0/nunchi/main/install.sh | sh -s -- --uninstall
```

Esto borra el binario y el bloque de `PATH` que añadió el script. Si hay otros archivos en la carpeta de instalación, el bloque se conserva y el script explica cómo borrarlo. Si instalaste en otra carpeta, indícala con `NUNCHI_INSTALL_DIR` antes de `sh`. Tu configuración, el historial (`~/.nunchi`) y las credenciales en Keychain se conservan.
