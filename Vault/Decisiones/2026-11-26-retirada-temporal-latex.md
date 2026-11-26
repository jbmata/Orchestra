# Retirada temporal de LaTeX de la app

Fecha: 2026-11-26. Estado: adoptada. Procedencia: **Comprobado** por petición explícita del usuario y cambios locales.

Sustituye a: [[2026-11-25-editor-latex-ide]]

## Decisión y motivo

El usuario pidió «quiero que de momento quites lo de latex». Se retiran la sección Documentos de WPF, el subcomando `latex`, la dependencia de la CLI en el motor y la compilación/distribución del renderizador PDF. El empaquetado elimina el auxiliar antiguo si existe. Las pruebas activas dejan de compilar el editor y comprueban que Documentos no figure entre los modos de navegación.

Se conservan `crates/latex-engine/`, `desktop/LatexDocumentCodec.cs`, `desktop/LatexEditorView.cs` y `desktop/PdfRenderer.cs` para poder retomar el trabajo. El crate sigue perteneciendo al workspace y conserva sus tests, pero la app no lo usa. No se borran documentos ni resultados del usuario ni se desinstalan motores TeX.

Se descarta borrar definitivamente la implementación porque la petición es temporal; también se descarta ocultar solo el botón, ya que dejaría el comando y el renderizador en el paquete. No se añade un nuevo flag de configuración para una función retirada.

## Referencias

[[Editor-LaTeX]], [[Interfaz-Windows]], [[Estado]], [[Pendientes]] y [[2026-11-26]].
