# Planificador DAG con patrones de RTOS (locks atómicos por archivo, herencia de prioridad, aging y watchdog)

Fecha: 2026-11-26. Estado: adoptada e implementada. Procedencia: **Comprobado** por código y tests en Windows.

## Decisión y motivo

Antes de este cambio, `DagScheduler` (`crates/scheduler/src/lib.rs`) solo disponía de `can_run_in_parallel = false` (`exclusive_running`), un bloqueo global de todo el plan, y `planner` únicamente emitía avisos `parallel_file_overlap` sin impedir escrituras concurrentes sobre el mismo archivo. Además, las tareas se ordenaban solo por prioridad estática (expuesto a inversión de prioridad e inanición) y el timeout era únicamente un plazo total fijo sin detectar agentes colgados en silencio.

Se incorporan cuatro patrones clásicos de planificadores RTOS en `orchestra-scheduler`, `orchestra-runtime` y `orchestra-cli`:

1. **Locks atómicos multi-recurso estilo RwLock sobre `affected_files` (`enforce_resource_locks = true` por defecto)**:
   - Normalización de rutas (separadores, `./`, barras finales; insensible a mayúsculas en Windows).
   - Múltiples tareas `ReadOnly` comparten lectura concurrente sobre los mismos archivos; cualquier tarea con política de escritura exige acceso exclusivo (ni otros escritores ni lectores en esos archivos).
   - Adquisición *all-or-nothing* antes de lanzar la tarea: rompe la condición de *Hold-and-Wait*, haciendo matemáticamente imposibles los *deadlocks*, mientras las ramas sobre archivos disjuntos siguen ejecutándose en paralelo.
2. **Herencia de prioridad hacia atrás en el DAG (`enable_priority_inheritance = true` por defecto)**:
   - Recorrido inverso de `validated.waves` para que todo prerrequisito herede al menos la máxima prioridad efectiva de sus dependientes, evitando inversión de prioridad en el camino crítico.
3. **Aging contra inanición y reserva de recursos (`aging_threshold = 2` por defecto)**:
   - Cada vez que una tarea lista se difiere, incrementa su contador de diferimientos y suma `defer_count / aging_threshold` a su prioridad efectiva (rompiendo empates por mayor espera); además, un escritor diferido reserva sus recursos en la pasada actual para que tareas posteriores menos prioritarias no se le cuelen.
4. **Watchdog de progreso / *liveness* (`TaskHeartbeat` + `default_idle_timeout_ms`)**:
   - `TaskAttemptContext.heartbeat` se alimenta lock-free en `RuntimeTaskRunner` con cada `EventEnvelope` emitido por el adaptador (`TextDelta`, `ToolCallStarted`, `FileChanged`, etc.). Si se configura `--idle-timeout` / `default_idle_timeout_ms` y una tarea queda en silencio durante esa ventana, se cancela antes del timeout duro y queda marcada como reintentable para reasignación automática a otro proveedor.

## Límites y alternativas descartadas

- **Descartado**: *time-slicing* preemptivo (incompatible con sesiones/estado remoto de CLI de IA) y algoritmos EDF/RMA basados en WCET exacto (duración estocástica en LLMs).
- **Límite real**: los locks de recursos operan sobre los `affected_files` declarados en el plan; no restringen a nivel de kernel si un agente ignora el plan y escribe fuera de lo declarado (para eso siguen existiendo los Git worktrees aislados y `PolicyEngine`).
- En `run-plan` puede desactivarse el bloqueo de recursos con `--no-resource-locks`; tanto `run-plan` como `parallel` aceptan `--idle-timeout <SECS>`.

## Verificación

- 4 tests unitarios nuevos en `crates/scheduler/src/lib.rs` (locks RwLock sobre rutas normalizadas, herencia de prioridad en DAG, aging contra inanición ante llegadas continuas y watchdog de progreso con reasignación) + 1 test de integración en `crates/runtime/tests/integration_tests.rs` verificando serialización real de escritores solapados.
- Suite completa del workspace Rust, Clippy `-D warnings` y `desktop/build.ps1` en verde. Véanse [[Estado]], [[Pendientes]], [[Limitaciones]] y [[2026-11-26]].
