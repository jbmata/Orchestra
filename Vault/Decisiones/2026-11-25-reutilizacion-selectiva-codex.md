# Decisión: Reutilización selectiva de OpenAI Codex (sin fork)

- Fecha: 2026-11-25
- Estado: adoptada
- Procedencia: **Comprobado** (análisis directo de `openai/codex` commit `ebd0765aafa255d63ebf690ebdffe0164dc14a0c`)

## Contexto
Se evaluó `codex-rs/` (177 crates, Rust 2024, Apache 2.0) para identificar qué piezas reutilizar directamente, cuáles adaptar y cuáles evitar por acoplamiento a OpenAI. Véase [[Arquitectura]].

## Decisión
Extraer y adaptar únicamente utilidades hoja sin dependencias internas (`async-utils` y `utils/process`) dentro de `crates/executor` conservando atribución Apache 2.0 en `NOTICE`, e invocar el binario oficial `codex` como subproceso externo desde `crates/agent-codex`.

## Por qué (y alternativas descartadas)
- **Descartado: fork completo o dependencia directa a `codex-core` / `codex-app-server` / `codex-exec` / `codex-mcp`**. En `ebd0765`, `codex-core` depende de 93 crates internos y el workspace fuerza `[patch.crates-io]` a forks internos (`crossterm`, `sqlx`, `tokio-tungstenite`, `tungstenite`, `v8`), arrastrando el motor de inferencia, auth y telemetría de OpenAI.
- **Ventaja**: compilación rápida, neutralidad total entre proveedores y respeto estricto al modelo de binarios oficiales autenticados.
