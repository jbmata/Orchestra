//! Compile local LaTeX projects with an installed engine and isolated build outputs.

use orchestra_executor::{ProcessSpec, StreamLine, resolve_binary, run_streaming_channel};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

#[derive(Debug, Error)]
pub enum LatexError {
    #[error("Select an existing .tex file")]
    InvalidInput,
    #[error(
        "No LaTeX engine found. Install Tectonic or a TeX distribution (MiKTeX / TeX Live) and reopen Orchestra."
    )]
    MissingEngine,
    #[error("LaTeX I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("LaTeX process error: {0}")]
    Process(#[from] orchestra_executor::ExecutorError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EngineKind {
    Tectonic,
    Latexmk,
    Pdflatex,
}

#[derive(Debug, Clone)]
pub struct LatexEngine {
    pub kind: EngineKind,
    pub binary: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Diagnostic {
    pub severity: String,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompileReport {
    pub succeeded: bool,
    pub engine: EngineKind,
    pub pdf_path: Option<PathBuf>,
    pub output_dir: PathBuf,
    pub diagnostics: Vec<Diagnostic>,
    pub log: String,
    pub cancelled: bool,
    pub timed_out: bool,
    pub duration_ms: u64,
}

impl LatexEngine {
    pub fn detect() -> Result<Self, LatexError> {
        let candidates = [
            (EngineKind::Tectonic, "tectonic"),
            (EngineKind::Latexmk, "latexmk"),
            (EngineKind::Pdflatex, "pdflatex"),
        ];
        for (kind, name) in candidates {
            // MiKTeX can install latexmk without the Perl interpreter it needs.
            if kind == EngineKind::Latexmk && resolve_binary("perl", None).is_none() {
                continue;
            }
            if let Some(binary) = resolve_binary(name, None) {
                return Ok(Self { kind, binary });
            }
        }
        Err(LatexError::MissingEngine)
    }

    fn arguments(&self, input: &Path, output: &Path) -> Vec<String> {
        let mut args: Vec<String> = match self.kind {
            EngineKind::Tectonic => vec![
                "--untrusted".into(),
                "--keep-logs".into(),
                "--print".into(),
                "--outdir".into(),
                output.display().to_string(),
            ],
            EngineKind::Latexmk | EngineKind::Pdflatex => {
                let mut args = vec![
                    "-no-shell-escape".into(),
                    "-interaction=nonstopmode".into(),
                    "-halt-on-error".into(),
                    "-file-line-error".into(),
                    format!("-output-directory={}", output.display()),
                ];
                if self.kind == EngineKind::Latexmk {
                    args.insert(0, "-pdf".into());
                }
                args
            }
        };
        args.push(input.display().to_string());
        args
    }

    pub async fn compile(
        &self,
        input: &Path,
        output_root: Option<&Path>,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<CompileReport, LatexError> {
        if !input.is_file()
            || !input
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
        {
            return Err(LatexError::InvalidInput);
        }
        let input = input.canonicalize()?;
        let parent = input.parent().ok_or(LatexError::InvalidInput)?;
        let root = output_root
            .map(Path::to_path_buf)
            .unwrap_or_else(|| parent.join(".orchestra/latex"));
        // A fresh directory prevents an old PDF from masquerading as a successful new build.
        let output_dir = root.join(Uuid::new_v4().to_string());
        std::fs::create_dir_all(&output_dir)?;
        let output_dir = output_dir.canonicalize()?;
        let mut pdf_name = input
            .file_stem()
            .ok_or(LatexError::InvalidInput)?
            .to_os_string();
        pdf_name.push(".pdf");
        let pdf_path = output_dir.join(pdf_name);
        let started = Instant::now();
        let mut log = String::new();
        let mut succeeded = true;
        let mut cancelled = false;
        let mut timed_out = false;
        let passes = if self.kind == EngineKind::Pdflatex {
            2
        } else {
            1
        };
        for _ in 0..passes {
            let mut spec = ProcessSpec::new(
                self.binary.clone(),
                self.arguments(&input, &output_dir),
                parent.to_path_buf(),
            );
            spec.timeout = Some(timeout.saturating_sub(started.elapsed()));
            let (tx, mut rx) = mpsc::channel(128);
            let collect = async {
                while let Some(line) = rx.recv().await {
                    let (StreamLine::Stdout(text) | StreamLine::Stderr(text)) = line;
                    if log.len() < 2 * 1024 * 1024 {
                        log.push_str(&text);
                        log.push('\n');
                    }
                }
            };
            let (result, ()) =
                tokio::join!(run_streaming_channel(spec, cancel.clone(), tx), collect);
            let result = result?;
            cancelled = result.cancelled;
            timed_out = result.timed_out;
            if result.exit_code != 0 || cancelled || timed_out {
                succeeded = false;
                break;
            }
        }
        succeeded &= pdf_path.is_file();
        let mut diagnostics = parse_diagnostics(&log);
        if !succeeded && diagnostics.is_empty() {
            diagnostics.push(Diagnostic {
                severity: "error".into(),
                file: None,
                line: None,
                message: if cancelled {
                    "Compilación cancelada"
                } else if timed_out {
                    "Tiempo de compilación agotado"
                } else {
                    "No se ha generado un PDF. Consulta el registro de compilación."
                }
                .into(),
            });
        }
        Ok(CompileReport {
            succeeded,
            engine: self.kind,
            pdf_path: succeeded.then_some(pdf_path),
            output_dir,
            diagnostics,
            log,
            cancelled,
            timed_out,
            duration_ms: started.elapsed().as_millis() as u64,
        })
    }
}

pub fn parse_diagnostics(log: &str) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    for text in log.lines() {
        let text = text.trim();
        let mut location = None;
        for (index, _) in text.match_indices(':') {
            if let Some((number, message)) = text[index + 1..].split_once(':')
                && let Ok(line) = number.parse::<usize>()
            {
                location = Some((text[..index].to_string(), line, message.trim().to_string()));
                break;
            }
        }
        let diagnostic = if let Some((file, line, message)) = location {
            Some(Diagnostic {
                severity: "error".into(),
                file: Some(file),
                line: Some(line),
                message,
            })
        } else if text.starts_with('!') || text.starts_with("error:") || text.contains("Warning:") {
            Some(Diagnostic {
                severity: if text.contains("Warning:") {
                    "warning"
                } else {
                    "error"
                }
                .into(),
                file: None,
                line: None,
                message: text.to_string(),
            })
        } else {
            None
        };
        if let Some(diagnostic) = diagnostic {
            diagnostics.push(diagnostic);
        }
    }
    diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preserves_windows_paths_and_line_numbers_in_errors() {
        let errors = parse_diagnostics(
            "C:\\proyecto con espacios\\informe.tex:12: Undefined control sequence.\nLaTeX Warning: Reference missing.\n! Emergency stop.",
        );
        assert_eq!(errors.len(), 3);
        assert_eq!(errors[0].line, Some(12));
        assert_eq!(
            errors[0].file.as_deref(),
            Some("C:\\proyecto con espacios\\informe.tex")
        );
        assert_eq!(errors[1].severity, "warning");
    }

    #[test]
    fn compiler_arguments_disable_shell_escape_and_preserve_paths() {
        for kind in [
            EngineKind::Tectonic,
            EngineKind::Latexmk,
            EngineKind::Pdflatex,
        ] {
            let engine = LatexEngine {
                kind,
                binary: "unused".into(),
            };
            let args = engine.arguments(Path::new("C:/a b/doc.tex"), Path::new("C:/build dir"));
            assert_eq!(args.last().unwrap(), "C:/a b/doc.tex");
            assert!(
                args.iter()
                    .any(|a| a == "--untrusted" || a == "-no-shell-escape")
            );
        }
    }

    #[tokio::test]
    async fn failed_compilation_never_reuses_a_previous_pdf() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("document.tex");
        std::fs::write(&input, "broken document").unwrap();
        std::fs::write(dir.path().join("document.pdf"), "%PDF-1.4 old").unwrap();
        #[cfg(windows)]
        let binary = {
            let script = dir.path().join("failed-compiler.cmd");
            std::fs::write(&script, "@echo off\r\n@exit /b 1\r\n").unwrap();
            script
        };
        #[cfg(not(windows))]
        let binary = PathBuf::from("false");
        let engine = LatexEngine {
            kind: EngineKind::Tectonic,
            binary,
        };
        let report = engine
            .compile(
                &input,
                None,
                Duration::from_secs(5),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(!report.succeeded);
        assert!(report.pdf_path.is_none());
        assert!(dir.path().join("document.pdf").exists());
    }
}
