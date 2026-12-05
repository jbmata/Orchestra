# Contrato de la interfaz de Orchestra · versión 1

El servidor se inicia con `orchestra-server --workspace <carpeta>`; la carpeta se fija al arrancar. Entrada y salida usan JSON UTF-8 delimitado por LF. `stdout` solo contiene protocolo; los diagnósticos van a `stderr`. Máximo 1 MiB por trama, sin lotes. Los clientes usan identificadores `u32` o cadenas; esta primera versión solo procesa llamadas con identificador y descarta notificaciones entrantes. No abre puertos.

Primera petición:

```json
{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol_version":1}}
```

| Método | Parámetros | Resultado |
|---|---|---|
| `initialize` | `protocol_version` | Versión de protocolo, servidor y carpeta |
| `agents/list` | `{}` | Proveedores instalados, estado de autenticación (sin datos de cuenta) y `known_models` |
| `tasks/start` | `prompt`, `agent`, `model`, `effort`, `session_id`, `sandbox` (`read-only` \| `workspace-write`) | `run_id` |
| `agora/start` | `prompt`, `rounds`, `moderator`, `effort` (siempre en modo solo lectura) | `run_id` |
| `plan/start` | `prompt`, `planner_agent`, `model`, `effort`, `sandbox`, `use_worktrees`, `max_concurrency`, `max_per_agent`, `idle_timeout_secs`, `enforce_file_scope` | `run_id` |
| `worktrees/apply` | `target` (ruta de worktree o SHA de commit aislado) | `applied_sha` |
| `tasks/cancel` | `run_id` | `cancelled` |

El inicio devuelve su respuesta antes de emitir notificaciones `task/event`. Estas llevan `run_id` y `type`: `text` (con `delta`), `status`, `agora_completed` (síntesis y rondas), `graph_started` (nodos/dependencias/oleadas), `graph_node_updated` (estado/salida/worktree/commit por nodo) o `finished` (texto final, sesión o error). El cliente debe correlacionar los eventos por ejecución. El resultado final sustituye al texto provisional. Los retrasos que causen pérdida de eventos se anuncian; no se pierde deliberadamente el resultado final.

Se exige inicialización compatible. Un segundo inicio mientras hay tarea devuelve `-32001`; antes de inicializar, `-32000`. Parámetros inválidos: `-32602`; método desconocido: `-32601`; trama inválida: `-32600`; JSON malformado: `-32700`. Los prompts vacíos o mayores de 64 KiB se rechazan. No se aceptan rutas de trabajo ni permisos `full-access`: el servidor fija carpeta, solo admite `read-only` o `workspace-write` (por defecto `read-only`, y Ágora siempre fuerza `read-only`) y timeout de 300 segundos. Solo se pueden seleccionar los backends registrados en el runtime.

EOF cancela la tarea y espera hasta diez segundos a su limpieza. Un cliente que deja de leer provoca cierre tras diez segundos de escritura bloqueada. Un mensaje demasiado grande provoca error/cierre. El aislamiento real depende de los CLI; el contrato no promete sandbox OS para todos ellos.

`ts-rs` genera los tipos de TypeScript a partir de las estructuras Rust. Desde `vscode-extension`, ejecutar `npm run generate`; un test de Rust detecta tipos guardados desactualizados.
