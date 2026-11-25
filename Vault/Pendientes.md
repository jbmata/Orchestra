# Pendientes

_Última actualización: 2026-11-25_

## Prioridad inmediata — análisis 2026-11-25
- [x] Corregida el 2026-11-25 la terminación del árbol de procesos en `orchestra-executor` con Job Object / grupo de procesos ([[2026-11-25-contencion-procesos-job-object]]). Pasan `timeout_covers_closed_pipes_and_kills_descendant_process_tree`, `probe_timeout_covers_pipes_inherited_by_descendant_after_parent_exit` y la nueva regresión de nieto huérfano, que se valida a sí misma (3 pasadas seguidas, **Comprobado** en Windows).
- [ ] Propagar los cambios de archivos entre tareas dependientes de `run-plan --worktrees` y añadir una regresión A crea archivo → B lo utiliza. Actualmente cada intento parte del `HEAD` original y solo recibe el texto de las dependencias; conservar los worktrees permite revisión, pero no resuelve esta integración (**Comprobado** por código).
- [x] Poner `Orchestra/` bajo Git local con rama `main` y commit inicial de código, tests, documentación y Vault (2026-11-25). Ya cumple el requisito de repositorio con commit para crear worktrees; esto no resuelve la propagación de archivos entre tareas dependientes.
- [ ] Con el primer CLI real autenticado, capturar su salida JSONL y añadirla como fixtures de los tests de parsers. Hoy los parsers se basan en documentación y código fuente, no en salidas reales.
- [ ] Añadir tests a `cli` (0), `scheduler` (1) y `memory` (1).

## Conversaciones en paralelo — 2026-11-25
- [x] `orchestra parallel`, `SchedulerEvent` con `--events`, `max_per_agent` y mapa en vivo en la GUI ([[2026-11-25-conversaciones-paralelo-mapa-vivo]]).
- [ ] Probarlo con al menos dos CLI reales autenticados: reparto, tiempos y textos en vivo.
- [ ] Opcional: continuar una conversación desde el mapa (botón «Seguir» con `--session <session_id>`).
- [ ] Opcional: cancelar una sola conversación desde el mapa sin detener las demás (hoy **Detener** para todo el lote).

## Fallos detectados en la comprobación GUI↔runtime — 2026-11-25
- [x] Conservar los worktrees creados por `run-plan --worktrees` para revisión. Corregido el 2026-11-25: se conservan si tienen archivos modificados o sin seguimiento o commits nuevos, y se eliminan solo los vacíos (sin `--force`). La ruta aparece en `tasks[].worktree` del informe. Véase [[2026-11-25]].
- [x] Hacer que `run-plan --worktrees` falle explícitamente cuando no se puede crear el worktree. Corregido el 2026-11-25: `execute_plan` comprueba antes el repositorio (`WorktreeManager::ensure_source_ready`) y aborta el plan; si una tarea no consigue su worktree, falla sin usar la carpeta compartida.
- [ ] Retrasar la persistencia de nuevas sesiones en `OrchestraRuntime::execute` (`crates/runtime/src/lib.rs:488-524`) hasta después de resolver agente/backend (evitando sesiones huérfanas de 0 turnos). Sigue presente en la revisión actual. *(La parte GUI de evitar `dist/Orchestra` como carpeta por defecto ya quedó corregida en la interfaz WPF.)*
- [x] Mostrar `task["error"]` y `task["worktree"]` en el resumen de ejecución de plan en la nueva interfaz WPF (`desktop/OrchestraGui.cs`) y regenerar `dist/Orchestra/Orchestra-Desktop.exe` con `.\desktop\build.ps1`.

## Verificación con cuentas reales
- [x] Instalación asistida de CLI desde la GUI implementada y empaquetada: instalador oficial → comprobar versión → refrescar detección → botón Login. Pruebas: 29 GUI y 9 del script, con efectos externos simulados. Véase [[2026-11-25-instalacion-cli-desde-gui]].
- [ ] Validar las descargas e instalaciones reales de Codex, Claude y Gemini desde la GUI en una cuenta de prueba, incluida la dependencia Node.js/WinGet y una instalación sin WinGet. Cancelar no revierte paquetes ya instalados.
- [x] Preparar un ejecutable gráfico de Windows que reutilice la CLI, con diagnóstico, login oficial, tareas, planes aislados, sesiones, memoria y validación Rust. Véase [[Interfaz-Windows]].
- [x] Verificar automáticamente el panel con procesos simulados: **19/19 comprobaciones WPF** en la revisión actual; suite Rust **63/63 sin exclusiones** y Clippy sin avisos. El fallo de terminación está corregido. Esto no sustituye la validación con proveedores reales; véase [[Estado]].
- [ ] Abrir el panel en el escritorio del usuario y completar la lista manual de [[Interfaz-Windows]] con al menos un CLI autenticado; repetir después con los otros proveedores y un plan multiagente.
- [ ] Probar `orchestra detect`, `orchestra auth`, `orchestra run` y `orchestra plan` con los binarios reales `codex`, `claude` y `gemini` instalados y autenticados en el `PATH` del sistema del usuario.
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
- [ ] Llevar el mismo patrón de aprobaciones a Claude (`--permission-prompt-tool`) y a Gemini (ACP), por verificar (**Fuente externa**).
- [ ] Compilar y probar la rama Unix de `ProcessTree` en Linux/macOS (no hay target Unix instalado en este equipo).
- [ ] Opcional: implementar un backend MCP/CAJAL alternativo para `MemoryStore` si se desea activar el modo híbrido.

## Fase 3 — Documentación LaTeX y extensión de VS Code
- [ ] Implementar `crates/latex-engine` (Tectonic preferente + fallback TeX Live/`latexmk`).
- [ ] Implementar `crates/protocol` y `crates/app-server` (JSON-RPC 2.0 sobre stdio con generación de tipos TS).
- [ ] Desarrollar `vscode-extension/` (TypeScript + Webview API) conectada únicamente al runtime en Rust.
