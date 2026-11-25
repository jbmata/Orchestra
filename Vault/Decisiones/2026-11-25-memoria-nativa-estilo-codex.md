# Decisión: Memoria nativa en Rust estilo Codex detrás del trait `MemoryStore`

- Fecha: 2026-11-25
- Estado: adoptada (confirmada explícitamente por el usuario)
- Procedencia: **Comprobado** (análisis directo de `codex-rs/memories/` y `codex-rs/ext/memories/` en commit `ebd0765`)

## Contexto
La especificación original contemplaba integrar CAJAL vía MCP como memoria transversal. Tras revisar cómo implementa memoria OpenAI Codex en producción (archivos Markdown locales + `memory_summary.md` < 10 KB + `rollout_summaries/` + tracking de uso + consolidación por diff Git sin vector DB), el usuario eligió sustituir CAJAL en Fase 2 por una implementación nativa estilo Codex, manteniendo la puerta abierta a volver a un modelo híbrido en el futuro.

## Decisión
Implementar `crates/memory` (`orchestra-memory`) con:
1. Un trait `MemoryStore` agnóstico al proveedor como única frontera del runtime.
2. `MarkdownMemoryStore` como implementación por defecto inspirada en Codex:
   - `memory_summary.md` acotado estrictamente a `< 10.000` bytes UTF-8.
   - `rollout_summaries/<slug>.md` + `raw_memories.md` con redacción automática de secretos.
   - Notas explícitas en `extensions/ad_hoc/notes/` (`remember`, `correct`, `forget`).
   - Ranking por `usage_count` y recencia, con poda de recuerdos no usados (`max_unused_days`).
   - Baseline Git local (`.git`): si no hay diff, la Fase 2 termina con coste 0 de IA (`ConsolidationPlan::UpToDate`).

## Por qué (y alternativas descartadas)
- **Descartado por ahora: CAJAL vía MCP como dependencia obligatoria en Fase 2**, por aportar poca mejora práctica frente a la sencillez, auditabilidad y bajo coste en tokens del esquema Markdown + diff Git de Codex.
- **Reversibilidad garantizada**: al estar abstraído tras `MemoryStore`, añadir en el futuro un adaptador CAJAL/MCP o un backend híbrido solo requiere implementar el trait sin modificar `runtime`, `planner` ni `cli`.
