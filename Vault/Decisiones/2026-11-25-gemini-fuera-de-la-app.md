# Decisión: Gemini CLI se retira de la app (el código del adaptador se conserva)

- Fecha: 2026-11-25
- Estado: adoptada (el usuario pidió «gemini quítalo» y después eligió «quítalo de la app mejor», no borrarlo del todo)
- Sustituye a: [[2026-11-25-gemini-confianza-carpeta]] y, solo en lo relativo a Gemini, a [[2026-11-25-adaptadores-subprocesos-cli-y-auth]] y [[2026-11-25-instalacion-cli-desde-gui]]
- Procedencia: **Comprobado** (tests, Clippy, `orchestra detect` del paquete reconstruido) / **Fuente externa** (notas de versión de Gemini Code Assist)

## Contexto
Desde el 2026-06-18, Gemini CLI no atiende cuentas personales; en este equipo, Gemini 0.71.1 respondió *"This client is no longer supported"* ([[Limitaciones]]). Antigravity CLI cubre ahora los modelos Gemini ([[2026-11-25-antigravity-cli-proveedor]]). Se ofrecieron dos opciones: quitarlo de la app o borrarlo del todo. El usuario eligió primero borrarlo y luego cambió a quitarlo de la app; no se llegó a borrar nada.

## Decisión
- **Runtime**: `with_default_backends` registra solo Codex, Claude y Antigravity. Se eliminan `enable_gemini_trusted_workspace` y la opción `--gemini-trust-workspace` (`ORCHESTRA_GEMINI_TRUST_WORKSPACE`) de la CLI.
- **Router**: se quita el perfil por defecto de Gemini. Los modelos `gemini-*` se asignan a **Antigravity**. Se mantiene `AgentKind::Gemini` para que las sesiones, perfiles y planes guardados con «gemini» se sigan leyendo.
- **GUI**: sin tarjeta, casilla de confianza ni opción en el selector. El inicio de sesión y el instalador ya no aceptan `gemini`. Se conserva su color para pintar sesiones antiguas.
- **Instalador**: `Install-Provider.ps1` solo acepta `codex`, `claude` y `antigravity`. Desaparece la instalación por npm de Gemini y de Node.js por WinGet.
- **Código conservado**: el crate `crates/agent-gemini` sigue en el workspace con sus tests. Ahora es solo dependencia de desarrollo de `orchestra-runtime`, porque sus simulaciones siguen probando el motor en los tests de integración. La app no lo enlaza.

## Por qué (y alternativas descartadas)
- **Descartado: borrarlo del todo.** El usuario lo pidió primero y lo retiró después. Conservar el crate permite recuperarlo si Google vuelve a admitir cuentas personales o si se usa una clave de API configurada en Gemini.
- **Descartado: mantener la opción de confianza sin el proveedor registrado.** Sería una opción que no hace nada.
- Para recuperarlo: volver a registrar `GeminiAdapter` en `with_default_backends`, recuperar el perfil del router y la tarjeta, y revisar esta decisión con el usuario.
