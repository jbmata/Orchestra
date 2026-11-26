# Decisión: Confianza de carpeta para Gemini CLI, activable de forma explícita

- Fecha: 2026-11-25
- Estado: sustituida por [[2026-11-25-gemini-fuera-de-la-app]]
- Procedencia: **Comprobado** (Gemini CLI 0.71.1 real en este equipo y tests) / **Fuente externa** (mensaje de Gemini CLI y su ayuda `--skip-trust`)

## Contexto
Gemini CLI 0.71.1 se niega a ejecutarse sin interacción en carpetas sin confianza: *"Gemini CLI is not running in a trusted directory… use `--skip-trust`, set `GEMINI_CLI_TRUST_WORKSPACE=true`…"* (salida 55). Confiar hace que Gemini cargue la configuración `.gemini/` del repositorio, incluidos servidores MCP, que en un proyecto ajeno pueden ejecutar código. El error llegaba a la GUI con códigos ANSI. Además, el diálogo de inicio de sesión lanzaba `gemini -p ok` en la carpeta del proyecto y fallaba por lo mismo.

## Decisión
- `GeminiAdapter::with_trusted_workspace(true)` añade `--skip-trust`. Está **desactivado por defecto**. Se activa con `--gemini-trust-workspace` (o `ORCHESTRA_GEMINI_TRUST_WORKSPACE`) mediante `OrchestraRuntime::enable_gemini_trusted_workspace`, o con la casilla «Confiar en esta carpeta (Gemini)» de la GUI, que se desmarca al cambiar de carpeta.
- Sin confianza, el adaptador reconoce el rechazo (`is_untrusted_workspace_error`) y devuelve un error claro que explica el riesgo y cómo activarlo. `strip_ansi` (`crates/agent-api`) quita los códigos de color, y `meaningful_stderr` filtra los avisos de arranque de Gemini.
- El inicio de sesión de Gemini en la GUI se ejecuta en una carpeta vacía propia (`%LOCALAPPDATA%\Orchestra\gemini-login`) con `--skip-trust`. Confiar en ella no carga ninguna configuración ajena, y el inicio de sesión ya no depende de la confianza del proyecto.

## Por qué (y alternativas descartadas)
- **Descartado: «Confiar siempre».** Ejecutaría la configuración de cualquier repositorio abierto sin que el usuario lo decida.
- **Descartado: «Solo desde Gemini».** Es seguro, pero obliga a salir de Orchestra en cada carpeta nueva, worktrees incluidos.
- Se usa `--skip-trust` y no la variable `GEMINI_CLI_TRUST_WORKSPACE`, para limitar el efecto a los procesos que lanza Orchestra con la opción activa.
