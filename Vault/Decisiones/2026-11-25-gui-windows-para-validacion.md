# Decisión: Panel nativo de Windows para validar Orchestra

- Fecha: 2026-11-25
- Estado: sustituida por [[2026-11-25-interfaz-wpf-profesional-windows]]
- Procedencia: **Comprobado** (petición del usuario y compilación/pruebas locales)

## Contexto
El usuario necesita un ejecutable con GUI para probar los proveedores y el flujo multiagente antes de continuar ampliando el proyecto. El runtime y la CLI ya existen; no había interfaz gráfica implementada.

## Decisión
Añadir `desktop/OrchestraGui.cs`, un panel de Windows Forms compilado con el compilador .NET Framework instalado en Windows. El panel invoca `orchestra.exe` con argumentos escapados y consume sus eventos JSONL; el motor permanece en Rust.

El paquete se genera con `desktop/build.ps1` en `dist/Orchestra/`, con el lanzador gráfico y la CLI juntos. La cancelación usa un Job Object de Windows con cierre de procesos descendientes; la ejecución de planes exige worktrees separados y aplica los permisos elegidos a todas las tareas.

## Por qué y alternativas descartadas
- Reutilizar la CLI permite probar el motor existente sin duplicar routing, memoria, planificación ni autenticación.
- Se descartó añadir un framework gráfico o una cadena de herramientas web para esta primera interfaz de pruebas: el equipo ya dispone de Windows Forms y su compilador.
- `taskkill` resultó demasiado lento en la prueba de cancelación del panel; el Job Object permitió detener el proceso y su descendiente dentro del límite de cinco segundos de la regresión.
- La extensión de VS Code y el app-server siguen pendientes; este panel de validación no sustituye esa hoja de ruta.

## Límites
- Es una interfaz para Windows. La CLI sigue siendo un archivo separado que debe permanecer junto al lanzador.
- Cancelar termina el proceso CLI: no se registra el turno incompleto. Cuando exista app-server, podrá usarse su cancelación cooperativa.
- Las integraciones con proveedores reales requieren instalación y login oficiales. Las pruebas automatizadas del panel utilizan procesos simulados.

Guía: [[Interfaz-Windows]].
