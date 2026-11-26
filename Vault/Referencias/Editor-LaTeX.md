# Editor LaTeX del IDE de escritorio

Fecha: 2026-11-26. Estado: retirado temporalmente de la app por petición del usuario. Procedencia: **Comprobado**. Decisión vigente: [[2026-11-26-retirada-temporal-latex]].

La descripción siguiente documenta la implementación conservada y sus pruebas de 2026-11-25; actualmente no hay sección Documentos, comando `latex` ni renderizador PDF en el paquete.

## Alcance histórico (2026-11-25)

El usuario autorizó comenzar la implementación en el **IDE de Orchestra** (sin extensión de VS Code) y pidió editar documentos **sin código o con código viendo el PDF automáticamente, al estilo Overleaf**. La sección **Documentos** combina editor **`Visual`**, editor de **`Código`** LaTeX y vista previa **PDF automática**. Decisión y motivos: [[2026-11-25-editor-latex-ide]].

- **Modo `Visual` (por defecto) ↔ `Código`**: edición directa con barra de formato en una fila (`Título`, `H1`, `H2`, `H3`, `P`, `B`, `I`, `U`, `</> `, `•`, `1.`, `∑`, `TeX`) y cabecera editable de Título/Autor/Fecha. Los cambios en Visual actualizan el `.tex` subyacente en tiempo real y preservan intactos el preámbulo, fórmulas y cualquier entorno/comando LaTeX no reconocido (`table`, `figure`, comentarios, macros) en bloques **TeX** (`desktop/LatexDocumentCodec.cs`).
- **Vista previa automática no bloqueante (`Auto`)**: activada por defecto; al abrir Documentos o tras pausar la escritura (~950 ms) compila el PDF real en segundo plano (`.orchestra/latex-live/`) incluso antes de guardar el archivo, sin congelar la edición ni sobrescribir el `.tex` del usuario.
- Crear, abrir y guardar `.tex` con Unicode (`Ctrl+S`), protección de cambios sin guardar y rechazo de sobreescritura si el archivo cambió fuera del editor.
- Visor PDF estilo Overleaf con hoja blanca con sombra, zoom (`−`, `Ajustar`, `+`), paginación, apertura en visor externo y cajón de **Errores y avisos / Compilación** plegado cuando no hay fallos (salta a la línea en modo Código al pulsar un error). Conserva el último PDF válido tras una compilación fallida.
- `orchestra latex documento.tex --json --timeout 120` reutiliza el ejecutor de procesos de Rust sin inicializar sesiones de agentes. Detecta Tectonic, `latexmk` si hay Perl o `pdflatex` (dos pasadas). Cada compilación crea una salida distinta en `.orchestra/latex/` junto al documento.
- La previsualización usa Windows.Data.Pdf (`PdfDocument.LoadFromStreamAsync`, `1600 px`) en un proceso auxiliar contenido por Job Object; el IDE lo termina tras leer la página. Esto evita tanto el bloqueo de cierre con WinRT dentro de WPF como bloqueos de archivo y restricciones `E_ACCESSDENIED` de `StorageFile`.

Fuentes y comandos de prueba están enlazados en [[Estructura]] e [[Interfaz-Windows]]; no se duplican aquí los detalles del código.

## Requisitos y límites

Hace falta un motor instalado en PATH. Se comprobó **MiKTeX con latexmk** y un documento real, incluido el caso de un error de LaTeX conservando el PDF anterior. Tectonic y el fallback directo a pdflatex tienen pruebas de argumentos, pero aún no una compilación real en Orchestra. No se distribuye ni instala una distribución TeX.

El PDF es una vista de la maquetación, no una superficie editable. Siguen pendientes el modo visual tipo Word y la asistencia de agentes sobre una selección. La propuesta visual sigue siendo un subconjunto estructurado (párrafos, títulos, listas, imágenes, fórmulas y tablas sencillas), conservando macros desconocidas como código. No se promete conversión arbitraria sin pérdidas.

La compilación desactiva shell escape / usa `--untrusted`; no equivale a un sandbox del sistema operativo. Los resultados de compilaciones anteriores se conservan y aún no hay limpieza automática.

## Consulta sobre Rust y previsualización en vivo — 2026-11-25

