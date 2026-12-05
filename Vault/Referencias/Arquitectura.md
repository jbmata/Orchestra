# Arquitectura de Orchestra y Análisis de OpenAI Codex

> **Versión de referencia de OpenAI Codex**: commit `ebd0765aafa255d63ebf690ebdffe0164dc14a0c` (`2026-11-25 06:40:44 +0000`, rama `main`). (**Comprobado**)  
> **Licencia**: Apache 2.0 (conservando avisos de atribución en `NOTICE`).  
> **Decisiones asociadas**: [[2026-11-25-reutilizacion-selectiva-codex]], [[2026-11-25-adaptadores-subprocesos-cli-y-auth]], [[2026-11-25-event-bus-normalizado]], [[2026-11-25-router-determinista-ponderado]], [[2026-11-25-prompts-multilinea-por-stdin-windows]], [[2026-11-25-memoria-nativa-estilo-codex]].

---

## 1. Resumen Ejecutivo

**Orchestra** es un orquestador multiagente local escrito en Rust, independiente del proveedor de IA, diseñado para coordinar ejecutables CLI oficiales autenticados del usuario (**OpenAI Codex CLI**, **Anthropic Claude Code CLI**, **Google Antigravity CLI** y futuros agentes/modelos locales; Gemini CLI se retiró de la app, véase [[2026-11-25-gemini-fuera-de-la-app]]) sin API keys ni clientes directos de inferencia.

Tras analizar el código fuente real de `openai/codex` (`codex-rs/`, compuesto por **177 crates** en Rust edition 2024):

1. **No se mantiene un fork ni se depende directamente del workspace de `codex-rs`**: sus crates principales (`codex-core`, `codex-app-server`, `codex-tui`, `codex-exec`, `codex-mcp`) presentan un grafo denso de dependencias internas (hasta 93 crates internos en `codex-core`) y dependen de `[patch.crates-io]` de forks internos (`crossterm`, `sqlx`, `tokio-tungstenite`, `tungstenite`, `v8`) acoplados al motor de inferencia de OpenAI (`codex-api`, `codex-login`, `codex-chatgpt`, `codex-statsig`, `codex-cloud-config`).
2. **Se extraen y adaptan únicamente utilidades hoja independientes** bajo Apache 2.0 (`codex-async-utils`, `codex-utils-process`) y se adoptan sus mejores patrones arquitectónicos (`ThreadEvent` JSONL, `AgentControl`, `SessionTask` con `CancellationToken`, `WorktreeManager`, `execpolicy`, y protocolo JSON-RPC sobre stdio del `app-server`).
3. **La interacción con los tres proveedores en Fase 1 se realiza mediante sus binarios oficiales en modo headless con salida JSONL en streaming**, respetando estrictamente la propiedad de las credenciales OAuth por cada CLI.

---

## 2. Mapa de Componentes Reutilizables de OpenAI Codex

