//! `markaround-icons <icon.svg> <out-dir> [<msix-assets-dir> [<site-dir>]]`
//! writes `markaround.ico` and `markaround.icns` into `<out-dir>`, the
//! Microsoft Store package's tile images into `<msix-assets-dir>`, and the
//! website's favicons (and a copy of the SVG as `favicon.svg`) into
//! `<site-dir>`. Run through `scripts/make-icons`.

use markaround_icons::Icon;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<PathBuf> = std::env::args_os().skip(1).map(PathBuf::from).collect();
    let (svg, out_dir, msix_dir, site_dir) = match args.as_slice() {
        [svg, out_dir] => (svg, out_dir, None, None),
        [svg, out_dir, msix_dir] => (svg, out_dir, Some(msix_dir), None),
        [svg, out_dir, msix_dir, site_dir] => (svg, out_dir, Some(msix_dir), Some(site_dir)),
        _ => {
            eprintln!(
                "usage: markaround-icons <icon.svg> <out-dir> [<msix-assets-dir> [<site-dir>]]"
            );
            return ExitCode::from(2);
        }
    };
    match run(svg, out_dir, msix_dir, site_dir) {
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
    site_dir: Option<&PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    let source = std::fs::read(svg).map_err(|e| format!("{}: {e}", svg.display()))?;
    let icon = Icon::parse(&source)?;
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
    if let Some(dir) = site_dir {
        for (name, bytes) in icon.site_assets()? {
            files.push((dir.join(name), bytes));
        }
        files.push((dir.join("favicon.svg"), source.clone()));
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
