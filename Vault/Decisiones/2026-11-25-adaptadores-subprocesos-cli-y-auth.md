# Decisión: Adaptadores mediante subprocesos CLI oficiales y aislamiento de auth

- Fecha: 2026-11-25
- Estado: adoptada; la parte de Gemini, sustituida por [[2026-11-25-gemini-fuera-de-la-app]]
- Procedencia: **Comprobado** (Codex vía código fuente) / **Fuente externa** (documentación oficial de Claude Code CLI y Gemini CLI)

## Contexto
Orchestra debe coordinar Codex, Claude Code y Gemini utilizando las cuentas personales autenticadas del usuario, sin API keys ni extracción de tokens OAuth. Véase [[Arquitectura]] y [[Limitaciones]].

## Decisión
Cada proveedor implementa el trait object-safe `AgentBackend` (`crates/agent-api`) ejecutando su CLI oficial en modo headless JSONL (`codex exec --json`, `claude -p --output-format stream-json`, `gemini -p --output-format stream-json`) y delegando por completo la gestión de credenciales OAuth a cada herramienta.

## Por qué (y alternativas descartadas)
- **Descartado: clientes HTTP propios o lectura de almacenes OAuth locales** (`~/.codex`, `~/.claude`, `~/.gemini`), porque viola los requisitos de seguridad y términos de uso de cada proveedor.
- **Limitación documentada**: Gemini CLI no expone un subcomando universal no interactivo `auth status`, por lo que su adaptador reporta `AuthStatus::Unknown` sin inspeccionar ficheros internos y clasifica errores de login en tiempo de ejecución.