| Área funcional | Crates en `codex-rs` (commit `ebd0765`) | Deps internas `codex-*` | Diagnóstico de acoplamiento | Estrategia en Orchestra |
| :--- | :--- | :---: | :--- | :--- |
| **Utilidades async y cancelación** | `async-utils` (`OrCancelExt`, `CancelErr`, `backoff`) | **0** | Sin acoplamiento | **Extraído y adaptado** en `crates/executor` (atribución Apache 2.0). |
| **Lanzamiento de procesos en segundo plano** | `utils/process` (`background_command`, `CREATE_NO_WINDOW`) | **0** | Sin acoplamiento | **Extraído y adaptado** en `crates/executor` (crítico en Windows). |
| **Streaming de texto / UTF-8** | `utils/stream-parser` | **0** | Sin acoplamiento | Reutilizable bajo demanda en fases posteriores. |
| **Gestión de procesos y PTY** | `utils/pty` (`ProcessHandle`, `JobObject`, `ConPTY`, `process_group`) | **0** (solo dev-dep `cargo-bin`) | Muy bajo | Referencia directa para terminación de árboles de procesos en `crates/executor` y Fase 2 (`sandbox`). |
| **Políticas de comandos** | `execpolicy`, `execpolicy-rules` | 2 | Bajo (motor Starlark independiente) | Reutilizable en Fase 2 dentro de `crates/sandbox`. |
| **Aislamiento con Git Worktrees** | `worktree` (`WorktreeManager`, creación detached, rollback, `--porcelain -z`) | 2 | Bajo-medio | Adoptar diseño y flujo de creación/rollback seguro en Fase 2 (`crates/sandbox`). |
| **Protocolo JSON-RPC y esquemas** | `app-server-protocol` (`rpc.rs`, `ts-rs`, `schemars`) | 12 | Medio (omite `"jsonrpc": "2.0"` y usa tipos Codex) | Adoptar patrón NDJSON sobre stdio + exportación TS/JSON Schema en Fase 2–3 (`crates/protocol`, `crates/app-server`). |
| **Eventos de ejecución headless** | `exec` (`exec_events.rs`, `event_processor_with_jsonl_output.rs`) | 24 | Alto en código; **contrato wire estable** | No enlazar `codex-exec`; consumir el contrato JSONL de `codex exec --json` desde `crates/agent-codex`. |
| **Sandbox OS** | `sandboxing`, `windows-sandbox-rs`, `linux-sandbox`, `bwrap`, `mxc-sandbox` | 8–10 | Medio-alto | No asumir que protege CLIs externos. Diseñar `crates/sandbox` propio en Fase 2. |
| **Integración MCP** | `codex-mcp`, `rmcp-client` | 15–24 | Alto | Usar directamente el SDK oficial `rmcp` en `crates/cajal-adapter` (Fase 2). |
| **Runtime de agentes y subagentes** | `core` (`thread_manager.rs`, `agent/api.rs`, `tasks/mod.rs`), `core-api`, `runtime-agent-instance` | **93** en `core` | Muy alto | No reutilizar código; adoptar patrones de `AgentControl`, `SessionTask`, `CancellationToken` y canales `broadcast`/`watch`. |
| **Sesiones y contexto** | `rollout`, `state`, `thread-store`, `history`, `context-fragments`, `memories/*` | 6–14 | Alto (`ResponseItem` de OpenAI) | `crates/sessions` agnóstico + CAJAL para memoria transversal. |
| **App Server y Daemon** | `app-server`, `app-server-transport`, `app-server-daemon`, `app-server-client` | 17–74 | Muy alto | Construir `crates/app-server` ligero sobre JSON-RPC/stdio para VS Code. |
| **Interfaz TUI** | `tui` (Ratatui + Crossterm fork) | 58 | Muy alto | No reutilizar en Fase 1 (CLI minimalista `clap`; extensión VS Code en Fase 3). |

---

## 3. Modalidades de Autenticación y Automatización de los Tres CLI

| Proveedor | Binario | Detección | Estado de Auth | Login oficial | Ejecución Headless + Streaming | Reanudación de sesión |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| **OpenAI Codex** | `codex` | `which("codex")` + `--version` | `codex login status` (exit `0`/`1`, salida en `stderr`) | `codex login` / `--device-auth` | `codex exec --json [--model M] [--sandbox S] [-C DIR] [--skip-git-repo-check] <PROMPT \| ->` | `codex exec --json resume <ID> <PROMPT \| ->` |
| **Anthropic Claude Code** | `claude` | `which("claude")` + `--version` | `claude auth status` (JSON en `stdout`, exit `0`/`1`) | `claude auth login` | `claude -p [PROMPT] --output-format stream-json --verbose --include-partial-messages [--model M] [--permission-mode P]` | `claude --resume <ID> -p [PROMPT] --output-format stream-json --verbose --include-partial-messages` |
| **Google Gemini CLI** | `gemini` | `which("gemini")` + `--version` | `AuthStatus::Unknown` (sin leer secretos OAuth; clasifica fallos en ejecución) | `gemini` (*Sign in with Google*) | `gemini -p <PROMPT \| ""> --output-format stream-json [--model M] [--approval-mode A]` | `gemini --resume <ID> -p <PROMPT \| ""> --output-format stream-json` |

