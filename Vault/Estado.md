# Estado

_Última actualización: 2026-11-25_

## Resumen
- **Fase 1 (MVP) y Fase 2 implementadas**; la última revisión pasa toda la suite en Windows. Quedan pendientes la propagación de archivos entre tareas aisladas dependientes y la validación con proveedores reales (**Comprobado**).
- El Cargo Workspace cuenta con **15 crates operativos** (`events`, `agent-api`, `executor`, `agent-codex`, `agent-claude`, `agent-gemini`, `planner`, `router`, `scheduler`, `sandbox`, `validator`, `memory`, `sessions`, `runtime`, `cli`), licencia Apache 2.0 y atribución en `NOTICE` (**Comprobado**).
- **Fase 2 incorporada**:
  - `planner`: descomposición delegable en cualquier agente + validación estricta de DAG (ciclos por Kahn, dependencias, solapamiento de archivos en paralelo).
  - `scheduler`: ejecución DAG concurrente sobre Tokio con prioridades, límites de concurrencia (`Semaphore`), reintentos con backoff, timeouts, cancelación y **reasignación automática a otro agente** ante fallos/rate-limits.
  - `sandbox`: aislamiento con Git Worktrees endurecido (scrubbing de `GIT_*` + desactivación de hooks como en `codex-rs/worktree/src/git.rs`), `PolicyEngine` de comandos y rutas de credenciales, `EnvironmentSanitizer` y `AuditLog`.
  - `validator`: pipeline determinista prioritario (`cargo check`/`test`/`clippy`, `git status` scope, aserciones de archivos) + revisión cruzada estructurada entre agentes distintos.
  - `memory`: memoria nativa local estilo Codex detrás del trait extensible `MemoryStore` (`memory_summary.md` < 10 KB, `rollout_summaries/`, `ad_hoc/notes/`, tracking de uso/caducidad y diff Git con coste 0 cuando no hay cambios). Véase [[2026-11-25-memoria-nativa-estilo-codex]].
  - `router`: añadido `LinUcbBanditRouter` (Contextual Multi-Armed Bandit) intercambiable con `WeightedDeterministicRouter` mediante el flag `--bandit`.

- **Modo Ágora (`agora`) incorporado**: deliberación multiagente en modo solo lectura (`crates/runtime/src/agora.rs`, `orchestra agora` en CLI y botón **Ágora** en la GUI Windows) con rondas paralelas de posturas iniciales + réplicas cruzadas + síntesis final del moderador; ver [[2026-11-25-modo-agora-debate-multiagente]] (**Comprobado**).

## Entorno de compilación local
- Compilación autocontenida verificada con `cargo +stable-x86_64-pc-windows-gnu` (`.cargo/config.toml` con `-C link-self-contained=yes`) (**Comprobado**).

## Última verificación de fiabilidad
- El 2026-11-25 se cerraron los tres hallazgos residuales: envíos de eventos sujetos a cancelación y plazo en los tres adaptadores, timeout de probes que incluye lectura de salidas, y rechazo de sandbox OS no verificado en Claude en todas las plataformas (**Comprobado** por código y regresiones en Windows).
- **Revisión independiente del estado actual, 2026-11-25**: `cargo +stable-x86_64-pc-windows-gnu test --workspace --offline` pasa **63/63**, sin exclusiones. Pasan las tres regresiones de timeout, canales heredados y nieto huérfano; el fallo anterior de terminación queda resuelto con [[2026-11-25-contencion-procesos-job-object]]. Clippy con `--workspace --all-targets --offline -- -D warnings` pasa sin avisos; `desktop/test.ps1` pasa **19/19** (**Comprobado** en esta revisión, Windows).
- El transporte opcional `codex app-server` y sus aprobaciones mediante `PolicyEngine` están implementados y probados con un servidor simulado; siguen pendientes las pruebas del protocolo con Codex real ([[2026-11-25-codex-app-server-aprobaciones]]).
- **Instalación de CLI implementada**: el proveedor ausente muestra **Instalar**, ejecuta `Install-Provider.ps1` con registro/cancelación, comprueba versión, refresca PATH y repite la detección antes de ofrecer **Login**. Codex/Claude usan sus instaladores oficiales y Gemini npm, con Node.js LTS mediante WinGet si hace falta. Paquete reconstruido; **29 comprobaciones GUI y 9 del script** pasadas con efectos externos simulados. Falta validar descargas/instalación reales. Véase [[2026-11-25-instalacion-cli-desde-gui]] (**Comprobado** / **Fuente externa** para los métodos oficiales).
- **Conversaciones en paralelo y mapa en vivo (2026-11-25)**: `orchestra parallel`, `--events` en `run-plan`, límite por proveedor y vista de mapa en la GUI con dos pestañas, Grafo y Carriles por agente ([[2026-11-25-conversaciones-paralelo-mapa-vivo]]). Suite Rust **63/63**, Clippy sin avisos, GUI **19/19** comprobaciones y capturas revisadas (**Comprobado** con procesos simulados).
- El hash SHA-256 de la CLI empaquetada coincide con `target/debug/orchestra.exe`. Revisadas las capturas `target/gui-map-graph.png` y `target/gui-map-lanes-running.png`; representan procesos simulados (**Comprobado**).
- Continúan pendientes las pruebas con cuentas reales y la ejecución de la suite en Linux/macOS. Claude funciona con modos de permisos, pero `native_sandbox=false` y `require_os_sandbox=true` devuelve `UnsupportedSandbox`; véase [[Limitaciones]] (**Comprobado** por código).
- La actualización de la Vault tras cada tarea queda fijada en `AGENTS.md`. Esta puesta al día se hizo directamente en Markdown porque Cajal no estaba disponible (**Comprobado**).

## Análisis general — 2026-11-25
- **Corregidos el 2026-11-25**: rechazo de planes sin aislamiento, conservación de worktrees con cambios, carpeta inicial de la GUI y presentación de errores/rutas en WPF. Sigue pendiente la persistencia de sesiones antes de validar agente/backend. Además, cada tarea aislada parte del `HEAD` original: el scheduler transmite texto de sus dependencias, pero no sus archivos, por lo que las tareas de implementación dependientes no reciben los cambios previos (**Comprobado** por lectura del flujo; falta una regresión específica).
- Los fallos históricos de procesos quedan recogidos en el diario; las regresiones pasan con la contención nueva. El proyecto está bajo **Git local, rama `main`, con un commit inicial** que incluye código, tests, documentación y Vault. Se excluyen compilados, distribución, datos `.orchestra/`, archivos `.env*` y `*.local.*`. No hay remoto configurado. Sigue pendiente la validación de tareas con CLI reales. Se considera un prototipo funcional listo para pruebas controladas; conviene validar un flujo real completo antes de ampliar funciones (**Comprobado** para pruebas/Git; valoración técnica para la prioridad). Véase [[2026-11-25]].

## Enlaces clave
- [[Interfaz-Windows]] — WPF con instalación de CLI, Ágora, planes y conversaciones en paralelo, mapa con grafo/carriles y detalle de salida. **29 comprobaciones de GUI y 9 del instalador** pasadas, captura actual revisada y paquete reconstruido (**Comprobado** con simulaciones).
- [[Estructura]]
- [[Pendientes]]
- [[Arquitectura]]
- [[cli-proveedores-y-codex]]
- [[2026-11-25]]
