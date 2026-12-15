//! Entry point of the AcmeUI prototype: `pixel-studio-next [FILE]`.

mod bench_frames;

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use studio_gui_acme::app::App;
use studio_gui_acme::host::NativeHost;

const USAGE: &str = "usage: pixel-studio-next [FILE]
       pixel-studio-next --bench-frames [--canvas WxH] [--backend gpu|cpu]
       pixel-studio-next --version | --help";

#[derive(Debug, PartialEq)]
enum Command {
    Edit(Option<PathBuf>),
    Bench(Vec<String>),
    Version,
    Help,
}

fn parse(args: Vec<OsString>) -> Result<Command, String> {
    let mut file = None;
    let mut options = true;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.to_str().filter(|s| options && s.starts_with('-')) {
            Some("--") => options = false,
            Some("--help" | "-h") => return Ok(Command::Help),
            Some("--version" | "-V") => return Ok(Command::Version),
            Some("--bench-frames") if file.is_none() => {
                let rest = args.map(|a| a.to_string_lossy().into_owned());
                return Ok(Command::Bench(rest.collect()));
            }
            Some(other) => return Err(format!("unknown option {other}")),
            None if file.is_none() => file = Some(PathBuf::from(arg)),
            None => return Err("only one file can be opened".into()),
        }
    }
    Ok(Command::Edit(file))
}

fn edit(file: Option<PathBuf>) -> ExitCode {
    let mut app = App::new(Box::new(NativeHost));
    if let Some(file) = file {
        // A file that cannot be opened is reported in the status bar.
        app.open_path(&file);
    }
    match acme_platform::run(app) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("pixel-studio-next: cannot run the window: {error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    match parse(std::env::args_os().skip(1).collect()) {
        Ok(Command::Edit(file)) => edit(file),
        Ok(Command::Bench(args)) => bench_frames::run(&args),
        Ok(Command::Version) => {
            println!("pixel-studio-next {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("pixel-studio-next: {error}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(args: &[&str]) -> Result<Command, String> {
        parse(args.iter().map(OsString::from).collect())
    }

    #[test]
    fn arguments() {
        let file = |p: &str| Ok(Command::Edit(Some(PathBuf::from(p))));
        assert_eq!(parsed(&[]), Ok(Command::Edit(None)));
        assert_eq!(parsed(&["a b.png"]), file("a b.png"));
        assert_eq!(parsed(&["--", "-odd.png"]), file("-odd.png"));
        assert_eq!(parsed(&["--help"]), Ok(Command::Help));
        assert_eq!(parsed(&["-V"]), Ok(Command::Version));
        assert_eq!(
            parsed(&["--bench-frames", "--canvas", "64x64"]),
            Ok(Command::Bench(vec!["--canvas".into(), "64x64".into()]))
        );
        assert!(parsed(&["--nope"]).is_err());
        assert!(parsed(&["a.png", "b.png"]).is_err());
    }
}
