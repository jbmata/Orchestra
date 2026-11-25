# Referencias: OpenAI Codex y Toolchain Local

_Última actualización: 2026-11-25_

## Repositorio de referencia (OpenAI Codex)
- URL: `https://github.com/openai/codex` (**Fuente externa**)
- Commit fijado para análisis: `ebd0765aafa255d63ebf690ebdffe0164dc14a0c` (`2026-11-25 06:40:44 +0000`) (**Comprobado**)
- Licencia: Apache 2.0 (atribución conservada en `NOTICE` y `LICENSE`) (**Comprobado**)
- Copia temporal de análisis: mantenida fuera de `Orchestra/` para no sincronizar >10.600 archivos en OneDrive ni mantener un fork completo (**Comprobado**).

## Documentos de referencia en la Vault
- [[Arquitectura]] — mapa de reutilización de Codex, protocolos de los 3 CLI y arquitectura del sistema
- [[Limitaciones]] — limitaciones conocidas y riesgos verificados en Fase 1

## Notas de toolchain local (Windows)
- `rustc 1.94.1` / `cargo 1.94.1` instalados (**Comprobado**).
- Target funcional verificado: `stable-x86_64-pc-windows-gnu` con `-C link-self-contained=yes` configurado en `.cargo/config.toml` (**Comprobado**).
- Nota sobre OneDrive: la caché incremental de Cargo puede emitir avisos de *hard linking* al estar el workspace dentro de OneDrive; no impiden compilar, pero mover `CARGO_TARGET_DIR` fuera de OneDrive mejora rendimiento (**Comprobado**).
