# Decisión: Interfaz nativa profesional WPF (modo oscuro) para Windows

- Fecha: 2026-11-25
- Estado: adoptada
- Sustituye a: [[2026-11-25-gui-windows-para-validacion]]
- Procedencia: **Comprobado** (petición explícita del usuario y verificación visual/automática en Windows)

## Contexto
El panel inicial de Windows Forms tenía un aspecto visual anticuado y poco profesional. El usuario solicitó rehacer la interfaz para que se integre profesionalmente en el escritorio.

## Decisión
Reemplazar Windows Forms en `desktop/OrchestraGui.cs` por una aplicación **WPF nativa (.NET Framework 4.x)** compilada con el mismo `csc.exe` incluido en Windows (cero dependencias externas ni binarios adicionales junto a `Orchestra-Desktop.exe`), manteniendo exactamente la misma arquitectura desacoplada sobre `orchestra.exe` y el `ProcessJob` de Windows:

- **Integración nativa con Windows 10/11**: barra de título oscura mediante `DwmSetWindowAttribute` (`DWMWA_USE_IMMERSIVE_DARK_MODE`, `DWMWA_CAPTION_COLOR`), icono vectorial propio, renderizado vectorial nítido en pantallas HiDPI y selector moderno de carpetas del Explorador (`IFileOpenDialog` / `FOS_PICKFOLDERS`).
- **Diseño tipo IDE profesional (tema oscuro)**:
  - Barra lateral con selector de proyecto (si se abre desde `dist/Orchestra/`, apunta automáticamente a la raíz del proyecto padre para no ensuciar `dist/`), navegación por modos (`Ejecutar tarea`, `Ágora multiagente`, `Planificador DAG`, `Sesiones`, `Memoria local`, `Validar Rust`) y tarjetas en vivo de `PROVEEDORES CLI` (Codex, Claude, Gemini) con estado, versión y botón directo de `Login`.
  - Lienzo principal basado en tarjetas tipográficas con colores por proveedor para rondas y síntesis de **Ágora**, tarjetas de tareas y errores visibles para **Planificar / Ejecutar plan**, streaming en directo y pestaña de `Registro` + botón `Copiar salida`.
  - Compositor inferior con envío mediante `Ctrl+Enter` y botón `Detener` conectado al Job Object.

## Motivo
WPF forma parte del propio .NET Framework 4.x ya presente en Windows, permite estilos vectoriales modernos, scrollbars y controles personalizados limpios sin dependencias externas ni servidores web locales, y mantiene el motor 100 % en Rust.

## Referencias
- `desktop/OrchestraGui.cs`, `desktop/GuiTests.cs`, `desktop/build.ps1`, `desktop/test.ps1`
- Captura verificada: `target/gui-smoke.png`
- [[Interfaz-Windows]]
- [[2026-11-25]]
