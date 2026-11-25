# Decisión: Modo Ágora para debate multiagente sobre propuestas

- **Fecha:** 2026-11-25
- **Estado:** Aceptada
- **Procedencia:** **Comprobado** (implementado y verificado con tests de runtime, CLI y GUI)

## Contexto
El usuario solicitó una opción llamada **Ágora** (`agora`) donde todos los agentes disponibles discutan una propuesta antes de decidir o ejecutar cambios en el proyecto.

## Decisión
Implementar el motor de deliberación multiagente en `crates/runtime/src/agora.rs` y exponerlo tanto en la CLI (`orchestra agora <propuesta>`) como en la interfaz de Windows (`desktop/OrchestraGui.cs`, botón **Ágora**):

1. **Participantes automáticos o explícitos**: por defecto detecta todos los agentes instalados y autenticados (o con estado de auth `unknown` si está permitido) y exige un mínimo configurable (`--min-agents`, por defecto `2`) para evitar presentar un monólogo como debate.
2. **Protocolo multi-ronda en modo solo lectura (`SandboxPolicy::ReadOnly`)**:
   - **Ronda 1 (`Opening`)**: todos los agentes analizan la propuesta en paralelo e independientemente (sin sesgo de anclaje entre sí), recibiendo opcionalmente el resumen de memoria del proyecto.
   - **Rondas 2..N (`Rebuttal`, por defecto 2 rondas, máximo 5)**: cada agente recibe la transcripción etiquetada de las rondas anteriores (distinguiendo su propia intervención) y debate directamente argumentos, objeciones y trade-offs de los demás.
   - **Síntesis final (`AgoraSynthesis`, opcional con `--no-synthesis`)**: un moderador (`--moderator` o primer participante con éxito en la última ronda) consolida consensos, discrepancias, riesgos críticos y próximos pasos, y guarda la síntesis en `MemoryStore`.
3. **Tolerancia a fallos parciales**: si un agente falla o sufre rate-limit en una ronda, su error queda registrado en `AgoraContribution` y el debate continúa con el resto mientras al menos uno responda; solo falla la ronda si fallan todos.

## Motivo
Separar la deliberación arquitectónica (solo lectura, multi-perspectiva, auditable) de la ejecución de cambios evita modificaciones prematuras y aprovecha el valor real de coordinar múltiples proveedores CLI distintos.

## Referencias
- `crates/runtime/src/agora.rs`
- `crates/cli/src/main.rs`
- `desktop/OrchestraGui.cs`
- [[Interfaz-Windows]]
- [[2026-11-25]]
