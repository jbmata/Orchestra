# Pendientes

- [ ] Subir a GitHub: identificar el repositorio de destino y recuperar acceso; no hay remoto configurado (2026-12-05).

_Última actualización: 2026-11-26_

## Prioridad inmediata — análisis 2026-11-25
- [x] Corregir la selección inicial del paquete `dist/Orchestra`: ahora elige el proyecto situado encima de `dist` aunque el directorio de trabajo provenga de una carpeta protegida de Codex. Regresión WPF añadida; evita la causa observada de `session persistence I/O error: Acceso denegado (os error 5)` (**Comprobado** por código y prueba del resolver, 2026-11-25).
- [x] Corregida el 2026-11-25 la terminación del árbol de procesos en `orchestra-executor` con Job Object / grupo de procesos ([[2026-11-25-contencion-procesos-job-object]]). Pasan `timeout_covers_closed_pipes_and_kills_descendant_process_tree`, `probe_timeout_covers_pipes_inherited_by_descendant_after_parent_exit` y la nueva regresión de nieto huérfano, que se valida a sí misma (3 pasadas seguidas, **Comprobado** en Windows).
- [x] Propagar los cambios de archivos entre tareas dependientes de `run-plan --worktrees` (`A + B → C` por commit snapshot + merge 3-way + `orchestra worktree apply`) y hacer cumplir `affected_files` con Scope Gate post-ejecución + bloqueo en vivo en `PolicyApprovalHandler` ([[2026-11-26-propagacion-worktrees-y-scope-gate]]). Implementado y verificado el 2026-11-26 con 4 tests nuevos (**Comprobado**).
- [x] Poner `Orchestra/` bajo Git local con rama `main` y commit inicial de código, tests, documentación y Vault (2026-11-25). Ya cumple el requisito de repositorio con commit para crear worktrees; esto no resuelve la propagación de archivos entre tareas dependientes.
- [ ] Con el primer CLI real autenticado, capturar su salida JSONL y añadirla como fixtures de los tests de parsers. Hoy los parsers se basan en documentación y código fuente, no en salidas reales.
- [ ] Añadir tests a `cli` (0) y `memory` (1) (`scheduler` subió de 1 a 5 tests el 2026-11-26).
- [ ] Valorar conectar validación y revisión cruzada al cierre de tareas/planes: hoy `execute_plan_with` delega al scheduler sin comprobar criterios de aceptación mediante `ValidationPipeline`; los helpers de revisión cruzada no tienen llamadas en runtime/CLI (**Comprobado** por lectura, 2026-11-26; sin cambio de comportamiento).
- [x] Coordinar escrituras concurrentes sobre archivos declarados en `DagScheduler` con patrones RTOS (locks atómicos RwLock en `affected_files`, herencia de prioridad en el DAG, aging anti-inanición y watchdog de progreso alimentado por streaming, [[2026-11-26-planificador-rtos-recursos-watchdog]]). Implementado y verificado el 2026-11-26 (91/91 tests Rust, Clippy `-D warnings`). Queda pendiente la integración guiada de diffs desde worktrees y la propagación `A → B` (**Comprobado**).

## Gemini CLI — 2026-11-25
- [x] Confianza de carpeta opcional ([[2026-11-25-gemini-confianza-carpeta]]), después retirada.
- [x] Decidido con el usuario: Gemini CLI sale de la app; el crate se conserva sin usar ([[2026-11-25-gemini-fuera-de-la-app]]).
- [x] Decidido con el usuario: Antigravity CLI se integra para su uso personal, asumiendo él el riesgo ([[2026-11-25-antigravity-cli-proveedor]]).
- [ ] Opcional: si Gemini vuelve a ser útil (cuentas personales o clave de API configurada en Gemini), revisar [[2026-11-25-gemini-fuera-de-la-app]] con el usuario antes de volver a registrarlo.

