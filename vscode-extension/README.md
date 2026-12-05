# Orchestra para VS Code

Extensión local para Windows x64 que reutiliza el motor Rust de Orchestra (`orchestra-server`) mediante un panel unificado de chat (`Chat` | `Multiagente` | `Ágora`), selector de modelo y razonamiento (`Bajo`, `Medio`, `Alto`, `Máx`), rueda de configuración (⚙), deliberación **Ágora** en solo lectura con síntesis directa y grafo SVG interactivo de hilos y nodos con aplicación controlada de worktrees. Los proveedores se instalan e inician sesión mediante sus CLI oficiales sin API keys.

## Instalar y usar

1. En VS Code, abre **Extensiones → … → Instalar desde VSIX** y selecciona `dist/orchestra-local.vsix` del proyecto Orchestra.
2. Abre una carpeta de proyecto de confianza.
3. Haz clic en el **logo de Orchestra** en la barra de actividades (izquierda) para abrir el panel directamente en la barra lateral, o pulsa el icono superior **Abrir panel en pestaña** (`Ctrl+Shift+P` → **Orchestra: Abrir panel en pestaña**).
4. Elige modo (**Chat**, **Multiagente** o **Ágora**), selecciona proveedor/modelo y nivel de razonamiento en el compositor inferior, ajusta permisos/worktrees/rondas en la rueda de configuración (⚙) y pulsa el botón-icono **↑** (o `Enter`). Durante una ejecución, el mismo botón cambia a **■** para detener.

El servidor viene incluido. **Orchestra: Server Path** permite usar otro binario mediante una ruta absoluta. No se inicia desde proyectos sin confianza ni desde carpetas virtuales. Con WSL/SSH, el servidor y las CLI deben existir en el host del proyecto; este paquete solo contiene el ejecutable de Windows x64.

## Desarrollo

Desde `vscode-extension/`:

```powershell
npm ci --ignore-scripts
npm run generate
npm run prepare-server
npm test
npm run package
```

Abre esta carpeta en VS Code y pulsa F5 para probar la extensión. Después ejecuta **Orchestra: Abrir panel** en la ventana de desarrollo.

`ui/` contiene el panel reutilizable, sin importar la API de VS Code ni frameworks web externos. `media/vscode-bridge.js` y `src/extension.ts` lo conectan al editor. Los tipos de `ui/src/protocol.ts` se generan desde `crates/protocol`; no se editan a mano. El servidor `crates/app-server` llama a `crates/runtime` y no duplica su lógica.

## Alcance de esta entrega

Una ejecución activa por conexión; permisos `read-only` (por defecto) o `workspace-write` (nunca `full-access`; **Ágora** siempre fuerza `read-only`). En **Chat**, el panel mantiene `session_id` automáticamente entre turnos; en **Multiagente**, renderiza el DAG de hilos y nodos en SVG con inspección por nodo y aplicación controlada al repositorio (`worktrees/apply`). Cerrar el panel cancela la ejecución en curso. La aplicación WPF existente sigue disponible.

El paquete usa una compilación de desarrollo del servidor. Compartir el motor no coordina dos aplicaciones abiertas a la vez sobre el mismo proyecto.
