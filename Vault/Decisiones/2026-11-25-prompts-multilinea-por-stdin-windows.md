# Decisión: Pasar prompts multilínea por stdin para compatibilidad con `.cmd` en Windows

- Fecha: 2026-11-25
- Estado: adoptada
- Procedencia: **Comprobado** (descubierto por el test de integración en Windows con wrappers `.cmd`)

## Contexto
En Windows, los CLI distribuidos por npm (`claude.cmd`, `gemini.cmd`, `codex.cmd`) son wrappers batch. Al transferir contexto entre proveedores (*handoff*), los prompts contienen saltos de línea (`\n`). Por la mitigación de CVE-2024-24576 (*BatBadBut*) en Rust `std::process::Command`, pasar argumentos con `\n` a un `.cmd`/`.bat` falla al lanzar el proceso con `batch file arguments are invalid`.

## Decisión
Cuando `request.prompt` contiene `\n` o `\r`, los tres adaptadores envían el prompt por `stdin` (`ProcessSpec::stdin_payload`) usando las modalidades soportadas por cada CLI:
- Codex: `codex exec ... -` (verificado en `codex-rs/exec/src/cli.rs`).
- Claude Code: `claude -p --output-format stream-json ...` leyendo de `stdin`.
- Gemini CLI: `gemini -p "" --output-format stream-json ...` leyendo de `stdin`.

## Por qué (y alternativas descartadas)
- **Descartado: aplanar o eliminar saltos de línea del prompt**, porque destruye formato de código, bloques markdown y legibilidad del contexto transferido.
- **Ventaja**: evita errores de lanzamiento en Windows con wrappers `.cmd` y también evita límites de longitud de línea de comandos en prompts extensos.