Comparativa documental; no se cambia el motor adoptado ni se incorpora otra dependencia. Procedencia: **Fuente externa** para capacidades; **Supuesto / propuesta técnica** para su encaje en Orchestra. Sin benchmarks locales de estas alternativas.

- **Tectonic**: crate Rust que integra XeTeX y bibliotecas nativas, no un motor íntegramente reescrito en Rust. Su [`tectonic -X watch`](https://tectonic-typesetting.github.io/book/latest/v2cli/watch.html) observa las entradas y recompila. El [crate](https://github.com/tectonic-typesetting/tectonic/blob/master/CARGO_README.md) permite integración Rust. La recompilación automática no acredita latencia instantánea ni recomposición incremental fina.
- **Typst**: compilador Rust con [compilación incremental y watch](https://github.com/typst/typst), adecuado para explorar una vista rápida. Usa [lenguaje propio](https://typst.app/docs/guides/for-latex-users/) y no es un compilador de `.tex`; adoptarlo cambiaría el formato o añadiría una modalidad separada.
- **rtex**: [biblioteca Rust](https://docs.rs/rtex/latest/rtex/) de conversión de un subconjunto LaTeX a PDF, con caché y watch. El [README](https://github.com/yingkitw/rtex) explica que omite fuentes sin cambios; no demuestra el mismo tipo de incrementalidad de Typst. Sus [límites declarados](https://github.com/yingkitw/rtex/blob/main/docs/KNOWN_LIMITATIONS.md) incluyen TikZ no soportado y paquetes `.sty` descargados pero no ejecutados. No sustituye sin más al motor actual para documentos existentes.

Recomendación provisional: mantener Tectonic/MiKTeX para `.tex` y evaluar compilación automática tras una pausa al escribir, con cancelación de resultados obsoletos y actualización de PDF. Typst sería una alternativa adicional si se acepta su formato. No se promete un plazo de respuesta sin medir documentos reales.

## Viabilidad de desarrollar un motor propio en vivo — 2026-11-25

El usuario pregunta si puede desarrollarse un motor propio. **Valoración técnica, no decisión de implementación**: es viable construir en Rust un motor incremental para un subconjunto definido de LaTeX; la compatibilidad general con TeX, macros y paquetes constituye un alcance mucho mayor. El estado compartido y los efectos de macros dificultan reutilizar resultados sin invalidar sus dependencias. Véase la [tesis de Laurenz Mädje, página 37](https://laurmaedje.github.io/programmable-markup-language-for-typesetting.pdf) (**Fuente externa** para el problema de estado; consulta 2026-11-25).

Propuesta de prototipo: árbol documental persistente, seguimiento de dependencias, recomposición de párrafos y páginas afectados y un modelo de maquetación compartido por vista y PDF. Un cambio puede propagar la invalidación hasta el final del documento. Empezar con texto, títulos, listas y fórmulas básicas; las estructuras no soportadas usarían explícitamente el compilador existente. El resultado de un motor parcial no se anunciaría como idéntico al de TeX. La edición visual y de código trabajarían sobre el mismo modelo.

La sensación de tiempo real sería un objetivo de latencia a medir, no una garantía para cualquier documento. Reutilizar tipografía y componentes de maquetación evita reimplementar todo; desarrollar un parser y un maquetador completos desde cero no es necesario para validar el prototipo. Esta consulta no autoriza sustituir el motor ni fija plazos o cifras de rendimiento.

## Fuentes de la primera entrega

- [Tectonic: CLI V1](https://tectonic-typesetting.github.io/book/latest/ref/v1cli.html), opciones de compilación (**Fuente externa**, consulta 2026-11-25).
- [Microsoft: PdfPage.RenderToStreamAsync](https://learn.microsoft.com/en-us/uwp/api/windows.data.pdf.pdfpage.rendertostreamasync), renderizado PDF nativo (**Fuente externa**, consulta 2026-11-25).
- [LyX: What is LyX?](https://www.lyx.org/WhatIsLyX) y [compatibilidad](https://lyx.org/FAQ/Compatibility), referencia para la futura edición estructurada y sus límites (**Fuente externa**, consulta 2026-11-25).
