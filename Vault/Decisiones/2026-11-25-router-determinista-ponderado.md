# Decisión: Router determinista ponderado con perfiles neutrales actualizables

- Fecha: 2026-11-25
- Estado: adoptada
- Procedencia: **Comprobado**

## Contexto
El orquestador no debe asumir de forma fija qué proveedor es mejor para cada tarea, y debe preparar la evolución hacia Contextual Multi-Armed Bandits. Véase [[Arquitectura]].

## Decisión
Definir el trait `AgentSelector` con una implementación inicial `WeightedDeterministicRouter` basada en filtrado duro previo (instalación, autenticación, capacidades, cuota) y puntuación ponderada normalizada con perfiles neutrales (`0.5`) actualizables tras cada ejecución mediante `record_outcome`.

## Por qué (y alternativas descartadas)
- **Descartado: reglas heurísticas hardcodeadas por proveedor**, porque contradicen la independencia de proveedor y dificultan evaluar resultados experimentales reales.
- **Ventaja**: decisiones auditables (`RoutingDecision` con `ScoreBreakdown` y motivos de rechazo) y reproducibles mediante desempate determinista.
