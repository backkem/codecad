//! The command line: a pure parse from arguments to [`Cli`].

use cadview_render::Backend;
use std::path::PathBuf;

pub const USAGE: &str = "\
codecad - CAD you can program: 2D drawings and 3D solid models

Usage: codecad [OPTIONS] [PATH]

PATH is a .dwg file or a directory of .dwg files. With no PATH, the
current directory is scanned. Serves http://localhost:8765.

Options:
  --exec <SCRIPT>     Run a JS script headless and exit (no server)
  --render <PNG>      Render the drawing to a PNG and exit (no server).
                      Works on a .dwg PATH alone, or after --exec
  --size <WxH>        Render size in pixels (default 960x640)
  --render-backend <auto|gpu|cpu>
                      Render backend (default auto: GPU, else CPU)
  --dist <DIR>        Serve frontend assets from disk instead of embedded
  -V, --version       Print version
  -h, --help          Print this help

Environment:
  CADVIEW_TOKEN       Bearer token for the HTTP API
                      (default: cadview-local-dev)
  RUST_LOG            Log filter, e.g. RUST_LOG=info
";

/// What the command line asks for.
#[derive(Debug, PartialEq)]
pub enum Command {
    Help,
    Version,
    Run(Cli),
}

/// The options of a server start or a headless run.
#[derive(Debug, Default, PartialEq)]
pub struct Cli {
    /// The drawing or folder to open. Only the first one given counts.
    pub path: Option<String>,
    /// Serve the frontend from this folder.
    pub dist: Option<PathBuf>,
    /// Run this script and exit.
    pub exec: Option<String>,
    /// Render to a PNG and exit.
    pub render: Option<RenderArgs>,
}

#[derive(Debug, PartialEq)]
pub struct RenderArgs {
    pub out: String,
    pub size: [u32; 2],
    pub backend: Backend,
}

impl RenderArgs {
    /// The same options as the JSON `cad.render` takes.
    pub fn to_json(&self) -> String {
        serde_json::json!({ "out": self.out, "size": self.size, "backend": self.backend })
            .to_string()
    }
}

/// Parse the arguments after the program name.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let mut args = args.into_iter();
    let mut cli = Cli::default();
    let mut out: Option<String> = None;
    let mut size: Option<[u32; 2]> = None;
    let mut backend: Option<Backend> = None;

    while let Some(arg) = args.next() {
        // The value after a flag. Another flag in its place means the value
        // was forgotten.
        let mut value = |what: &str| {
            args.next()
                .filter(|v| !v.starts_with("--"))
                .ok_or_else(|| format!("{arg} needs {what}"))
        };
        match arg.as_str() {
            "--dist" => cli.dist = Some(PathBuf::from(value("a folder")?)),
            "--exec" => cli.exec = Some(value("a script path")?),
            "--render" => out = Some(value("a PNG path")?),
            "--size" => {
                let text = value("WxH, e.g. 960x640")?;
                size = Some(cadview_render::parse_size(&text).map_err(|e| format!("--size: {e}"))?);
            }
            "--render-backend" => backend = Some(value("auto, gpu or cpu")?.parse()?),
            "--version" | "-V" => return Ok(Command::Version),
            "--help" | "-h" => return Ok(Command::Help),
            flag if flag.starts_with('-') => {
                return Err(format!("unknown option '{flag}' (see --help)"));
            }
            _ => {
                cli.path.get_or_insert(arg);
            }
        }
    }

    if out.is_none() && (size.is_some() || backend.is_some()) {
        return Err("--size and --render-backend need --render <PNG>".into());
    }
    cli.render = out.map(|out| RenderArgs {
        out,
        size: size.unwrap_or([960, 640]),
        backend: backend.unwrap_or_default(),
    });
    Ok(Command::Run(cli))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(String::from))
    }

    fn run(line: &str) -> Cli {
        match parsed(line) {
            Ok(Command::Run(cli)) => cli,
            other => panic!("{line}: {other:?}"),
        }
    }

    #[test]
    fn no_arguments_serve_the_working_directory() {
        assert_eq!(run(""), Cli::default());
    }

    #[test]
    fn a_path_and_options_in_any_order() {
        let want = Cli {
            path: Some("drawings/".into()),
            dist: Some("web-dist".into()),
            ..Cli::default()
        };
        assert_eq!(run("drawings/ --dist web-dist"), want);
        assert_eq!(run("--dist web-dist drawings/"), want);
    }

    #[test]
    fn render_options_have_defaults_and_overrides() {
        let r = run("a.dwg --render out.png").render.unwrap();
        assert_eq!((r.size, r.backend), ([960, 640], Backend::Auto));
        let cli = run("--exec s.js --render out.png --size 100x50 --render-backend cpu");
        assert_eq!(cli.exec.as_deref(), Some("s.js"));
        let r = cli.render.unwrap();
        assert_eq!((r.size, r.backend), ([100, 50], Backend::Cpu));
        let json: serde_json::Value = serde_json::from_str(&r.to_json()).unwrap();
        assert_eq!(json["size"], serde_json::json!([100, 50]));
        assert_eq!(json["backend"], "cpu");
    }

    #[test]
    fn help_and_version() {
        for flag in ["-h", "--help"] {
            assert_eq!(parsed(flag), Ok(Command::Help));
        }
        for flag in ["-V", "--version"] {
            assert_eq!(parsed(flag), Ok(Command::Version));
        }
    }

    #[test]
    fn a_missing_value_is_an_error() {
        for flag in ["--dist", "--exec", "--render", "--size", "--render-backend"] {
            let e = parsed(flag).unwrap_err();
            assert!(e.starts_with(&format!("{flag} needs ")), "{e}");
        }
        let e = parsed("--render --size 10x10").unwrap_err();
        assert!(e.starts_with("--render needs "), "{e}");
    }

    #[test]
    fn an_unknown_option_is_an_error_not_a_path() {
        for flag in ["--dir", "--examples", "-x"] {
            let e = parsed(&format!("{flag} ./drawings")).unwrap_err();
            assert!(e.contains(&format!("unknown option '{flag}'")), "{e}");
        }
    }

    #[test]
    fn bad_render_options_are_errors() {
        assert!(parsed("--render a.png --size big").is_err());
        assert!(parsed("--render a.png --render-backend quantum").is_err());
        assert!(parsed("a.dwg --size 10x10").is_err());
        assert!(parsed("a.dwg --render-backend cpu").is_err());
    }
}
