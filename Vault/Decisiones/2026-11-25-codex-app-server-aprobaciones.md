# Decisión: Transporte `codex app-server` con aprobaciones mediante `PolicyEngine`

- Fecha: 2026-11-25
- Estado: adoptada (pedida por el usuario el 2026-11-25), **opcional** hasta validarla con Codex real
- Procedencia: **Fuente externa** (código de `openai/codex` en el commit `ebd0765`, leído en GitHub) / **Comprobado** (tests con un servidor simulado) / **Supuesto** (encuadre de un mensaje por línea)

## Contexto
Con `codex exec --json`, Codex ejecuta comandos y edita archivos sin consultar a Orchestra. `PolicyEngine` solo dejaba constancia de "permitido" al despachar ([[Limitaciones]]). `codex app-server` (JSON-RPC por stdio) pausa a Codex y pide aprobación antes de cada comando y cada cambio de archivo.

## Decisión
- `crates/agent-codex/src/app_server.rs`: cliente del protocolo. Flujo: `initialize` → `initialized` → `thread/start` (o `thread/resume`) con `approvalPolicy: "untrusted"` y `sandbox` → `turn/start`. Atiende `item/commandExecution/requestApproval` e `item/fileChange/requestApproval` (respuestas `accept` / `decline`). Interrumpe con `turn/interrupt` y da 5 s de margen antes de matar el árbol.
- `crates/agent-api`: `ApprovalRequest`, `ApprovalDecision`, `ApprovalContext`, el trait `ApprovalHandler` y `DenyAllApprovals`. Es independiente del proveedor, para reutilizarlo con Claude o Gemini.
- `crates/runtime`: `PolicyApprovalHandler`. Gana la evaluación más restrictiva. `Prompt` se trata como denegación, porque no hay un humano a quien preguntar durante una tarea. Cada decisión queda en `audit.jsonl` (`approve_command` / `approve_file_change`).
- `crates/executor`: `InteractiveProcess`, un proceso duradero con entrada y salida por líneas y la contención de [[2026-11-25-contencion-procesos-job-object]].
- Activación: `--codex-app-server` o `ORCHESTRA_CODEX_APP_SERVER`, que llama a `OrchestraRuntime::enable_codex_app_server`. **`exec` sigue siendo el modo por defecto.**

## Por qué (y alternativas descartadas)
- **Descartado: activarlo por defecto** antes de probarlo con un Codex instalado y con sesión iniciada. El encuadre por líneas y algunos nombres (deltas de razonamiento, forma completa de `SandboxPolicy`) no se pudieron confirmar.
- **Descartado: `acceptForSession`.** Aprobar por sesión dejaría de pasar comandos posteriores por la política.
- **Descartado: `cancel` al denegar.** `decline` deja que Codex siga el turno sin esa acción.
- **Fail-closed**: un cambio de archivo cuyas rutas no se conocen (no llegó antes su `item/started`) se deniega. Si no hay manejador, todo se deniega.
- **Descartado: guardar el manejador en `TaskExecutionRequest`**, porque deriva `Serialize`/`Eq`. Se inyecta en el adaptador.
