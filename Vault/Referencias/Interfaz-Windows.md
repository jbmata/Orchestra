# Interfaz de pruebas de Windows

Desde el 2026-11-26 existe también la primera extensión de VS Code, con panel web separado de WPF: `dist/orchestra-local.vsix`. Instrucciones en `vscode-extension/README.md` y decisión [[2026-11-26-motor-compartido-extension-ide]]. Ambas usan el runtime Rust; no comparten todavía una ejecución activa entre aplicaciones.

Fecha: 2026-11-26. Procedencia: **Comprobado** por compilación y pruebas locales.

## Abrir y compilar

- Ejecutable preparado: `dist/Orchestra/Orchestra-Desktop.exe`. Mantener `orchestra.exe` e `Install-Provider.ps1` junto al lanzador; las instrucciones también están en `dist/Orchestra/LEEME.txt`.
- Reconstrucción desde la raíz: `./desktop/build.ps1`. `-Release` genera una CLI optimizada; el paquete actual utiliza la compilación de desarrollo.
- La interfaz usa **WPF nativo de .NET Framework 4.x** en Windows (estética arquitectónica en **modo claro** neutro blanco/zinc, barra de título clara vía DWM, icono vectorial oficial en el ejecutable y selector moderno de carpetas `IFileOpenDialog`). La compilación necesita el compilador incluido en Windows y el toolchain Rust GNU ya usado por el proyecto.
- Fuente y prueba: `desktop/OrchestraGui.cs`, `desktop/GuiTests.cs`, `desktop/test.ps1`; activos del logotipo oficial: `desktop/assets/orchestra-logo.svg` y `desktop/assets/orchestra.ico` (incrustado como `/win32icon` en `Orchestra-Desktop.exe`).

## Primera validación manual

1. Abrir el ejecutable y elegir una copia de prueba del proyecto con **Examinar**.
2. Pulsar **Detectar agentes**. Basta un CLI oficial instalado y autenticado para la primera tarea; después se comprueban los demás proveedores.
3. Si falta una CLI, pulsar **Instalar** en su tarjeta y consultar el progreso en **Registro**. Al terminar se comprueba versión y detección; pulsar **Login** abre una ventana emergente de Orchestra (sin consola) que lanza el acceso oficial hacia el navegador, ofrece **Abrir en el navegador** si el proveedor emite un enlace y re-ejecuta **Detectar** automáticamente al terminar. El panel no solicita API keys.
4. Mantener **Solo lectura** y ejecutar la petición inicial para revisar la respuesta y el **Registro**. Los siguientes mensajes en **Ejecutar** continúan automáticamente la misma sesión (`--session <id>`) conservando el historial visible; pulsar **Nueva sesión** (o cambiar de carpeta) inicia una conversación nueva. Comprobar también una cancelación y un error.
4b. Pulsar **Ágora** para que todos los proveedores disponibles debatan la propuesta en modo solo lectura (ronda 1 independiente, ronda 2 de réplicas cruzadas y síntesis final; si eliges un proveedor en el desplegable, actúa como moderador preferido). Requiere al menos dos proveedores disponibles por defecto.
5. Pulsar **Planificar**, revisar las tareas y sus criterios, y después **Ejecutar plan**. Esta ejecución necesita Git con al menos un commit, usa dos tareas concurrentes, un reintento y un worktree por tarea; rechaza carpetas que no cumplan el requisito. Los worktrees con cambios quedan en `.orchestra/worktrees/` para revisión y el panel WPF muestra sus rutas y los errores de las tareas; los worktrees vacíos se eliminan. **Límite actual**: las tareas dependientes reciben el texto previo, pero no los archivos modificados en otros worktrees; véanse [[Limitaciones]] y [[Pendientes]] (**Comprobado** por código).
5b. **Conversaciones en paralelo**: una conversación por línea y **Lanzar en paralelo**. Orchestra elige el agente de cada una, con el máximo por proveedor del selector. El mapa en vivo tiene las pestañas **Grafo** y **Carriles por agente**. Al pulsar un elemento se ve su salida a la derecha. Al terminar aparece un aviso. Con **Permitir cambios** se usan worktrees y la carpeta debe ser un repositorio Git con un commit. Véase [[2026-11-25-conversaciones-paralelo-mapa-vivo]].
6. Elegir **Permitir cambios** si las tareas deben editar archivos. El panel aplica la opción de permisos a todas las tareas del plan, con timeout de cinco minutos por tarea. Los modos de permisos de los proveedores no son una garantía uniforme de sandbox OS; véase [[Limitaciones]].
7. **Sesiones** lista las conversaciones persistidas de la carpeta elegida (mostrando el primer prompt como título) y ofrece **Continuar** para cargar sus turnos en **Ejecutar** y reanudarlas. **Memoria** consulta el resumen persistido. **Validar Rust** ejecuta `cargo check`, `cargo test` y `cargo clippy`: requiere `Cargo.toml`, Cargo y `stable-x86_64-pc-windows-gnu`.

