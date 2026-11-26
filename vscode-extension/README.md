# Orchestra para VS Code

Primera entrega local para Windows x64. Reutiliza el motor Rust de Orchestra para detectar las CLI instaladas y ejecutar una tarea en modo solo lectura, con respuesta en directo y botón **Detener**. Los proveedores se instalan e inician sesión mediante sus CLI oficiales.

## Instalar y usar

1. En VS Code, abre **Extensiones → … → Instalar desde VSIX** y selecciona `dist/orchestra-local.vsix` del proyecto Orchestra.
2. Abre una carpeta de proyecto de confianza.
3. Ejecuta **Orchestra: Abrir panel** desde la paleta de comandos.
4. Revisa la detección, escribe una tarea y pulsa **Ejecutar**. Puedes elegir proveedor o dejar selección automática.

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

`ui/` contiene el panel reutilizable, sin importar la API de VS Code. `media/vscode-bridge.js` y `src/extension.ts` lo conectan al editor. Los tipos de `ui/src/protocol.ts` se generan desde `crates/protocol`; no se editan a mano. El servidor `crates/app-server` llama a `crates/runtime` y no duplica su lógica.

## Alcance de esta entrega

Una tarea activa por conexión; timeout de cinco minutos; modo de permisos solo lectura del proveedor, sin garantía uniforme de aislamiento del sistema operativo. El servidor guarda sesiones y memoria en `.orchestra/` del proyecto, pero este panel aún no ofrece reanudar sesiones, ejecutar planes, Ágora ni el mapa. Cerrar el panel cancela la tarea. La aplicación WPF existente sigue disponible.

El paquete usa una compilación de desarrollo del servidor. Compartir el motor no coordina dos aplicaciones abiertas a la vez sobre el mismo proyecto. La integración de cambios entre worktrees y los permisos de escritura quedan pendientes.
