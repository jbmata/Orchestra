# Orchestra

Orquestador multiagente local en Rust, modular y agnóstico al proveedor de IA, capaz de coordinar ejecutables CLI oficiales autenticados (**OpenAI Codex CLI**, **Anthropic Claude Code CLI**, **Google Antigravity CLI** y futuros agentes) sin API keys ni interceptación de credenciales OAuth.

## Documentación (Vault)

Toda la documentación, arquitectura y decisiones viven en [`Vault/`](Vault/Index.md):

- [Arquitectura y mapa de reutilización de OpenAI Codex](Vault/Referencias/Arquitectura.md)
- [Decisiones de arquitectura](Vault/Decisiones/)
- [Limitaciones conocidas (Fase 1)](Vault/Referencias/Limitaciones.md)
- [Estado](Vault/Estado.md) y [Pendientes](Vault/Pendientes.md)
- [Licencia Apache 2.0](LICENSE) y [Atribuciones](NOTICE)

## Extensión de VS Code

Primera versión para Windows x64: instala `dist/orchestra-local.vsix` desde **Extensiones → … → Instalar desde VSIX**, abre un proyecto de confianza y ejecuta **Orchestra: Abrir panel**. Incluye detección de proveedores, tarea en solo lectura, streaming y cancelación.

El servidor Rust (`crates/app-server`) reutiliza `crates/runtime`; el contrato (`crates/protocol`) genera los tipos TypeScript y el panel (`ui/`) se comparte con el futuro IDE. Instrucciones de compilación y límites en [`vscode-extension/README.md`](vscode-extension/README.md); contrato en [`crates/protocol/README.md`](crates/protocol/README.md).

## Panel de pruebas de Windows

Compila el paquete con `./desktop/build.ps1` y abre `dist/Orchestra/Orchestra-Desktop.exe`.
Mantén `orchestra.exe` junto al lanzador. El panel permite detectar y autenticar proveedores,
ejecutar y cancelar tareas, generar y ejecutar planes aislados, lanzar varias conversaciones en
paralelo con un mapa en vivo (grafo y carriles por agente), consultar sesiones y memoria,
y validar proyectos Rust.
Guía y requisitos: [Interfaz de Windows](Vault/Referencias/Interfaz-Windows.md).

Si falta un proveedor, su tarjeta muestra **Instalar**. Mantén `Install-Provider.ps1` junto
al lanzador: descarga el instalador oficial, comprueba la CLI y vuelve a detectarla.
Después pulsa **Login**. Gemini CLI ya no forma parte de la app: Google dejó de atender cuentas
personales en él; los modelos Gemini se usan a través de Antigravity.

Pruebas de la interfaz con procesos simulados: `./desktop/test.ps1`.

## Uso de la CLI

```bash
# Compilar y ejecutar tests (Windows GNU autocontenido)
cargo +stable-x86_64-pc-windows-gnu test --workspace

# Detectar CLIs instalados y estado de autenticación
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- detect

# Consultar estado de autenticación o lanzar login oficial
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- auth
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- auth codex --login

# Simular decisión del router determinista
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- route --task coding

# Ejecutar una tarea con selección automática o manual y streaming en tiempo real
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- run "Explica la estructura de este repositorio"
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- run "Revisa el módulo router" --agent claude --task code-review

# Varias conversaciones a la vez: el router elige el mejor agente para cada una,
# con un máximo de 2 simultáneas por proveedor (--events emite el progreso en JSON por líneas)
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- parallel "Resume el README" "Propón tests para el router"
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- parallel --file prompts.txt --max-per-agent 1 --events

# Ejecutar un plan validado con progreso en vivo
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- run-plan plan.json --worktrees --events

# Usar Codex vía app-server: cada comando y cambio de archivo pasa por la política de Orchestra
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- --codex-app-server run "Arregla el test roto" --agent codex

# Listar sesiones persistidas y sus bindings por proveedor
cargo +stable-x86_64-pc-windows-gnu run -p orchestra-cli -- sessions

```
