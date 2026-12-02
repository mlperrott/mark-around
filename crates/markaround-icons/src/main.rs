//! `markaround-icons <icon.svg> <out-dir>` writes `markaround.ico` and
//! `markaround.icns` into `<out-dir>`. Run through `scripts/make-icons`.

use markaround_icons::Icon;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let [svg, out_dir] = args.as_slice() else {
        eprintln!("usage: markaround-icons <icon.svg> <out-dir>");
        return ExitCode::from(2);
    };
    match run(svg, out_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("markaround-icons: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(svg: &PathBuf, out_dir: &PathBuf) -> Result<(), Box<dyn std::error::Error>> {
    let icon = Icon::parse(&std::fs::read(svg).map_err(|e| format!("{}: {e}", svg.display()))?)?;
    std::fs::create_dir_all(out_dir)?;
    for (name, bytes) in [
        ("markaround.ico", icon.ico()?),
        ("markaround.icns", icon.icns()?),
    ] {
        let path = out_dir.join(name);
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
    }
    Ok(())
}
