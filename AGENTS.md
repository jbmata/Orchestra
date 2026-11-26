# Instrucciones para agentes (Claude Code, Codex, otros)

Este archivo es la **fuente única**. `CLAUDE.md` solo lo importa. Edita aquí.

## Qué es el proyecto
**Orchestra** es un orquestador multiagente de IA local escrito en Rust, modular y agnóstico al proveedor, diseñado para coordinar ejecutables CLI oficiales autenticados del usuario (OpenAI Codex CLI, Anthropic Claude Code CLI, Google Antigravity CLI y futuros agentes/modelos locales) sin API keys ni interceptación de credenciales OAuth. Véase `Vault/Referencias/Arquitectura.md`.

## Memoria a largo plazo: LEE ESTO AL EMPEZAR
La memoria del proyecto vive en `Vault/` (Markdown, formato Obsidian).
1. Lee `Vault/Index.md`, luego `Vault/Estado.md` y `Vault/Pendientes.md`.
2. Para saber dónde está cada cosa, usa `Vault/Estructura.md`.
3. Antes de cambiar algo ya decidido, busca en `Vault/Decisiones/`.
4. **Si una decisión nueva contradice una anterior**: no la borres ni la reescribas, y no decidas tú en silencio.
   Avisa al usuario de la contradicción. Si confirma el cambio, crea la decisión nueva con `Sustituye a: [[anterior]]`,
   marca la anterior como `Estado: sustituida por [[nueva]]` (el resto del archivo queda como estaba, es historia)
   y actualiza `Estado.md` / `Pendientes.md` y los apartados de `Referencias/` que digan lo contrario.

### Reglas de escritura
- **Una sola memoria**: guarda todo lo que aprendas en `Vault/`, no en la memoria privada de tu herramienta. Así Claude, Codex y cualquier otro agente trabajan sobre el mismo contexto.
- Un hecho o decisión por archivo. Si existe, **actualízalo**; no dupliques.
- Fechas absolutas (AAAA-MM-DD). Nunca "ayer" ni "la semana pasada".
- Guarda el **porqué** de las decisiones, no lo que ya está en el código o en git.
- Etiqueta la procedencia: **Comprobado** / **Fuente externa** / **Supuesto**.
- Al terminar cada tarea, incluidos análisis y comprobaciones sin cambios de código: añade o actualiza
  `Vault/Diario/AAAA-MM-DD.md` y sincroniza `Estado.md`, `Pendientes.md` y las referencias afectadas antes de responder.
- Esta actualización es obligatoria aunque Cajal no esté disponible: en ese caso, edita directamente los Markdown de `Vault/` y deja constancia del uso de esta alternativa.
- La vault **enlaza** la documentación técnica existente; no la copia.
- Nunca copies a la vault credenciales ni archivos `*.local.*`.
