# Limitaciones Conocidas y Riesgos (Fases 1–2)

_Última actualización: 2026-11-26_
_Procedencia: **Comprobado** (Codex y entorno Windows) / **Fuente externa** (Claude Code y Gemini CLI)_

## 1. Detección de autenticación por proveedor
- **OpenAI Codex CLI**: `codex login status` escribe su estado en `stderr` y devuelve exit code `0` o `1`. No expone información estructurada de cuota restante ni correo de cuenta en este subcomando.
- **Anthropic Claude Code CLI**: `claude auth status` devuelve JSON en `stdout` y exit code `0`/`1`; el parser es tolerante a variaciones de campos entre versiones.
- **Google Gemini CLI**: no dispone de un subcomando no interactivo universal `auth status` con contrato estable de exit code; por respeto al principio de no inspeccionar archivos internos de credenciales OAuth, el adaptador reporta `AuthStatus::Unknown` cuando el binario está instalado y clasifica fallos de autenticación en tiempo de ejecución.

## 2. Granularidad del streaming
- **Codex (`codex exec --json`)**: en el commit `ebd0765`, `EventProcessorWithJsonOutput` emite `item.completed` para `agent_message` al finalizar el bloque en lugar de deltas carácter a carácter. Con `--codex-app-server` llegan deltas token a token (`item/agentMessage/delta`). El razonamiento solo llega como item completado, porque no se pudieron confirmar los nombres de sus deltas ([[2026-11-25-codex-app-server-aprobaciones]]).
- **Claude Code (`--include-partial-messages`)** y **Gemini CLI (`stream-json`)**: emiten deltas incrementales (`text_delta` / `delta: true`).

## 3. Aislamiento y seguridad
- `orchestra-executor` contiene los procesos mediante Job Object en Windows y grupo de procesos en Unix, además de aplicar timeout/cancelación en `stdin`/lectura/`wait`; conserva la terminación anterior como respaldo. Las regresiones de timeout, canales heredados y nieto huérfano pasan en la revisión actual de Windows. Los fallos anteriores están resueltos; la rama Unix sigue sin compilarse/probarse aquí. Los límites de contención están en [[2026-11-25-contencion-procesos-job-object]] (**Comprobado** en Windows). `crates/sandbox` añade Git Worktrees endurecidos, `PolicyEngine`, `EnvironmentSanitizer` y `AuditLog`.
- En `run-plan --worktrees`, cada tarea crea un checkout desde el `HEAD` original y recibe únicamente texto de sus dependencias. Los archivos modificados por una tarea no se incorporan automáticamente a las tareas siguientes; una cadena «crear módulo → probar módulo» carece de esa propagación. Los worktrees se conservan para revisión/fusión manual (**Comprobado** por código).
- `planner` emite avisos ante archivos declarados solapados en tareas paralelas; no los bloquea. `affected_files` no restringe las escrituras reales. Los criterios de aceptación se pasan como texto al agente y `execute_plan_with` no ejecuta automáticamente `ValidationPipeline` ni una revisión cruzada; esta última dispone de helpers sin llamadas en runtime/CLI (**Comprobado** por lectura y búsqueda de llamadas, 2026-11-26).
- Dos tareas aisladas pueden modificar su propia copia de un mismo archivo sin sobrescribirse directamente; la integración posterior es manual y puede producir conflictos. Sin `--worktrees`, el runner usa la misma carpeta base y el scheduler no reserva archivos: dos tareas concurrentes pueden sobrescribir cambios de la otra. La GUI exige worktrees para planes y los activa en conversaciones paralelas con permisos de escritura; la CLI permite omitirlos. `can_run_in_parallel=false` serializa una tarea respecto a las demás del mismo plan, pero no bloquea otros procesos o planes (**Comprobado** por lectura, 2026-11-26).
- Codex declara `native_sandbox=true`. Claude Code y Gemini CLI declaran `false` y rechazan `require_os_sandbox=true` con `UnsupportedSandbox`. En Claude, la disponibilidad del sandbox del proveedor en una plataforma no demuestra que esté activado: Orchestra no lo activa ni lo verifica, por lo que sus modos de permisos no se anuncian como aislamiento OS.
- Los tres adaptadores comparten `TaskEventSender` (`crates/agent-api/src/lib.rs`): los envíos respetan cancelación y plazo, incluido el inicio y la finalización. Tras cancelar o vencer el plazo, las notificaciones terminales solo se entregan si hay espacio; no se espera a un receptor bloqueado. El `EventBus` sigue siendo `broadcast`: un consumidor retrasado puede perder eventos y la CLI lo avisa explícitamente.
- El timeout de `run_probe_command` (`crates/executor/src/lib.rs`) cubre tanto la salida del proceso como la lectura de sus canales, incluso si un descendiente los mantiene abiertos.
- Desde el 2026-11-25, `PolicyEngine` **sí se aplica a Codex con `--codex-app-server`**: cada comando y cambio de archivo se aprueba o deniega y queda en `audit.jsonl` ([[2026-11-25-codex-app-server-aprobaciones]]). Sin esa opción, y para Claude y Gemini, sigue sin aplicarse: el runtime solo registra `PolicyDecision::Allow` en el `AuditLog` al despachar cada tarea (`crates/runtime/src/lib.rs:461-469`). Los CLI ejecutan sus herramientas internamente sin consultar a Orchestra (**Comprobado** por código, 2026-11-25).
- El sandboxing OS propio a nivel de kernel/token (Landlock/Bubblewrap/Seatbelt/Windows Restricted Token) envolviendo binarios externos queda como mejora opcional posterior.