*(Los prompts multilínea se envían por `stdin` en los tres adaptadores para compatibilidad con wrappers `.cmd` en Windows; ver [[2026-11-25-prompts-multilinea-por-stdin-windows]].)*

---

## 4. Mapeo de Eventos de Streaming al Esquema Normalizado (`AgentEvent`)

| Evento normalizado (`orchestra-events`) | Codex (`codex exec --json`) | Claude Code (`stream-json`) | Gemini CLI (`stream-json`) |
| :--- | :--- | :--- | :--- |
| `SessionStarted` | `thread.started` (`thread_id`) | `system` (`subtype == "init"`, `session_id`) | `init` (`session_id`, `model`) |
| `TurnStarted` | `turn.started` | `stream_event.message_start` | *(implícito tras `init`)* |
| `TextDelta` | *(emite bloque completo en `item.completed`)* | `stream_event.content_block_delta` (`text_delta`) | `message` (`role == "assistant"`, `delta == true`) |
| `ReasoningDelta` | `item.completed` (`reasoning`) | `stream_event.content_block_delta` (`thinking_delta`) | *(no expuesto en esquema base)* |
| `MessageCompleted` | `item.completed` (`agent_message`) | `assistant` (bloques `text`) | `message` (`role == "assistant"`, `delta == false`) |
| `ToolCallStarted` | `item.started` (`command_execution`, `mcp_tool_call`, `web_search`, `collab_tool_call`) | `assistant` / `content_block_start` (`tool_use`) | `tool_use` (`tool_id`, `tool_name`, `parameters`) |
| `ToolCallCompleted` | `item.completed` (`command_execution`, `mcp_tool_call`, `web_search`, `collab_tool_call`) | `user` (`tool_result`) | `tool_result` (`tool_id`, `status`, `output`, `error`) |
| `FileChanged` | `item.completed` (`file_change`) | Detección en `Edit`/`Write`/`MultiEdit` | Detección en herramientas de escritura |
| `PermissionRequested` | `command_execution` (`status == "declined"`) | Solicitudes/errores de permiso | Errores de política/aprobación |
| `UsageReported` / `TurnCompleted` | `turn.completed` (`usage`) | `result` (`subtype == "success"`) | `result` (`status == "success"`, `stats`) |
| `Error` / `RateLimitDetected` | `error` / `turn.failed` + heurística | `result` (`subtype == "error"`) + heurística | `error` / `result` (`status != "success"`) + heurística |

---

## 5. Arquitectura y Capas

```mermaid
flowchart TD
    CLI["orchestra-cli (CLI de prueba / Fase 1)"] --> RT["orchestra-runtime"]
    IDE["IDE de escritorio WPF"] --> CLI
    VSC["Extensión VS Code · panel web compartido"] --> AS["app-server · JSON-RPC stdio v1"]
    AS --> RT

    subgraph Core["Núcleo del Orquestador (Fase 1)"]
        RT --> RTR["orchestra-router (Puntuación ponderada determinista)"]
        RT --> SES["orchestra-sessions (Sesiones multi-proveedor)"]
        RT --> BUS["orchestra-events (EventBus broadcast)"]
        RT --> API["orchestra-agent-api (Trait AgentBackend)"]
    end

    subgraph Adapters["Adaptadores de Agentes (Fase 1)"]
        API --> ACX["orchestra-agent-codex"]
        API --> ACL["orchestra-agent-claude"]
        API --> AGM["orchestra-agent-antigravity"]
        ACX --> EXE["orchestra-executor (Subprocesos, cancelación, JSONL)"]
        ACL --> EXE
        AGM --> EXE
    end

    subgraph External["Binarios Oficiales Autenticados"]
        EXE --> B1["codex"]
        EXE --> B2["claude"]
        EXE --> B3["agy"]
    end

    subgraph Future["Subsistemas Fase 2+"]
        PLN["planner"] -.-> RT
        SCH["scheduler (DAG Tokio)"] -.-> RT
        SBX["sandbox (Worktrees + OS + execpolicy)"] -.-> EXE
        VAL["validator (Tests / Build / Diff)"] -.-> RT
        MEM["memory · MarkdownMemoryStore"] --> RT
    end
```

### Dependencias seleccionadas

