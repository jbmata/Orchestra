# Decisión: Conversaciones en paralelo con reparto por proveedor y mapa en vivo

- Fecha: 2026-11-25
- Estado: adoptada (el usuario eligió las tres opciones recomendadas el 2026-11-25)
- Procedencia: **Comprobado** (tests de Rust y de GUI con procesos simulados y capturas revisadas)

## Contexto
El usuario quiere lanzar varias conversaciones a la vez, que Orchestra elija el agente de cada una y verlo en un mapa gráfico: lo que va en paralelo y cuándo termina cada una. Hasta ahora `run-plan` solo devolvía el informe al final y la GUI mostraba un indicador de carga.

## Decisión
- **Un único motor para todo**: unas conversaciones independientes son un plan sin dependencias. Nuevo subcomando `orchestra parallel` (prompts como argumentos o con `--file`, uno por línea). Usa el modo conversación: el prompt llega tal cual, sin el envoltorio `Task [...]`. Cada conversación queda como sesión (`session_id` en el informe).
- **Reparto**: el router elige el mejor agente para cada conversación entre los proveedores con hueco libre (`PlanRunOptions::max_per_agent`, por defecto 2 en `parallel`). Si todos están ocupados, la conversación espera a que se libere uno (`AgentSlots`, con `Notify`). Ante un fallo se mantiene la reasignación a otro agente.
- **Progreso en vivo**: `SchedulerEvent` (`plan_started`, `task_attempt_started`, `task_agent_assigned`, `task_activity` con cada `AgentEvent`, `task_attempt_failed`, `task_finished`, `plan_finished`) mediante un observador opcional (`DagScheduler::with_observer`). La CLI lo emite con `--events` en `run-plan` y `parallel`, una línea JSON por evento y al final `plan_report`.
- **GUI**: modo **Conversaciones en paralelo** y `desktop/PlanMapView.cs`, con dos pestañas, **Grafo** (nodos por estado y flechas de dependencia) y **Carriles por agente** (línea de tiempo). A la derecha, el detalle de lo seleccionado con su salida en vivo. Al terminar aparece un aviso con sonido. **Ejecutar plan** usa el mismo mapa.

## Por qué (y alternativas descartadas)
- **Descartado: un motor aparte para las conversaciones.** El scheduler ya resolvía concurrencia, reintentos, reasignación y worktrees.
- **Descartado: "siempre el mejor agente"** (concentra la carga y los límites de uso) y **"reparto equilibrado"** (ignora la idoneidad de cada agente).
- El agente se elige en el runner, antes de `execute` (que recibe `forced_agent`), para reservar la plaza e informar del agente antes de empezar. Los criterios de enrutado son los mismos que en `execute` (`allow_unknown_auth` por defecto).
- Canal sin límite para el observador: la interfaz nunca frena al scheduler. Hay pocos eventos, salvo los deltas de texto.
- **Límite conocido**: al terminar una tarea, la siguiente puede ocupar la plaza unos milisegundos antes de que se emita el `task_finished` anterior. En los carriles puede verse un solapamiento mínimo. Es solo visual.
