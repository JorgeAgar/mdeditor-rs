//! Standalone exporter. Protocol 1 reads Markdown on stdin and writes only PDF on stdout.
mod layout;
mod world;

use std::{
    env, fs,
    io::{self, Read, Write},
    path::PathBuf,
    process::ExitCode,
};

const HELP: &str = "Usage: mdeditor-pdf INPUT.md [-o OUTPUT.pdf] [options]
Use - for stdin or stdout. Files default to INPUT.pdf. Stdin requires -o.
  --base-dir DIR     Resolve local images here (default: input directory)
  --font NAME        Reading font
  --code-font NAME   Monospace font
  --page-size SIZE   A4 (default) or Letter
  --margin SIZE      Page margin in mm (default: 20mm)
  --protocol 1       Require editor protocol version 1";

struct Options {
    font: String,
    mono: String,
    paper: &'static str,
    margin: u8,
    base: PathBuf,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args_os().skip(1);
    let mut input = None;
    let mut output = None;
    let mut base = None;
    let mut font = "Libertinus Serif".to_owned();
    let mut mono = "DejaVu Sans Mono".to_owned();
    let mut paper = "a4";
    let mut margin = 20;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or("Missing option value");
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{HELP}");
                return Ok(());
            }
            Some("--version") => {
                println!("mdeditor-pdf {} (protocol 1)", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            Some("-o" | "--output") => output = Some(PathBuf::from(value()?)),
            Some("--base-dir") => base = Some(PathBuf::from(value()?)),
            Some("--font") => font = value()?.into_string().map_err(|_| "Invalid font")?,
            Some("--code-font") => {
                mono = value()?.into_string().map_err(|_| "Invalid code font")?
            }
            Some("--protocol") => {
                if value()? != "1" {
                    return Err("Unsupported protocol. Update mdeditor-pdf.".into());
                }
            }
            Some("--page-size") => {
                paper = match value()?.to_string_lossy().to_ascii_lowercase().as_str() {
                    "a4" => "a4",
                    "letter" => "us-letter",
                    _ => return Err("Choose A4 or Letter".into()),
                }
            }
            Some("--margin") => {
                let v = value()?;
                let s = v.to_string_lossy();
                margin = s.strip_suffix("mm").unwrap_or(&s).parse()?;
                if margin > 70 {
                    return Err("Margin must be 0 to 70 mm".into());
                }
            }
            Some(s) if s.starts_with('-') && s != "-" => {
                return Err(format!("Unknown option {s}").into());
            }
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ => return Err(HELP.into()),
        }
    }
    let input = input.ok_or(HELP)?;
    let stdin = input.as_os_str() == "-";
    let output = match output {
        Some(p) => p,
        None if stdin => return Err("Use -o with stdin".into()),
        None => input.with_extension("pdf"),
    };
    let stdout = output.as_os_str() == "-";
    if !stdout
        && (!output
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            || (!stdin && output.exists() && input.canonicalize()? == output.canonicalize()?))
    {
        return Err("Choose a separate .pdf output file".into());
    }
    let base = base.unwrap_or_else(|| {
        input
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .to_owned()
    });
    let bytes = if stdin {
        let mut b = vec![];
        io::stdin().read_to_end(&mut b)?;
        b
    } else {
        fs::read(input)?
    };
    let doc = mdview_core::markdown::parse_editor_plain(&String::from_utf8_lossy(&bytes));
    let page = layout::document(
        &doc,
        &Options {
            font,
            mono,
            paper,
            margin,
            base,
        },
    );
    let pdf = world::compile(page)?;
    if stdout {
        io::stdout().lock().write_all(&pdf)?;
    } else {
        let mut tmp = tempfile::NamedTempFile::new_in(output.parent().unwrap())?;
        tmp.write_all(&pdf)?;
        tmp.persist(output)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
