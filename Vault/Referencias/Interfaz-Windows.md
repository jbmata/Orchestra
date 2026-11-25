# Interfaz de pruebas de Windows

Fecha: 2026-11-25. Procedencia: **Comprobado** por compilación y pruebas locales.

## Abrir y compilar

- Ejecutable preparado: `dist/Orchestra/Orchestra-Desktop.exe`. Mantener `orchestra.exe` junto al lanzador; las instrucciones también están en `dist/Orchestra/LEEME.txt`.
- Reconstrucción desde la raíz: `./desktop/build.ps1`. `-Release` genera una CLI optimizada; el paquete actual utiliza la compilación de desarrollo.
- La interfaz usa **WPF nativo de .NET Framework 4.x** en Windows (tema oscuro tipo IDE, barra de título oscura vía DWM, icono vectorial propio y selector moderno de carpetas `IFileOpenDialog`). La compilación necesita el compilador incluido en Windows y el toolchain Rust GNU ya usado por el proyecto. No añade dependencias al workspace Rust ni DLLs externas.
- Fuente y prueba: `desktop/OrchestraGui.cs`, `desktop/GuiTests.cs`, `desktop/test.ps1`.

## Primera validación manual

1. Abrir el ejecutable y elegir una copia de prueba del proyecto con **Examinar**.
2. Pulsar **Detectar agentes**. Basta un CLI oficial instalado y autenticado para la primera tarea; después se comprueban los demás proveedores.
3. Para autenticar, elegir un proveedor y pulsar **Iniciar sesión**. El flujo ocurre en su terminal oficial; volver a detectar después. El panel no instala proveedores ni solicita API keys.
4. Mantener **Solo lectura** y ejecutar la petición inicial para revisar la respuesta y el **Registro**. Comprobar también una cancelación y un error.
4b. Pulsar **Ágora** para que todos los proveedores disponibles debatan la propuesta en modo solo lectura (ronda 1 independiente, ronda 2 de réplicas cruzadas y síntesis final; si eliges un proveedor en el desplegable, actúa como moderador preferido). Requiere al menos dos proveedores disponibles por defecto.
5. Pulsar **Planificar**, revisar las tareas y sus criterios, y después **Ejecutar plan**. Esta ejecución necesita Git con al menos un commit, usa dos tareas concurrentes, un reintento y un worktree por tarea; rechaza carpetas que no cumplan el requisito. Los worktrees con cambios quedan en `.orchestra/worktrees/` para revisión y el panel WPF muestra sus rutas y los errores de las tareas; los worktrees vacíos se eliminan. **Límite actual**: las tareas dependientes reciben el texto previo, pero no los archivos modificados en otros worktrees; véanse [[Limitaciones]] y [[Pendientes]] (**Comprobado** por código).
5b. **Conversaciones en paralelo**: una conversación por línea y **Lanzar en paralelo**. Orchestra elige el agente de cada una, con el máximo por proveedor del selector. El mapa en vivo tiene las pestañas **Grafo** y **Carriles por agente**. Al pulsar un elemento se ve su salida a la derecha. Al terminar aparece un aviso. Con **Permitir cambios** se usan worktrees y la carpeta debe ser un repositorio Git con un commit. Véase [[2026-11-25-conversaciones-paralelo-mapa-vivo]].
6. Elegir **Permitir cambios** si las tareas deben editar archivos. El panel aplica la opción de permisos a todas las tareas del plan, con timeout de cinco minutos por tarea. Los modos de permisos de los proveedores no son una garantía uniforme de sandbox OS; véase [[Limitaciones]].
7. **Sesiones** y **Memoria** consultan los datos de la carpeta elegida. **Validar Rust** ejecuta `cargo check`, `cargo test` y `cargo clippy`: requiere `Cargo.toml`, Cargo y `stable-x86_64-pc-windows-gnu`.

## Evidencia automática y límites

- `./desktop/test.ps1`: **19 comprobaciones pasadas**, incluidas las de argumentos Windows, streaming, Ágora, planes, conversaciones paralelas, mapa en vivo, resúmenes, permisos, sesiones, memoria, errores y cancelación. Se revisaron las capturas `target/gui-map-graph.png` y `target/gui-map-lanes-running.png`; muestran procesos simulados (**Comprobado**, 2026-11-25).
- La revisión independiente actual pasa **63/63 tests Rust sin exclusiones** y Clippy con `-D warnings` sin avisos. El fallo histórico de terminación queda resuelto. El SHA-256 de la CLI empaquetada coincide con `target/debug/orchestra.exe`. `target/desktop-validation.json` corresponde a una ejecución anterior del paquete con 43 tests, no a esta revisión (**Comprobado**, 2026-11-25).
- Diagnóstico de este entorno: Codex CLI encontrado, autenticación reportada como no iniciada; Claude y Gemini no encontrados en `PATH`. Esto no verifica cuentas de otros entornos o terminales.
- No se han ejecutado tareas reales de IA con este panel. La revisión visual del escritorio del usuario y las pruebas manuales completas con sus cuentas siguen pendientes.
- La cancelación gráfica termina el árbol CLI mediante Job Object, sin registrar el turno incompleto. La alternativa cooperativa queda para el futuro app-server.

Decisión y motivos: [[2026-11-25-interfaz-wpf-profesional-windows]] (sustituye a [[2026-11-25-gui-windows-para-validacion]]).
