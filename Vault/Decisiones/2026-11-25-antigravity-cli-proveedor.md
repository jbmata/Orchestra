# Decisión: Antigravity CLI (`agy`) como cuarto proveedor

- Fecha: 2026-11-25
- Estado: adoptada (el usuario lo pidió para uso personal: «hazlo como el resto»)
- Procedencia: **Fuente externa** (documentación oficial de Antigravity CLI, FAQ, notas de versión de Gemini Code Assist) / **Comprobado** (tests con un `agy` simulado) / **Supuesto** (formato real de salida, pendiente de capturarlo)

## Contexto
Desde el 2026-06-18, Gemini CLI no atiende cuentas personales (individual, AI Pro, AI Ultra) y remite a Antigravity ([[2026-11-25-gemini-confianza-carpeta]], [[Limitaciones]]). Se informó al usuario de que la FAQ de Antigravity dice que envolver `agy` en aplicaciones de terceros no está soportado con planes de consumo y puede suspender la cuenta. El usuario aclaró que Orchestra es solo para él y pidió integrarlo como los demás proveedores. El riesgo sobre su cuenta lo asume él.

## Decisión
- `AgentKind::Antigravity` (alias `antigravity`, `agy`, `antigravity-cli`) y perfil neutro en el router.
- Crate `crates/agent-antigravity` (`AntigravityAdapter`), registrado en `with_default_backends`:
  - `agy -p <prompt> --output-format stream-json`, `--conversation <id>` para reanudar y `--model`. Solo lectura → `--mode plan`; escritura → `--mode accept-edits`; acceso completo → `--dangerously-skip-permissions`; por defecto, el modo del propio `agy`.
  - stdin cerrado (un informe de terceros indica que `agy` se bloquea con stdin abierto). El prompt va como argumento: `agy.exe` es un ejecutable nativo, sin el problema de los `.cmd`, y hay un límite de 30.000 caracteres.
  - Parser NDJSON con clave `event`: `init` → `SessionStarted`; `step_update` → `TextDelta` o herramientas; `result` → mensaje, uso y fin o error. `authentication required` → `NotAuthenticated`.
  - Una salida 0 **sin** `result` se trata como fallo (problema conocido en Windows: no imprime nada con stdout redirigido, antigravity-cli#76), para no dar por buena una ejecución vacía.
  - Estado de sesión `Unknown`: no hay comando documentado y Orchestra no lee el llavero del sistema.
- GUI: tarjeta **Antigravity**, opción en el selector de proveedor y **Instalar** mediante `Install-Provider.ps1` (instalador oficial `https://antigravity.google/cli/install.ps1`, que verifica SHA-512 e instala en `%LOCALAPPDATA%\agy\bin`). El **Login** abre una consola visible con `agy` en `%LOCALAPPDATA%\Orchestra\agy-login`, porque el inicio de sesión de `agy` es interactivo.

## Por qué (y alternativas descartadas)
- **Descartado: `--input-format stream-json` por stdin.** Un informe de terceros indica que `--print` consume el siguiente argumento como prompt, y no se pudo verificar sin el binario.
- **Descartado: reutilizar el diálogo de inicio de sesión sin consola**, porque necesita la interfaz de terminal de `agy` para elegir Google.
- **Descartado: activarlo solo mediante una casilla**, porque el usuario pidió tratarlo como al resto de proveedores.
- La instalación real no se ejecutó en esta sesión: el clasificador de permisos bloqueó ejecutar el instalador. La ejecuta el usuario con **Instalar**.
