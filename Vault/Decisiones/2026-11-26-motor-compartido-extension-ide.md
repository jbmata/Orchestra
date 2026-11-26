# Motor y panel comunes para extensión de VS Code e IDE

Fecha: 2026-11-26. Estado: adoptada. Procedencia: **Comprobado** por aceptación del usuario y primera implementación local; **Fuente externa** para las APIs enlazadas en [[Arquitectura]].

## Decisión y motivo

El usuario acepta construir primero la extensión de VS Code y después el IDE siguiendo la separación propuesta. Se reutiliza `orchestra-runtime` sin trasladar lógica de agentes a TypeScript. `crates/protocol` contiene el contrato y genera los tipos TS mediante `ts-rs`; `crates/app-server` lo sirve con JSON-RPC por stdio, y `ui/` mantiene el panel independiente del editor. La extensión aporta el proceso cliente, los recursos web y el puente de mensajes. Se conserva WPF; no se elige aún la tecnología del futuro IDE ni se sustituye [[2026-11-25-interfaz-wpf-profesional-windows]].

El primer protocolo queda deliberadamente acotado a inicialización, detección, tarea individual en modo solo lectura, progreso y cancelación. El servidor fija el proyecto y los permisos; el cliente no puede enviar otra carpeta ni elevar permisos. Se admite una tarea activa por conexión. Esto permite comprobar el recorrido completo antes de conectar planes, mapa, Ágora y continuidad de sesiones, sin anunciar resueltos los problemas de integración de archivos y coordinación entre aplicaciones.

Se descartan duplicar el runtime en cada interfaz, insertar controles WPF en VS Code, añadir un framework web para este panel inicial y abrir un servidor HTTP/daemon multicliente antes de necesitarlo. La dependencia `ts-rs` evita un generador propio y dos contratos editados a mano. La comunicación se realiza por pipes locales, sin puertos ni credenciales propias del proveedor.

## Verificación y límites

Ocho tests Rust del contrato/conexión y cinco Node del cliente/panel; Clippy de los crates nuevos con todos los targets, sin avisos. La prueba de cliente conecta con el servidor real sin lanzar tareas de proveedores. La prueba en un host de desarrollo de VS Code activa la extensión, abre el panel y termina correctamente; se revisa visualmente la detección real de los tres proveedores, sin ejecutar tareas de IA. El VSIX Windows x64 incluye el binario y recursos, y se instala correctamente en un perfil aislado; compilación de desarrollo. Instrucciones y contrato se mantienen en `vscode-extension/README.md` y `crates/protocol/README.md`, sin copiarlos aquí.

[[Estado]], [[Pendientes]], [[Estructura]], [[Interfaz-Windows]] y [[2026-11-26]].