## 4. Visibilidad de cuota restante
- Ninguno de los tres CLI oficiales expone una consulta estándar de cuota restante antes de ejecutar una tarea. En Fase 1 la detección de límites es reactiva (clasificación de `429` / `rate limit` / `quota exceeded` en eventos y `stderr`), actualizando `quota_health` en el router.

## 5. Alcance diferido a fases posteriores
- Documentos/LaTeX retirado temporalmente de GUI, CLI y paquete por petición del usuario el 2026-11-26. Se conserva la implementación sin integrar; su reactivación y la asistencia documental quedan aplazadas. Véase [[2026-11-26-retirada-temporal-latex]].
- La primera versión de `app-server` y extensión VS Code ya permite detección/tarea individual/streaming/cancelación en modo solo lectura. Faltan continuidad de sesiones, planes/mapa y Ágora en el protocolo/panel, tareas reales de IA desde la extensión y el futuro IDE que aloje el panel compartido. VSIX de desarrollo para Windows x64; una tarea activa por conexión y sin coordinación entre instancias. Véase [[2026-11-26-motor-compartido-extension-ide]].
- Validación con Codex real del transporte opcional token-a-token `--codex-app-server`, ya implementado con simulaciones. Backend opcional CAJAL/MCP para `MemoryStore`; la memoria nativa de Fase 2 ya está implementada según [[2026-11-25-memoria-nativa-estilo-codex]].

## 6. Panel de pruebas de Windows
- La GUI de `desktop/` necesita Windows y .NET Framework 4.x; `orchestra.exe` e `Install-Provider.ps1` deben mantenerse junto a `Orchestra-Desktop.exe`. El renderizador PDF ya no se distribuye. La extensión de VS Code sigue pendiente.
- Las pruebas del panel utilizan procesos simulados; no acreditan funcionamiento con cuentas reales. El diagnóstico de este entorno detectó Codex sin sesión iniciada y no encontró Claude/Gemini en `PATH`.
- Cancelar desde la GUI termina el Job Object de la CLI y sus descendientes; no se registra el turno incompleto. Los planes se ejecutan en worktrees que el usuario debe revisar y fusionar explícitamente.
- El lanzador limita cada tarea a cinco minutos y la longitud de argumentos a 30.000 caracteres para respetar los límites de procesos de Windows. Guía: [[Interfaz-Windows]].

## 7. Gemini CLI (comprobado el 2026-11-25 con la versión 0.71.1; retirado de la app: [[2026-11-25-gemini-fuera-de-la-app]])
- En modo no interactivo solo se ejecuta en carpetas de confianza. Orchestra pasa `--skip-trust` solo si el usuario lo activa ([[2026-11-25-gemini-confianza-carpeta]]).
- El acceso con cuenta personal ("Gemini Code Assist for individuals", `GOOGLE_GENAI_USE_GCA`) responde *"This client is no longer supported"* y remite a Antigravity. Hace falta otro método de autenticación configurado en el propio Gemini CLI.
- Desde el 2026-06-18, Gemini CLI no atiende los planes individual, Google AI Pro ni Google AI Ultra. Sigue funcionando con licencias Standard/Enterprise de Code Assist y con claves de API de pago (**Fuente externa**: notas de versión de Gemini Code Assist).
- **Antigravity CLI (`agy`)**: tiene modo headless con `stream-json`, pero su FAQ indica que envolverlo en aplicaciones de terceros no está soportado con planes de consumo y puede suspender la cuenta. Orchestra no lo integra con cuentas personales (**Fuente externa**: antigravity.google/docs/faq).
