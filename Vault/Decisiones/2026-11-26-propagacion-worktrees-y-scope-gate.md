# Propagación de archivos entre worktrees dependientes y Scope Gate de `affected_files`

Fecha: 2026-11-26. Estado: adoptada e implementada. Procedencia: **Comprobado** por código y tests en Windows.

## Decisión y motivo

Para cerrar los dos límites residuales de la coordinación multiagente en paralelo ([[2026-11-26-planificador-rtos-recursos-watchdog]] y [[Limitaciones]]), se implementan dos mecanismos complementarios sin depender de aislamiento específico de SO por archivo:

1. **Propagación de archivos `A → B` y fusión multi-dependencia en worktrees (`crates/sandbox`, `crates/scheduler`, `crates/runtime`, `crates/cli`)**:
   - Al completar una tarea con cambios en un worktree aislado, `WorktreeManager::commit_snapshot` empaqueta cambios no commiteados en un commit detached local (`Orchestra <orchestra@local>`, sin tocar la rama del usuario) y expone `result_commit: Option<String>` en `TaskAttemptSuccess` / `TaskRunRecord`.
   - `DagScheduler` propaga `dependency_commits` (incluso de forma transitiva a través de tareas intermedias de solo lectura sin cambios).
   - Al crear el worktree de una tarea dependiente, `RuntimeTaskRunner` nace desde el primer snapshot (`base_ref`) y fusiona el resto con `WorktreeManager::merge_commits` (merge 3-way automático cuando hay múltiples padres paralelos; si hay conflicto real de Git, aborta el merge limpiamente e informa de los archivos en conflicto).
   - Se añade `orchestra worktree apply <ruta-o-sha>` (`WorktreeManager::apply_commit_to_repo`) para aplicar de forma controlada (`git cherry-pick --no-commit`) el snapshot elegido al repositorio local sin alterar el historial hasta que el usuario revise y haga commit.

2. **Doble capa de cumplimiento de alcance (`affected_files`)**:
   - **Capa A — *Scope Gate* post-ejecución (todos los proveedores)**: en worktrees con `enforce_file_scope = true` (activo por defecto en `PlanRunOptions`, desactivable con `--allow-out-of-scope` en `run-plan`), `WorktreeManager::out_of_scope_files` comprueba los archivos modificados respecto al `HEAD` previo a la tarea (tras merges de dependencias) y rechaza el intento si tocó archivos fuera de `affected_files`, conservando el worktree para inspección y evitando que contamine tareas descendientes ni el repo principal.
   - **Capa B — Bloqueo en vivo (`PolicyApprovalHandler`)**: `OrchestraRuntime::execute` registra el alcance temporal por `task_id` (`RunTaskRequest.allowed_write_paths`) para que `PolicyApprovalHandler` evalúe cada `ApprovalRequest::FileChange` mediante `PolicyEngine::evaluate_write_scope` y deniegue escrituras fuera de alcance antes de tocar el disco (con registro en `audit.jsonl`).

## Verificación

- `crates/sandbox`: nuevo test `snapshot_merge_scope_gate_and_apply_work_end_to_end` (5/5 tests).
- `crates/runtime/tests/integration_tests.rs`: 3 regresiones nuevas (`regression_worktree_propagates_files_across_dependent_tasks`, `regression_worktree_scope_gate_rejects_edits_outside_affected_files`, `regression_policy_approval_handler_enforces_live_write_scope`) (24/24 tests de integración).
- Suite completa Rust (**95/95 tests**, ejecutando `orchestra-executor` con `--test-threads=1` dentro del sandbox para evitar contención de arranque de PowerShell), Clippy `--workspace --all-targets --offline -- -D warnings` sin avisos de código y paquete `dist/Orchestra/` reconstruido. Véanse [[Estado]], [[Pendientes]], [[Limitaciones]] y [[2026-11-26]].