## Antigravity CLI — 2026-11-25
- [x] Adaptador `agy`, `AgentKind::Antigravity`, tarjeta en la GUI, instalador y tests ([[2026-11-25-antigravity-cli-proveedor]]).
- [ ] El usuario instala `agy` (Instalar) e inicia sesión (Login → Google). Después, capturar una ejecución real de `agy -p … --output-format stream-json` desde Orchestra, guardarla como fixture y ajustar el parser si difiere de la documentación.
- [ ] Comprobar en Windows el problema de stdout redirigido (antigravity-cli#76). Si se reproduce, valorar `--output-format json` o leer `transcript.jsonl`.
- [ ] Verificar si `-p` acepta prompts que empiezan por `-` y si `--mode plan` impide realmente escribir archivos.

## Conversaciones en paralelo — 2026-11-25
- [x] `orchestra parallel`, `SchedulerEvent` con `--events`, `max_per_agent` y mapa en vivo en la GUI ([[2026-11-25-conversaciones-paralelo-mapa-vivo]]).
- [ ] Probarlo con al menos dos CLI reales autenticados: reparto, tiempos y textos en vivo.
- [ ] Opcional: continuar una conversación desde el mapa (botón «Seguir» con `--session <session_id>`).
- [ ] Opcional: cancelar una sola conversación desde el mapa sin detener las demás (hoy **Detener** para todo el lote).

## Fallos detectados en la comprobación GUI↔runtime — 2026-11-25
- [x] Conservar los worktrees creados por `run-plan --worktrees` para revisión. Corregido el 2026-11-25: se conservan si tienen archivos modificados o sin seguimiento o commits nuevos, y se eliminan solo los vacíos (sin `--force`). La ruta aparece en `tasks[].worktree` del informe. Véase [[2026-11-25]].
- [x] Hacer que `run-plan --worktrees` falle explícitamente cuando no se puede crear el worktree. Corregido el 2026-11-25: `execute_plan` comprueba antes el repositorio (`WorktreeManager::ensure_source_ready`) y aborta el plan; si una tarea no consigue su worktree, falla sin usar la carpeta compartida.
- [x] Retrasar la persistencia de nuevas sesiones en `OrchestraRuntime::execute` (`crates/runtime/src/lib.rs`) hasta que el primer turno termine con éxito (evitando sesiones huérfanas de 0 turnos) y conservar/reanudar sesiones en la GUI WPF (`--session`, historial en **Ejecutar**, **Nueva sesión** y botón **Continuar** en **Sesiones**). Corregido el 2026-11-25 con regresiones en `runtime` y `GuiTests.cs` (**Comprobado**).
- [x] Mostrar `task["error"]` y `task["worktree"]` en el resumen de ejecución de plan en la nueva interfaz WPF (`desktop/OrchestraGui.cs`) y regenerar `dist/Orchestra/Orchestra-Desktop.exe` con `.\desktop\build.ps1`.

## Verificación con cuentas reales
- [x] Instalación asistida de CLI desde la GUI implementada y empaquetada: instalador oficial → comprobar versión → refrescar detección → botón Login. Pruebas: 29 GUI y 9 del script, con efectos externos simulados. Véase [[2026-11-25-instalacion-cli-desde-gui]].
- [ ] Validar las descargas e instalaciones reales de Codex, Claude y Antigravity desde la GUI en una cuenta de prueba. Cancelar no revierte paquetes ya instalados.
- [x] Preparar un ejecutable gráfico de Windows que reutilice la CLI, con diagnóstico, login oficial, tareas, planes aislados, sesiones, memoria y validación Rust. Véase [[Interfaz-Windows]].
- [x] Verificar automáticamente el panel con procesos simulados: **19/19 comprobaciones WPF** en la revisión actual; suite Rust **63/63 sin exclusiones** y Clippy sin avisos. El fallo de terminación está corregido. Esto no sustituye la validación con proveedores reales; véase [[Estado]].
- [ ] Abrir el panel en el escritorio del usuario y completar la lista manual de [[Interfaz-Windows]] con al menos un CLI autenticado; repetir después con los otros proveedores y un plan multiagente.
- [ ] Probar `orchestra detect`, `orchestra auth`, `orchestra run` y `orchestra plan` con los binarios reales `codex`, `claude` y `agy` instalados y autenticados en el `PATH` del sistema del usuario.
- [ ] Configurar opcionalmente Visual Studio C++ Build Tools en `PATH` si se desea compilar también con `x86_64-pc-windows-msvc` por defecto.
- [ ] Ejecutar las regresiones de procesos, cancelación y plazos en Linux/macOS; la verificación realizada el 2026-11-25 fue en Windows.

## Cierre de la revisión de fiabilidad — 2026-11-25
- [x] Proteger todos los envíos de eventos, incluidos inicio y finalización, frente a receptores bloqueados mediante cancelación y un plazo compartido con la ejecución.
- [x] Aplicar el timeout de probes también a la lectura de `stdout`/`stderr` cuando un descendiente hereda los canales.
- [x] Rechazar `require_os_sandbox` en Claude hasta poder activar y verificar el aislamiento OS; no inferir esa garantía de la plataforma.
- [x] Añadir cinco regresiones y verificar la suite completa (43 tests) y Clippy. Véase [[2026-11-25]].

## Fase 2 — Completada (mejoras opcionales futuras)
- [x] Implementar `crates/planner` (descomposición estructurada y validación DAG en runtime).
- [x] Implementar `crates/scheduler` (DAG concurrente sobre Tokio con prioridades, reintentos, timeouts, reasignación y límites de concurrencia).
- [x] Implementar `crates/sandbox` (Git Worktrees endurecido, `PolicyEngine`, `EnvironmentSanitizer` y `AuditLog`).
- [x] Implementar `crates/validator` (pipeline determinista + revisión cruzada entre agentes).
- [x] Implementar `crates/memory` estilo Codex detrás del trait `MemoryStore` (reemplaza `cajal-adapter` por decisión [[2026-11-25-memoria-nativa-estilo-codex]]).
- [x] Implementar `LinUcbBanditRouter` (Contextual Multi-Armed Bandit) detrás de `AgentSelector`.
- [ ] Opcional: añadir sandboxing OS a nivel de kernel/token (Landlock/Bubblewrap en Linux, Seatbelt en macOS, Restricted Token en Windows) sobre `crates/sandbox`.
- [x] Implementado el 2026-11-25 el transporte `codex app-server` con aprobaciones mediante `PolicyEngine`, opcional con `--codex-app-server` ([[2026-11-25-codex-app-server-aprobaciones]]).
- [ ] Validar `--codex-app-server` con Codex instalado y con sesión iniciada: encuadre de un mensaje por línea, orden `item/started` → `requestApproval` en los cambios de archivo, ids y tokens reales. Guardar la conversación real como fixture. Si funciona, valorar hacerlo el modo por defecto.
- [ ] Llevar el mismo patrón de aprobaciones a Claude (`--permission-prompt-tool`) y a Antigravity, por verificar (**Fuente externa**).
- [ ] Compilar y probar la rama Unix de `ProcessTree` en Linux/macOS (no hay target Unix instalado en este equipo).
- [ ] Opcional: implementar un backend MCP/CAJAL alternativo para `MemoryStore` si se desea activar el modo híbrido.

## Fase 3 — Documentación LaTeX en el IDE (aplazada desde 2026-11-26)

Por petición del usuario, Documentos/LaTeX se retira temporalmente de GUI, CLI y distribución. Las tareas siguientes son historial y trabajo aplazado; no se reactivan sin una nueva petición. Véase [[2026-11-26-retirada-temporal-latex]].
- [x] Alcance autorizado por el usuario: editor en el IDE de escritorio, sin implementar la extensión VS Code. Primera entrega de código y PDF; [[2026-11-25-editor-latex-ide]].
- [x] Implementar `crates/latex-engine`: Tectonic preferente, latexmk si hay Perl y pdflatex como alternativa; timeout, cancelación y diagnósticos. Compilación real con MiKTeX/latexmk comprobada.
- [x] **Documentos** en WPF: crear/abrir/guardar, protección de cambios, compilar y previsualizar PDF con errores por línea. Se conserva el último PDF válido si la compilación falla.
- [x] Añadir edición visual estructurada tipo Word/Overleaf (`Visual` | `Código` en `LatexEditorView.cs` + `LatexDocumentCodec.cs`), preservando los fragmentos LaTeX no interpretables, más vista previa PDF automática no bloqueante (`Auto`) incluso antes de guardar. Comprobado el 2026-11-25 con 51 pruebas GUI y `-RealLatex` sobre MiKTeX/latexmk (**Comprobado**).
- [ ] Asistencia de agentes sobre una selección, con revisión previa a aplicar cambios.
- [ ] Validar compilaciones reales con Tectonic y con el fallback directo pdflatex; probar bibliografía, proyectos con varios archivos y documentos del usuario.
- [ ] Propuesta a valorar tras la consulta de 2026-11-25: compilación automática tras una pausa al escribir y actualización del PDF, midiendo latencia con documentos reales. Comparativa Tectonic/Typst/rtex en [[Editor-LaTeX]]; no se ha autorizado cambiar el motor o formato.
- [ ] Alternativa en estudio, no adoptada: prototipo propio incremental para un subconjunto LaTeX, vista y PDF desde la misma maquetación y compilador actual para estructuras no soportadas. Definir compatibilidad y medir latencia antes de comprometer alcance; [[Editor-LaTeX]].

## Extensión VS Code primero; IDE después — prioridad 2026-11-26

El usuario acepta este orden y la estructura compartida. Primera entrega y límites en [[2026-11-26-motor-compartido-extension-ide]]; WPF se conserva.

- [x] Implementar `crates/protocol` y `crates/app-server` (JSON-RPC sobre stdio, contrato versión 1 y tipos TS generados desde Rust).
- [x] Desarrollar `vscode-extension/` (TypeScript + Webview API) sobre el runtime Rust a través del servidor.
- [x] Primera entrega: detección, tarea individual con streaming y cancelación, panel compartido en `ui/` y paquete VSIX Windows x64. Ocho tests Rust y cinco Node, Clippy, activación y revisión visual en VS Code correctos; no se ejecutan tareas reales de IA.
- [x] Conectar continuidad de sesiones (`session_id`), modelo y razonamiento (`ReasoningEffort`), planes/grafo SVG multiagente (`plan/start` + `worktrees/apply`), Ágora en solo lectura (`agora/start`) y rueda de configuración (⚙) al protocolo y al panel compartido; verificado el 2026-11-26 con **98/98 tests Rust**, **6/6 tests Node**, Clippy `-D warnings` y `dist/orchestra-local.vsix` reconstruido (**Comprobado**).
- [ ] Probar una tarea, Ágora, grafo Multiagente, flags de razonamiento (`--effort` / `model_reasoning_effort`) y cancelación con proveedores reales autenticados desde la extensión; la detección real inicial ya se revisó visualmente.
- [ ] Elegir la tecnología del futuro IDE y alojar el mismo panel con su adaptador de host; WPF sigue vigente mientras tanto.
- [ ] Preparar compilaciones de distribución optimizadas y otros sistemas/arquitecturas; el VSIX actual incluye un servidor de desarrollo Windows x64.
