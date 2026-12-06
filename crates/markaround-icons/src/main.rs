//! `markaround-icons <icon.svg> <out-dir> [<msix-assets-dir>]` writes
//! `markaround.ico` and `markaround.icns` into `<out-dir>`, and the
//! Microsoft Store package's tile images into `<msix-assets-dir>`. Run through
//! `scripts/make-icons`.

use markaround_icons::Icon;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (svg, out_dir, msix_dir) = match args.as_slice() {
        [svg, out_dir] => (svg, out_dir, None),
        [svg, out_dir, msix_dir] => (svg, out_dir, Some(msix_dir)),
        _ => {
            eprintln!("usage: markaround-icons <icon.svg> <out-dir> [<msix-assets-dir>]");
            return ExitCode::from(2);
        }
    };
    match run(svg, out_dir, msix_dir) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("markaround-icons: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(
    svg: &PathBuf,
    out_dir: &PathBuf,
    msix_dir: Option<&PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let icon = Icon::parse(&std::fs::read(svg).map_err(|e| format!("{}: {e}", svg.display()))?)?;
    let mut files = vec![
        (out_dir.join("markaround.ico"), icon.ico()?),
        (out_dir.join("markaround.icns"), icon.icns()?),
    ];
    let mut dirs = vec![out_dir];
    if let Some(dir) = msix_dir {
        for (name, bytes) in icon.msix_assets()? {
            files.push((dir.join(name), bytes));
        }
        dirs.push(dir);
    }
    for dir in dirs {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    for (path, bytes) in files {
        std::fs::write(&path, bytes).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("wrote {}", path.display());
    }
    Ok(())
}
