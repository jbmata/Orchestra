# Decisión: EventBus centralizado con esquema normalizado

- Fecha: 2026-11-25
- Estado: adoptada
- Procedencia: **Comprobado**

## Contexto
Los tres CLI emiten dialectos JSONL distintos y varios subsistemas futuros (CLI, persistencia, métricas, validator, app-server/VS Code) necesitan observar las ejecuciones en tiempo real. Véase [[Arquitectura]].

## Decisión
Centralizar eventos en `orchestra-events` mediante `EventEnvelope` + `AgentEvent` sobre `tokio::sync::broadcast`, con parsers puros por línea en cada adaptador y variante `RawDiagnostic` para no descartar silenciosamente eventos futuros desconocidos.

## Por qué (y alternativas descartadas)
- **Descartado: exponer eventos nativos de Codex (`ThreadEvent`) como contrato público**, porque acoplaría el runtime al esquema de OpenAI (que además no emite deltas de texto carácter a carácter en `codex exec --json`).
- **Ventaja**: desacople total de proveedores y alta testabilidad unitaria de cada parser.
