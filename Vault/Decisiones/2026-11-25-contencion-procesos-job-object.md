# Decisión: Contener el árbol de procesos con Job Object (Windows) y grupo de procesos (Unix)

- Fecha: 2026-11-25
- Estado: adoptada (pedida por el usuario el 2026-11-25)
- Procedencia: **Comprobado** (tests en Windows) / **Supuesto** (rama Unix, no compilada ni probada aquí)

## Contexto
`terminate_process_tree` usaba `taskkill /PID /T /F` y `pkill -KILL -P`. Ambos recorren el árbol siguiendo al proceso padre, así que no llegan a un nieto cuyo padre (por ejemplo, un wrapper `.cmd`) ya terminó. Dos tests de `orchestra-executor` fallaban por eso. Véase [[2026-11-25]].

## Decisión
`crates/executor/src/process_tree.rs` (`ProcessTree`), según el patrón de `codex-rs/utils/pty`:
- **Windows**: cada CLI entra, nada más lanzarse, en un Job Object con `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. Al cancelar o vencer el plazo se llama a `TerminateJobObject`. Al cerrar el handle, también mueren los descendientes que sigan vivos tras una salida normal.
- **Unix**: `process_group(0)` al lanzar y `kill -KILL -- -<pgid>` al terminar.
- `taskkill` / `pkill -P` se conservan como respaldo si no se puede crear el Job.
- Para usar `windows-sys` 0.61 (ya estaba en `Cargo.lock`), el crate `orchestra-executor` pasa de `unsafe_code = "forbid"` a `"deny"`. Solo el módulo `process_tree::windows_job` lo permite con `#[allow(unsafe_code)]`, y cada bloque lleva su justificación `SAFETY`. El resto del workspace sigue con `forbid`.

## Por qué (y alternativas descartadas)
- **Descartado: ampliar los márgenes de los tests.** El fallo era real: un descendiente sobrevivía al timeout.
- **Descartado: crates seguros de terceros** (`win32job`, `process-wrap`), porque no estaban en la caché local y la compilación es sin conexión.
- **Descartado: crear el proceso suspendido** para cerrar la carrera entre `spawn` y la asignación al Job. `std` no expone el handle del hilo. La ventana es de microsegundos y un wrapper tarda mucho más en lanzar su primer descendiente.
- **Límite**: en Unix no se matan los descendientes que sobreviven a una salida normal; solo al cancelar o vencer el plazo.
