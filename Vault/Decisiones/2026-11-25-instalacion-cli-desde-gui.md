# Decisión: Instalación asistida de CLI desde la GUI Windows

- Fecha: 2026-11-25
- Estado: adoptada (el usuario pidió implementar la instalación desde Orchestra); la parte de Gemini (npm y Node.js por WinGet), sustituida por [[2026-11-25-gemini-fuera-de-la-app]]
- Procedencia: **Comprobado** con procesos simulados / **Fuente externa** para los métodos oficiales; descargas e instalaciones reales pendientes de validar.

## Decisión y motivo

El botón de cada proveedor pasa a **Instalar** cuando el diagnóstico no encuentra la CLI. La instalación reutiliza el proceso cancelable, el Job Object y el Registro de la GUI; no añade dependencias Rust ni otro motor de ejecución.

`desktop/Install-Provider.ps1` se distribuye junto al ejecutable. Acepta únicamente `codex`, `claude` o `gemini`. Usa los instaladores nativos oficiales para Codex/Claude y el paquete `@google/gemini-cli` del registro npm oficial para Gemini. Si Node.js no está disponible con versión compatible, intenta instalar Node.js LTS mediante WinGet; sin WinGet muestra instrucciones concretas. No se instala software al abrir Orchestra: hace falta pulsar el botón.

Se comprueba `--version` y la GUI refresca el PATH y repite la detección; terminar con código cero sin detectar la CLI no se presenta como éxito. Después se ofrece **Login** con el flujo oficial del proveedor, sin leer credenciales. El script se ejecuta fuera del proyecto para evitar consumir su configuración npm.

Se descarta empaquetar copias de los binarios de los proveedores o mantener instaladores propios: reutilizar la distribución oficial reduce mantenimiento. Cancelar detiene los procesos, pero no desinstala paquetes ya instalados ni garantiza revertir operaciones de un instalador elevado.

## Referencias

- [Codex CLI](https://learn.chatgpt.com/docs/codex/cli)
- [Claude Code](https://code.claude.com/docs/en/setup)
- [Gemini CLI](https://geminicli.com/docs/get-started/installation/)
- Pruebas: `desktop/GuiTests.cs` y `desktop/Test-Installers.ps1`; se ejecutan con `desktop/test.ps1`.