## Evidencia automática y límites

Verificación vigente (2026-11-26): `desktop/test.ps1` pasa con GUI e instalador, incluida la ausencia del modo Documentos. Captura `target/gui-smoke.png` revisada; paquete reconstruido sin auxiliar PDF. La CLI empaquetada no expone `latex` y lo rechaza con código 2; no depende de `latex-engine` y su hash coincide con la compilación actual. Véase [[2026-11-26]].

La evidencia de 2026-11-25 que sigue es histórica y describe el paquete con el editor antes de su retirada. La suite activa ya no incluye las pruebas documentales ni acepta `-RealLatex`.

- `./desktop/test.ps1`: **51 comprobaciones GUI y 8 del script de instalación** pasadas: sesiones, login, instalación/errores/cancelación, Ágora, planes, paralelo, carpeta inicial y editor documental estilo Overleaf (modo Visual por defecto, edición Visual↔Código preservando entornos LaTeX, compilación automática de documentos sin guardar, Unicode, PDF renderizado realmente y conservación ante errores/cambios externos). Los proveedores y compilador de esa suite usan fixtures; el visor Windows procesa un PDF real (**Comprobado**, 2026-11-25).
- `./desktop/test.ps1 -RealLatex`: flujo documental completo con CLI Rust y MiKTeX/latexmk reales, incluyendo **compilación automática en vivo en modo Visual sin guardar antes**, vista PDF y error de compilación conservando el PDF correcto. Captura revisada: `target/gui-latex-real.png`. Ambas ejecuciones GUI terminan correctamente, incluido el auxiliar PDF (**Comprobado**, 2026-11-25).
- La suite Rust actual pasa **78/78 tests sin exclusiones** fuera del sandbox y Clippy con `-D warnings` sin avisos de código. La ejecución dentro del sandbox falló en el control de una regresión de procesos existente; fuera de él pasa sin cambios. Paquete `dist/Orchestra/` reconstruido con GUI, CLI y auxiliar PDF (**Comprobado**, 2026-11-25).
- Diagnóstico de este entorno: Codex CLI encontrado, autenticación reportada como no iniciada; Claude y Gemini no encontrados en `PATH`. Esto no verifica cuentas de otros entornos o terminales.
- No se han ejecutado tareas reales de IA con este panel. La revisión visual del escritorio del usuario y las pruebas manuales completas con sus cuentas siguen pendientes.
- La cancelación gráfica termina el árbol CLI mediante Job Object, sin registrar el turno incompleto. La alternativa cooperativa queda para el futuro app-server.

Decisión y motivos: [[2026-11-25-interfaz-wpf-profesional-windows]] (sustituye a [[2026-11-25-gui-windows-para-validacion]]).

## Documentos/LaTeX retirado temporalmente

Desde el 2026-11-26 no hay sección Documentos ni comando `latex`; el paquete tampoco compila ni incluye el renderizador PDF. La implementación se conserva para una posible recuperación. Véanse [[2026-11-26-retirada-temporal-latex]] y [[Editor-LaTeX]].

## Instalación asistida de proveedores

- Implementada en `desktop/Install-Provider.ps1`, empaquetada con `desktop/build.ps1`. Los proveedores ausentes ofrecen **Instalar**; después se verifica `--version`, se refresca PATH y se repite el diagnóstico antes de ofrecer **Login**. El registro del instalador se conserva tras la detección (**Comprobado** con simulaciones).
- Gemini ya no aparece en la GUI ni en el instalador ([[2026-11-25-gemini-fuera-de-la-app]]). **Detener** termina el proceso, pero no revierte paquetes ya instalados ni operaciones de instaladores elevados. Decisión: [[2026-11-25-instalacion-cli-desde-gui]].
- Referencias oficiales consultadas el 2026-11-25 (**Fuente externa**): [Codex CLI](https://learn.chatgpt.com/docs/codex/cli), [Claude Code](https://code.claude.com/docs/en/setup), [Gemini CLI](https://geminicli.com/docs/get-started/installation/). Gemini documenta instalación npm y requiere Node.js; Claude ofrece instalador nativo de Windows.
