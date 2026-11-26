# Editor LaTeX en el IDE de escritorio

Fecha: 2026-11-25. Estado: sustituida por [[2026-11-26-retirada-temporal-latex]]. Procedencia: **Comprobado** por petición del usuario, código y pruebas locales.

## Decisión y motivo

El usuario pidió empezar el editor y precisó «para la versión de IDE, para la versión de VS Code no». Se integra **Documentos** en la GUI WPF existente, con fuente `.tex` y PDF al lado. Se implementa primero abrir/guardar, compilar y diagnosticar; la edición visual estructurada queda como siguiente entrega. Así se valida el ciclo documental real sin crear dos representaciones editables que puedan divergir.

`latex-engine` reside en Rust y reutiliza `orchestra-executor` para cancelación, timeout y contención de procesos. La GUI usa el subcomando `latex` antes de inicializar sesiones de agentes. Se mantiene la preferencia arquitectónica por Tectonic, con fallback a latexmk y pdflatex instalados, evitando empaquetar otra distribución TeX. Cada compilación tiene un directorio nuevo para no presentar un PDF antiguo como resultado correcto; el editor conserva explícitamente el último válido.

La vista PDF usa Windows.Data.Pdf sin bibliotecas externas. En la prueba local, cargar WinRT PDF dentro de WPF permitió renderizar pero bloqueó el cierre del proceso. Se aisló en `Orchestra-PdfRenderer.exe`, con un Job Object que termina el auxiliar tras recibir el resultado o ante un fallo. Las pruebas volvieron a pasar y los procesos finalizaron normalmente. Se descartó mantener WinRT PDF en el proceso principal por ese fallo comprobado, y añadir WebView/PDF.js por requerir más dependencias para esta entrega.

## Límites

No se implementa la extensión VS Code ni un conversor bidireccional de LaTeX arbitrario. El modo visual futuro deberá preservar los fragmentos no interpretables. Tampoco se incorpora instalación automática del motor, limpieza de compilaciones antiguas ni edición documental por agentes en esta primera entrega.

## Verificación

Tres regresiones Rust del motor (argumentos, diagnósticos con rutas Windows y rechazo de PDF anterior), 48 comprobaciones WPF, 8 del instalador y un flujo GUI con latexmk/MiKTeX real: documento válido con PDF visible y documento erróneo conservando el anterior. Véanse [[Editor-LaTeX]], [[Interfaz-Windows]] y [[2026-11-25]].