La integración documental se retiró temporalmente el 2026-11-26 por petición del usuario: [[2026-11-26-retirada-temporal-latex]]. El código del editor y `latex-engine` se conservan sin uso desde la app; el comando `latex` y el auxiliar PDF ya no se distribuyen. La primera extensión y el servidor JSON-RPC ya están implementados; el IDE que aloje el panel compartido sigue pendiente.

### Motor y panel compartidos — implementación inicial 2026-11-26

**Comprobado**: el usuario aceptó la estructura para desarrollar primero la extensión y después el IDE. `orchestra-runtime` se reutiliza mediante `crates/app-server` (binario `orchestra-server`); `crates/protocol` genera los tipos TS con `ts-rs`; `ui/` contiene el panel web independiente del editor y `vscode-extension/` el cliente/puente VS Code. El `app_server.rs` de `agent-codex` sigue siendo otro componente: el cliente del protocolo de Codex, no el servidor de Orchestra. Decisión: [[2026-11-26-motor-compartido-extension-ide]].

El contrato v1 admite inicialización versionada (`initialize`), detección con catálogo de modelos (`agents/list`), ejecución directa o escalado automático en un único hilo (`tasks/start` con `model`, `effort`, `session_id`, `sandbox` limitado a `read-only` o `workspace-write`, y `mode` `auto` | `single` | `parallel`), deliberación Ágora estrictamente en solo lectura compartiendo `session_id` (`agora/start` → `agora_completed`), planificación/ejecución DAG con grafo en vivo sobre `session_id` (`plan/start` → `graph_started` + `graph_node_updated`), aplicación controlada de snapshots de worktrees (`worktrees/apply`) y cancelación (`tasks/cancel`). El servidor fija el proyecto y el timeout y admite una ejecución activa por conexión. Los límites de entrada se validan en Rust; `ReasoningEffort` (`low` | `medium` | `high` | `max`) se traduce a los flags nativos en `agent-codex`, `agent-claude` y `agent-antigravity`. El detalle del contrato se mantiene en `crates/protocol/README.md`; compilación, instalación y límites del VSIX en `vscode-extension/README.md`.

La interfaz WPF existente permanece disponible y usa la CLI. Sus controles C# no se insertan en la webview; el IDE futuro podrá alojar el mismo panel web con otro adaptador. No se ha elegido un framework de escritorio. El panel compartido (`ui/`) unifica `Auto | 1 agente | Paralelo | Ágora` sobre el mismo `session_id`, con botón-icono **↑/■**, selectores de modelo y razonamiento, píldoras etiquetadas de estado real (`Codex`, `Claude`, `Agy`), rueda de configuración (⚙) con acciones **Instalar** (`bin/Install-Provider.ps1`) y **Login** vía terminal integrada de VS Code, botón **«Debatir en Ágora»** al pie de cada respuesta del chat y grafo SVG de hilos/nodos con inspección y aplicación de worktrees; aún no integra acciones nativas del editor para abrir diffs/selecciones. Compartir código y datos no implica compartir una ejecución activa ni coordinar escrituras entre procesos. El daemon multicliente queda aplazado.

**Fuente externa** (documentación oficial consultada 2026-11-26): [Webview API](https://code.visualstudio.com/api/extension-guides/webview) permite paneles web y comunicación con la extensión mediante mensajes; [Extension Host](https://code.visualstudio.com/api/advanced-topics/extension-host) distingue hosts Node.js locales/remotos y el host navegador. La propuesta inicial se dirige a VS Code de escritorio con acceso al binario Rust, sin afirmar compatibilidad con `vscode.dev` sin backend. [Tauri](https://v2.tauri.app/start/) confirma que una aplicación de escritorio puede combinar frontend web y lógica Rust; se cita como posibilidad técnica, no como elección adoptada.

`tokio`, `tokio-util`, `futures`, `serde`, `serde_json`, `toml`, `thiserror`, `chrono`, `uuid`, `which`, `clap`, `ts-rs` (contrato), `tracing`, `tracing-subscriber`, `rand`, y `tempfile` (dev). Véase [[Limitaciones]] y [[Estructura]].
