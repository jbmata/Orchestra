# Estructura del proyecto

_Última revisión: 2026-11-25_

| Carpeta | Qué contiene | Documento de referencia |
|---|---|---|
| `crates/events` | Esquema normalizado (`AgentEvent`, `EventEnvelope`) y `EventBus` (`broadcast`) | [[Arquitectura]], [[2026-11-25-event-bus-normalizado]] |
| `crates/agent-api` | Trait `AgentBackend`, `TaskEventSender` con cancelación/plazo, capacidades, `AuthStatus`, `SandboxPolicy`, detección de rate limits | [[Arquitectura]] |
| `crates/executor` | Lanzamiento de subprocesos, contención del árbol con Job Object / grupo de procesos (`process_tree.rs`), `InteractiveProcess` para protocolos por stdio, streaming JSONL, `OrCancelExt`, `backoff`, `background_command` (adaptado de Codex bajo Apache 2.0) | `NOTICE`, [[2026-11-25-reutilizacion-selectiva-codex]] |
| `crates/agent-codex` | Adaptador para OpenAI Codex CLI: `codex exec --json` (por defecto) y `codex app-server` con aprobaciones (`app_server.rs`) | [[2026-11-25-adaptadores-subprocesos-cli-y-auth]], [[2026-11-25-codex-app-server-aprobaciones]] |
| `crates/agent-claude` | Adaptador para Anthropic Claude Code CLI (`claude -p --output-format stream-json`) | [[2026-11-25-adaptadores-subprocesos-cli-y-auth]] |
| `crates/agent-gemini` | Adaptador para Google Gemini CLI (`gemini -p --output-format stream-json`) | [[2026-11-25-adaptadores-subprocesos-cli-y-auth]] |
| `crates/planner` | Planificador estructurado delegable y validador de DAG (Kahn, solapamientos) | [[Arquitectura]] |
| `crates/router` | `WeightedDeterministicRouter` y `LinUcbBanditRouter` detrás de `AgentSelector` | [[2026-11-25-router-determinista-ponderado]] |
| `crates/scheduler` | Planificador DAG concurrente sobre Tokio con reintentos, timeouts, reasignación y eventos de progreso en vivo (`SchedulerEvent`) | [[Arquitectura]] |
| `crates/sandbox` | `WorktreeManager` (Git aislado), `PolicyEngine`, `EnvironmentSanitizer` y `AuditLog` | [[Arquitectura]] |
| `crates/validator` | `ValidationPipeline` determinista (build, tests, lint, diff, archivos) + revisión cruzada | [[Arquitectura]] |
| `crates/memory` | Trait `MemoryStore` + `MarkdownMemoryStore` estilo Codex (<10 KB, diff Git, uso/poda) | [[2026-11-25-memoria-nativa-estilo-codex]] |
| `crates/sessions` | `SessionManager` multi-proveedor con persistencia JSON y transferencia de contexto (*handoff*) | [[Arquitectura]] |
| `crates/runtime` | `OrchestraRuntime`, motor de debate multiagente **Ágora** (`agora.rs`) y tests de integración end-to-end | [[Arquitectura]], [[2026-11-25-modo-agora-debate-multiagente]] |
| `crates/cli` | Binario `orchestra` (`detect`, `auth`, `route`, `run`, `agora`, `parallel`, `plan`, `run-plan`, `validate`, `worktree`, `memory`, `sessions`) | `README.md` |
| `.cargo/` | Configuración de compilación para target `x86_64-pc-windows-gnu` autocontenido | [[cli-proveedores-y-codex]] |
| `desktop/` | Interfaz WPF, mapa en vivo (`PlanMapView.cs`), instalación oficial de proveedores (`Install-Provider.ps1`), compilación y pruebas automáticas (`GuiTests.cs`, `Test-Installers.ps1`); invoca la CLI Rust | [[Interfaz-Windows]], [[2026-11-25-interfaz-wpf-profesional-windows]], [[2026-11-25-instalacion-cli-desde-gui]] |
| `dist/Orchestra/` | Paquete local generado e ignorado por Git: GUI, CLI y avisos de licencia | [[Interfaz-Windows]] |
| `Vault/` | Documentación técnica, arquitectura, decisiones, estado, pendientes, referencias y diario (Obsidian) | [[Index]] |
| `.git/` | Historial Git local en `main`, sin remoto; código, tests y Vault versionados. Datos de ejecución y compilados excluidos mediante `.gitignore` | [[Estado]] |

## Archivos .md del proyecto
- `README.md` — resumen y guía de uso rápido
- `AGENTS.md` / `CLAUDE.md` — instrucciones para agentes
- `Vault/Index.md`, `Vault/Estado.md`, `Vault/Estructura.md`, `Vault/Pendientes.md`
- `Vault/Referencias/Arquitectura.md`, `Vault/Referencias/Limitaciones.md`, `Vault/Referencias/cli-proveedores-y-codex.md`
- `Vault/Decisiones/*.md`
- `Vault/Diario/*.md`

## Archivos sensibles (nunca a la vault ni a commits)
- `.env` y cualquier `*.local.*`
- `.orchestra/` (sesiones, memorias locales, worktrees y audit log del usuario, ignorado en `.gitignore`)
- Credenciales OAuth de los proveedores externos (`~/.codex/`, `~/.claude/`, `~/.gemini/`, llaveros del SO): el orquestador nunca debe leerlos ni copiarlos.
